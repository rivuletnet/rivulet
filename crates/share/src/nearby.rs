//! A configuration straight to a device nearby, over the local network.
//!
//! A device that is shown ([`Command::Show`]) listens on a port of its own
//! and announces it; one that looks ([`Command::Look`]) sees those that are
//! shown, and offers one of them a configuration ([`Command::Send`]). The
//! other side is asked, and only what it accepts is sent.
//!
//! The connection is TLS 1.3 between keys made for this [`Nearby`] alone:
//! the announcement carries the key the sender then expects. Whoever forges
//! announcements on the network can still stand between the two. Both show
//! four digits made of both keys and of a number from each side, the
//! sender's committed to before it learns the other's, so that they come out
//! the same with someone between only by luck, one time in ten thousand.
mod wire;

#[cfg(target_vendor = "apple")]
#[path = "nearby/bonjour.rs"]
mod system;
#[cfg(not(target_vendor = "apple"))]
#[path = "nearby/mdns.rs"]
mod system;

use crate::{LONGEST_TEXT, clean_name};
use rivulet_tls::{
    TlsStream, crypto,
    device::{DeviceAcceptor, DeviceError, DeviceId, DeviceKey},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    fmt, io,
    net::{IpAddr, Ipv6Addr, SocketAddr},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    net::{TcpListener, TcpSocket, TcpStream},
    sync::{Semaphore, mpsc, oneshot},
    task::{AbortHandle, JoinSet},
    time::{Instant, sleep, timeout},
};
use wire::{Message, read, write};

/// What a device is announced as.
pub const SERVICE: &str = "_rivulet-share._tcp";
const PROTOCOL: &[u8] = b"rivulet-share/1";
/// The longest that connecting takes, and each step after it.
const PATIENCE: Duration = Duration::from_secs(10);
/// Addresses of one device are tried this far apart.
const STAGGER: Duration = Duration::from_millis(250);
/// How long someone has to accept or decline.
const DECISION: Duration = Duration::from_secs(120);
/// Who was declined is not heard for this long.
const QUIET: Duration = Duration::from_secs(30);
/// Connections that have not offered anything yet.
const STRANGERS: usize = 4;

/// The kind of system a device runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Platform {
    Ios,
    Android,
    Macos,
    Windows,
    Linux,
    /// Of a newer version.
    #[serde(other)]
    Other,
}

impl Platform {
    /// This device's.
    pub const HERE: Self = if cfg!(target_os = "ios") {
        Self::Ios
    } else if cfg!(target_os = "android") {
        Self::Android
    } else if cfg!(target_os = "macos") {
        Self::Macos
    } else if cfg!(windows) {
        Self::Windows
    } else {
        Self::Linux
    };

    fn text(self) -> &'static str {
        match self {
            Self::Ios => "ios",
            Self::Android => "android",
            Self::Macos => "macos",
            Self::Windows => "windows",
            Self::Linux => "linux",
            Self::Other => "other",
        }
    }

    fn parse(text: &str) -> Self {
        [
            Self::Ios,
            Self::Android,
            Self::Macos,
            Self::Windows,
            Self::Linux,
        ]
        .into_iter()
        .find(|platform| platform.text() == text)
        .unwrap_or(Self::Other)
    }
}

/// What an app has [`Nearby`] do.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Command {
    /// Lets devices that look see this one and offer it configurations.
    Show,
    /// Ends that; an offer that waits is gone.
    Hide,
    /// Looks for devices, and tells of them with [`Event::Devices`].
    Look,
    /// Ends that.
    Rest,
    /// Offers a device a configuration. One at a time: the one before is
    /// taken back.
    Send {
        /// The device's [`Device::id`].
        to: String,
        /// The configuration's name.
        name: String,
        /// The configuration.
        text: String,
    },
    /// Takes the offer back.
    Cancel,
    /// Accepts or declines an [`Event::Offered`].
    Answer {
        /// Its `offer`.
        offer: String,
        accept: bool,
    },
}

impl fmt::Debug for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Show => "Show",
            Self::Hide => "Hide",
            Self::Look => "Look",
            Self::Rest => "Rest",
            Self::Send { .. } => "Send",
            Self::Cancel => "Cancel",
            Self::Answer { .. } => "Answer",
        })
    }
}

/// A device that is shown.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub platform: Platform,
}

/// Why nothing is found, or nobody finds this device.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trouble {
    /// The system does not let the app reach the local network; the user
    /// can change that in its settings.
    Denied,
    /// Anything else.
    Failed,
}

/// Why an offer did not get through.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Miss {
    /// The device does not answer, or is not there any more.
    Unreachable,
    /// Someone else's offer is on its screen.
    Busy,
    /// It does not speak this version of the protocol.
    Version,
    /// The connection broke, or nobody decided in time.
    Lost,
}

/// What happens.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    /// The devices seen now, each time they change.
    Devices { devices: Vec<Device> },
    /// Showing this device or looking for others does not work, or with
    /// `null` does again.
    Trouble { trouble: Option<Trouble> },
    /// The device offered to asks its user, and shows these digits.
    Waiting { digits: String },
    /// Its user does not want it.
    Declined,
    /// It has the configuration.
    Sent,
    /// The offer did not get through.
    Failed { why: Miss },
    /// Another device offers a configuration, until this is answered or
    /// [`Event::Withdrawn`].
    Offered {
        offer: String,
        device: String,
        platform: Platform,
        /// The configuration's name where it comes from; can be empty.
        name: String,
        digits: String,
    },
    /// The offer is gone, also when it was accepted and did not arrive.
    Withdrawn { offer: String },
    /// The configuration accepted.
    Received {
        offer: String,
        name: String,
        text: String,
    },
}

impl fmt::Debug for Event {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Devices { devices } => f.debug_tuple("Devices").field(devices).finish(),
            Self::Trouble { trouble } => f.debug_tuple("Trouble").field(trouble).finish(),
            Self::Waiting { .. } => f.write_str("Waiting"),
            Self::Declined => f.write_str("Declined"),
            Self::Sent => f.write_str("Sent"),
            Self::Failed { why } => f.debug_tuple("Failed").field(why).finish(),
            Self::Offered { device, .. } => f.debug_tuple("Offered").field(device).finish(),
            Self::Withdrawn { .. } => f.write_str("Withdrawn"),
            Self::Received { .. } => f.write_str("Received"),
        }
    }
}

/// Finds devices where the app has to do it (Android, whose system service
/// is not reached from here). What it finds goes to [`Nearby::saw`],
/// [`Nearby::lost`] and [`Nearby::trouble`].
pub trait Finder: Send + Sync {
    /// Announces [`SERVICE`] on `port` with these TXT entries, under any
    /// name, until [`Finder::hide`].
    fn show(&self, port: u16, txt: HashMap<String, String>);
    fn hide(&self);
    /// Looks for [`SERVICE`] until [`Finder::rest`].
    fn look(&self);
    fn rest(&self);
    /// Has a socket use the network under the VPN.
    fn protect(&self, socket: i64);
}

/// One sight of an announcement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sight {
    /// Tells it from others; the same again brings it up to date.
    pub instance: String,
    pub addresses: Vec<SocketAddr>,
    pub txt: HashMap<String, String>,
}

/// What a finder reports.
#[derive(Debug)]
enum Report {
    Saw(Sight),
    Lost(String),
    Trouble(Option<Trouble>),
}

type Reports = mpsc::UnboundedSender<Report>;

/// Where events go. Called on a thread of [`Nearby`]'s own, one at a time.
pub type Listener = Arc<dyn Fn(Event) + Send + Sync>;

/// Shows this device to others nearby and looks for them. Dropped, it is
/// gone from the network.
#[derive(Debug)]
pub struct Nearby {
    commands: mpsc::UnboundedSender<Command>,
    reports: Reports,
    thread: std::thread::JoinHandle<()>,
}

impl Nearby {
    /// Starts as `name`, doing nothing yet. `finder` stands in for the
    /// system's own way to find devices.
    pub fn start(
        name: &str,
        listener: Listener,
        finder: Option<Arc<dyn Finder>>,
    ) -> io::Result<Self> {
        let (commands, commanded) = mpsc::unbounded_channel();
        let (reports, reported) = mpsc::unbounded_channel();
        let me = Me {
            key: DeviceKey::generate().map_err(io::Error::other)?,
            name: Some(clean_name(name))
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| "Rivulet".into()),
            listener,
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let to = reports.clone();
        let thread = std::thread::Builder::new()
            .name("nearby".into())
            .spawn(move || {
                let tasks = tokio::task::LocalSet::new();
                tasks.block_on(&runtime, run(Arc::new(me), finder, commanded, reported, to));
            })?;
        Ok(Self {
            commands,
            reports,
            thread,
        })
    }

    /// Leaves the network and waits until the others were told, for a
    /// program about to exit.
    pub fn end(self) {
        drop((self.commands, self.reports));
        let _ = self.thread.join();
    }

    pub fn command(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    /// A [`Finder`] sees a device, or sees it differently now.
    pub fn saw(&self, sight: Sight) {
        let _ = self.reports.send(Report::Saw(sight));
    }

    /// A [`Finder`] does not see it any more.
    pub fn lost(&self, instance: String) {
        let _ = self.reports.send(Report::Lost(instance));
    }

    /// Showing or looking does not work, or does again.
    pub fn trouble(&self, trouble: Option<Trouble>) {
        let _ = self.reports.send(Report::Trouble(trouble));
    }
}

struct Me {
    key: DeviceKey,
    name: String,
    listener: Listener,
}

impl Me {
    fn tell(&self, event: Event) {
        (self.listener)(event);
    }
}

/// The offer on the screen.
struct Offer {
    id: String,
    answer: Option<oneshot::Sender<bool>>,
}

/// What comes in while this device is shown.
struct Door {
    me: Arc<Me>,
    acceptor: DeviceAcceptor,
    offer: Mutex<Option<Offer>>,
    quiet: Mutex<HashMap<IpAddr, Instant>>,
}

fn lock<T>(of: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Everything of the app's, one after another, until it lets go.
async fn run(
    me: Arc<Me>,
    finder: Option<Arc<dyn Finder>>,
    mut commands: mpsc::UnboundedReceiver<Command>,
    mut reports: mpsc::UnboundedReceiver<Report>,
    to: Reports,
) {
    let mut system = system::System::new(to);
    let mut shown: Option<(Arc<Door>, JoinSet<()>)> = None;
    let mut seen = Seen::default();
    let mut looking = false;
    let mut sending: Option<AbortHandle> = None;
    let protect = |socket: &TcpSocket| {
        if let Some(finder) = &finder {
            finder.protect(raw(socket));
        }
    };
    loop {
        let command = tokio::select! {
            // What is seen counts only after the command to look.
            biased;
            command = commands.recv() => match command {
                Some(command) => command,
                None => break,
            },
            Some(report) = reports.recv() => {
                match report {
                    Report::Saw(sight) if looking => seen.add(sight),
                    Report::Lost(instance) => { seen.0.remove(&instance); }
                    Report::Trouble(trouble) => {
                        me.tell(Event::Trouble { trouble });
                        continue;
                    }
                    Report::Saw(_) => continue,
                }
                seen.tell(&me);
                continue;
            }
        };
        match command {
            Command::Show if shown.is_none() => match listen(&me, &protect) {
                Ok((port, door, tasks)) => {
                    let txt = HashMap::from([
                        ("v".into(), "1".into()),
                        ("k".into(), wire::text(&me.key.id().0)),
                        ("n".into(), me.name.clone()),
                        ("p".into(), Platform::HERE.text().into()),
                    ]);
                    match &finder {
                        Some(finder) => finder.show(port, txt),
                        None => system.show(port, &txt),
                    }
                    shown = Some((door, tasks));
                }
                Err(_) => me.tell(Event::Trouble {
                    trouble: Some(Trouble::Failed),
                }),
            },
            Command::Hide => {
                if let Some((door, tasks)) = shown.take() {
                    match &finder {
                        Some(finder) => finder.hide(),
                        None => system.hide(),
                    }
                    drop(tasks);
                    if let Some(offer) = lock(&door.offer).take() {
                        me.tell(Event::Withdrawn { offer: offer.id });
                    }
                }
            }
            Command::Look if !looking => {
                looking = true;
                seen = Seen::default();
                match &finder {
                    Some(finder) => finder.look(),
                    None => system.look(),
                }
            }
            Command::Rest if looking => {
                looking = false;
                match &finder {
                    Some(finder) => finder.rest(),
                    None => system.rest(),
                }
            }
            Command::Send { to, name, text } => {
                if let Some(before) = sending.take() {
                    before.abort();
                }
                let place = seen.place(&to);
                let me = me.clone();
                let finder = finder.clone();
                let task = tokio::task::spawn_local(async move {
                    let event = match place {
                        None => Event::Failed {
                            why: Miss::Unreachable,
                        },
                        Some(place) => send(&me, finder.as_deref(), place, &name, &text)
                            .await
                            .unwrap_or_else(|why| Event::Failed { why }),
                    };
                    me.tell(event);
                });
                sending = Some(task.abort_handle());
            }
            Command::Cancel => {
                if let Some(before) = sending.take() {
                    before.abort();
                }
            }
            Command::Answer { offer, accept } => {
                if let Some((door, _)) = &shown
                    && let Some(waiting) = lock(&door.offer).as_mut()
                    && waiting.id == offer
                    && let Some(answer) = waiting.answer.take()
                {
                    let _ = answer.send(accept);
                }
            }
            Command::Show | Command::Look | Command::Rest => {}
        }
    }
    if let Some(finder) = finder {
        finder.hide();
        finder.rest();
    }
    system.leave().await;
}

#[cfg(unix)]
fn raw(socket: &TcpSocket) -> i64 {
    use std::os::fd::AsRawFd;
    socket.as_raw_fd().into()
}
#[cfg(windows)]
fn raw(socket: &TcpSocket) -> i64 {
    use std::os::windows::io::AsRawSocket;
    i64::try_from(socket.as_raw_socket()).unwrap_or(-1)
}

/// Announcements kept, and addresses of each: anyone on the network can make
/// up more.
const SIGHTS: usize = 256;
const PLACES: usize = 16;

/// The announcements seen, by instance.
#[derive(Default)]
struct Seen(BTreeMap<String, (Device, DeviceId, Vec<SocketAddr>)>);

impl Seen {
    fn add(&mut self, sight: Sight) {
        let entry = |key: &str| sight.txt.get(key).map(String::as_str);
        let known = entry("k").and_then(wire::bytes).map(DeviceId);
        // Another version can be found and told apart from nothing, but not
        // be offered anything.
        let (Some(id), Some("1")) = (known, entry("v")) else {
            return;
        };
        let device = Device {
            id: wire::text(&id.0),
            name: Some(clean_name(entry("n").unwrap_or_default()))
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| "Rivulet".into()),
            platform: Platform::parse(entry("p").unwrap_or_default()),
        };
        if self.0.len() >= SIGHTS && !self.0.contains_key(&sight.instance) {
            return;
        }
        let mut addresses = sight.addresses;
        addresses.truncate(PLACES);
        self.0.insert(sight.instance, (device, id, addresses));
    }

    /// One device can be seen on several networks; and this one, too.
    fn tell(&self, me: &Me) {
        let mine = wire::text(&me.key.id().0);
        let mut devices: Vec<Device> = Vec::new();
        for (device, _, addresses) in self.0.values() {
            if device.id != mine
                && !addresses.is_empty()
                && devices.iter().all(|other| other.id != device.id)
            {
                devices.push(device.clone());
            }
        }
        devices.sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
        me.tell(Event::Devices { devices });
    }

    fn place(&self, id: &str) -> Option<(DeviceId, Vec<SocketAddr>)> {
        let mut key = None;
        let mut places = Vec::new();
        for (device, known, addresses) in self.0.values() {
            if device.id == id {
                key = Some(*known);
                for address in addresses {
                    if !places.contains(address) {
                        places.push(*address);
                    }
                }
            }
        }
        // IPv4 first: it is there on every home network, and reaches the
        // device without the scope of a link-local address.
        places.sort_by_key(SocketAddr::is_ipv6);
        Some((key?, places))
    }
}

type Listening = (u16, Arc<Door>, JoinSet<()>);

fn listen(me: &Arc<Me>, protect: &impl Fn(&TcpSocket)) -> io::Result<Listening> {
    let bind = |any: SocketAddr, only: bool| -> io::Result<TcpListener> {
        let socket = if any.is_ipv6() {
            TcpSocket::new_v6()?
        } else {
            TcpSocket::new_v4()?
        };
        if any.is_ipv6() {
            socket2::SockRef::from(&socket).set_only_v6(only)?;
        }
        protect(&socket);
        socket.bind(any)?;
        socket.listen(16)
    };
    // One socket for both, or IPv4 alone where IPv6 is off.
    let listener = bind((Ipv6Addr::UNSPECIFIED, 0).into(), false)
        .or_else(|_| bind(([0, 0, 0, 0], 0).into(), false))?;
    let port = listener.local_addr()?.port();
    let door = Arc::new(Door {
        me: me.clone(),
        acceptor: DeviceAcceptor::new(&me.key, &[PROTOCOL], Arc::new(|_, _| Some(true)))
            .map_err(io::Error::other)?,
        offer: Mutex::new(None),
        quiet: Mutex::default(),
    });
    let mut tasks = JoinSet::new();
    let inside = door.clone();
    tasks.spawn_local(async move {
        let strangers = Arc::new(Semaphore::new(STRANGERS));
        let mut guests = JoinSet::new();
        loop {
            let (stream, from) = tokio::select! {
                accepted = listener.accept() => match accepted {
                    Ok(accepted) => accepted,
                    Err(_) => { sleep(Duration::from_millis(100)).await; continue; }
                },
                Some(_) = guests.join_next() => continue,
            };
            let Ok(permit) = strangers.clone().try_acquire_owned() else {
                continue;
            };
            let door = inside.clone();
            guests.spawn_local(async move {
                let asked = timeout(PATIENCE, door.ask(stream, from.ip())).await;
                drop(permit);
                if let Ok(Some(asked)) = asked {
                    door.settle(asked).await;
                }
            });
        }
    });
    Ok((port, door, tasks))
}

/// An offer shown to the user.
struct Asked {
    config_format: u8,
    stream: TlsStream<TcpStream>,
    from: IpAddr,
    id: String,
    name: String,
    answer: oneshot::Receiver<bool>,
}

impl Door {
    /// Up to the offer on the screen; `None` when there is none.
    async fn ask(&self, stream: TcpStream, from: IpAddr) -> Option<Asked> {
        let from = from.to_canonical();
        let _ = stream.set_nodelay(true);
        let (mut stream, sender) = self.acceptor.accept(stream).await.ok()?;
        let Message::Offer {
            config_format,
            device,
            platform,
            name,
            commitment,
        } = read(&mut stream).await.ok()?
        else {
            return None;
        };
        let declined = {
            let mut quiet = lock(&self.quiet);
            quiet.retain(|_, until| *until > Instant::now());
            quiet.contains_key(&from)
        };
        if declined {
            let _ = write(&mut stream, &Message::Answer { accept: false }).await;
            return None;
        }
        let mut number = [0; 16];
        crypto::random(&mut number);
        let id = wire::text(&number);
        let (tell, answer) = oneshot::channel();
        let taken = {
            let mut offer = lock(&self.offer);
            let taken = offer.is_some();
            if !taken {
                *offer = Some(Offer {
                    id: id.clone(),
                    answer: Some(tell),
                });
            }
            taken
        };
        if taken {
            let _ = write(&mut stream, &Message::Busy {}).await;
            return None;
        }
        let mut free = Freed {
            door: self,
            id: Some(id.clone()),
        };
        let mine = wire::nonce();
        let number = wire::text(&mine);
        // Advertise our limit before either device shows a code or sends
        // profile bytes. Old peers omit the field and can only read v1.
        let reply = Message::Number {
            config_format: rivulet_config::structure::PROFILE_FORMAT,
            number,
        };
        write(&mut stream, &reply).await.ok()?;
        if !(1..=rivulet_config::structure::PROFILE_FORMAT).contains(&config_format) {
            return None;
        }
        let Message::Number { number, .. } = read(&mut stream).await.ok()? else {
            return None;
        };
        let theirs = wire::bytes(&number)?;
        if wire::commitment(sender, &theirs) != commitment {
            return None;
        }
        free.id = None;
        self.me.tell(Event::Offered {
            offer: id.clone(),
            device: Some(clean_name(&device))
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| "Rivulet".into()),
            platform,
            name: clean_name(&name),
            digits: wire::digits(sender, self.me.key.id(), &theirs, &mine),
        });
        Some(Asked {
            config_format,
            stream,
            from,
            id,
            name: clean_name(&name),
            answer,
        })
    }

    async fn settle(&self, asked: Asked) {
        let Asked {
            config_format,
            mut stream,
            from,
            id,
            name,
            answer,
        } = asked;
        let accept = tokio::select! {
            answer = answer => answer.ok(),
            // The sender has nothing to say now: it left.
            _ = stream.read_u8() => None,
            () = sleep(DECISION) => None,
        };
        let text = match accept {
            Some(true) => timeout(PATIENCE * 6, async {
                write(&mut stream, &Message::Answer { accept: true }).await?;
                let text = wire::read_bytes(&mut stream, LONGEST_TEXT).await?;
                let text = String::from_utf8(text).map_err(io::Error::other)?;
                write(&mut stream, &Message::Received {}).await?;
                io::Result::Ok(text)
            })
            .await
            .ok()
            .and_then(Result::ok),
            Some(false) => {
                lock(&self.quiet).insert(from, Instant::now() + QUIET);
                let _ = timeout(
                    PATIENCE,
                    write(&mut stream, &Message::Answer { accept: false }),
                )
                .await;
                None
            }
            None => None,
        };
        lock(&self.offer).take_if(|offer| offer.id == id);
        match text {
            Some(text) => self.me.tell(Event::Received {
                offer: id,
                name,
                text: rivulet_config::structure::prerelease::received(text, config_format),
            }),
            None if accept == Some(false) => {}
            None => self.me.tell(Event::Withdrawn { offer: id }),
        }
        wire::let_go(stream).await;
    }
}

/// Frees the screen for the next offer when this one does not get there.
struct Freed<'a> {
    door: &'a Door,
    id: Option<String>,
}

impl Drop for Freed<'_> {
    fn drop(&mut self) {
        if let Some(id) = &self.id {
            lock(&self.door.offer).take_if(|offer| offer.id == *id);
        }
    }
}

/// Connects to the first address that answers.
async fn connect(finder: Option<&dyn Finder>, places: &[SocketAddr]) -> Option<TcpStream> {
    let mut tries = JoinSet::new();
    let mut places = places.iter();
    loop {
        if let Some(place) = places.next() {
            let socket = if place.is_ipv6() {
                TcpSocket::new_v6()
            } else {
                TcpSocket::new_v4()
            };
            if let Ok(socket) = socket {
                if let Some(finder) = finder {
                    finder.protect(raw(&socket));
                }
                tries.spawn_local(socket.connect(*place));
            }
        } else if tries.is_empty() {
            return None;
        }
        tokio::select! {
            Some(done) = tries.join_next() => {
                if let Ok(Ok(stream)) = done {
                    return Some(stream);
                }
            }
            () = sleep(STAGGER) => {}
        }
    }
}

async fn send(
    me: &Me,
    finder: Option<&dyn Finder>,
    (device, places): (DeviceId, Vec<SocketAddr>),
    name: &str,
    text: &str,
) -> Result<Event, Miss> {
    let lost = |_| Miss::Lost;
    let mut stream = timeout(PATIENCE, async {
        let stream = connect(finder, &places).await.ok_or(Miss::Unreachable)?;
        let _ = stream.set_nodelay(true);
        me.key
            .connect(stream, device, PROTOCOL)
            .await
            .map_err(|error| match error {
                DeviceError::Protocol => Miss::Version,
                _ => Miss::Unreachable,
            })
    })
    .await
    .map_err(|_| Miss::Unreachable)??;
    let mine = wire::nonce();
    let answer = timeout(PATIENCE, async {
        let offer = Message::Offer {
            config_format: rivulet_config::structure::PROFILE_FORMAT,
            device: me.name.clone(),
            platform: Platform::HERE,
            name: clean_name(name),
            commitment: wire::commitment(me.key.id(), &mine),
        };
        write(&mut stream, &offer).await?;
        read(&mut stream).await
    })
    .await
    .map_err(|_| Miss::Lost)?
    .map_err(lost)?;
    let theirs = match answer {
        Message::Number {
            number,
            config_format,
        } if config_format >= rivulet_config::structure::PROFILE_FORMAT => {
            wire::bytes(&number).ok_or(Miss::Version)?
        }
        Message::Busy {} => return Err(Miss::Busy),
        Message::Answer { accept: false } => return Ok(Event::Declined),
        _ => return Err(Miss::Version),
    };
    let number = Message::Number {
        config_format: rivulet_config::structure::PROFILE_FORMAT,
        number: wire::text(&mine),
    };
    write(&mut stream, &number).await.map_err(lost)?;
    me.tell(Event::Waiting {
        digits: wire::digits(me.key.id(), device, &mine, &theirs),
    });
    let answer = timeout(DECISION + PATIENCE, read(&mut stream))
        .await
        .map_err(|_| Miss::Lost)?
        .map_err(lost)?;
    match answer {
        Message::Answer { accept: true } => {}
        Message::Answer { accept: false } => return Ok(Event::Declined),
        _ => return Err(Miss::Lost),
    }
    timeout(PATIENCE * 6, async {
        wire::write_bytes(&mut stream, text.as_bytes()).await?;
        read(&mut stream).await
    })
    .await
    .map_err(|_| Miss::Lost)?
    .map_err(lost)
    .and_then(|message| match message {
        Message::Received {} => Ok(Event::Sent),
        _ => Err(Miss::Lost),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn made_up_announcements_are_not_all_kept() {
        let mut seen = Seen::default();
        for n in 0..10 * SIGHTS {
            seen.add(Sight {
                instance: n.to_string(),
                addresses: (0..100).map(|port| ([10, 0, 0, 1], port).into()).collect(),
                txt: HashMap::from([
                    ("v".into(), "1".into()),
                    ("k".into(), wire::text(&[n as u8; 32])),
                ]),
            });
        }
        assert_eq!(seen.0.len(), SIGHTS);
        assert!(seen.0.values().all(|(_, _, places)| places.len() == PLACES));
    }
}
