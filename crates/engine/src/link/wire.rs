//! What paired devices say to each other over their TLS connection: JSON
//! messages, some with a block of bytes.
use super::{
    code::Places,
    store::{Lets, Level, Peer},
};
use rivulet_control::{
    ErrorCode, RpcError, plain, plain_text,
    types::{LinkPath, LinkPlatform, LinkRole},
};
use rivulet_core::{cancel::CancellationToken, component::BoxFuture};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap},
    io,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf},
    sync::{Semaphore, oneshot},
    time::Instant,
};

/// Between paired devices.
pub(super) const LINK: &[u8] = b"rivulet-link/1";
/// With a device that holds a pairing code.
pub(super) const PAIR: &[u8] = b"rivulet-pair/1";

/// The largest message before the other side has said who it is.
pub(super) const FIRST: usize = 8 << 10;
/// The largest message between paired devices.
const LARGEST: usize = (8 << 20) + (64 << 10);
/// The largest JSON part of one. What can be longer goes as bytes, which
/// nobody has to parse to refuse it.
const LARGEST_JSON: usize = 256 << 10;
/// The longest configuration sent.
pub(super) const LONGEST_TEXT: usize = 8 << 20;
/// How much of a file goes into one message.
pub(super) const CHUNK: usize = 256 << 10;

/// One side has this long to get a message through, or a [`CHUNK`] of a long
/// one.
pub(super) const PATIENCE: Duration = Duration::from_secs(20);
/// A change may have to download what the configuration needs first, and what
/// a device shows can be long.
const LONG: Duration = Duration::from_secs(90);
/// How a kept connection shows that it is still there.
#[derive(Clone, Copy)]
struct Pace {
    /// Nothing heard for this long: the other side is asked to say
    /// something.
    beat: Duration,
    /// Without anything for this long it is dead.
    silence: Duration,
}
/// While one side looks at the other.
const BUSY: Pace = Pace {
    beat: Duration::from_secs(25),
    silence: Duration::from_secs(70),
};
/// While nobody looks: often enough for the networks between the two to
/// remember the connection, and no more, since each beat wakes a phone.
const QUIET: Pace = Pace {
    beat: Duration::from_secs(4 * 60),
    silence: Duration::from_secs(10 * 60),
};
/// Who looked within this goes on looking.
pub(super) const PAUSE: Duration = Duration::from_secs(600);
/// A connection made to look at a host stays this long after the last
/// question.
const LINGER: Duration = Duration::from_secs(60);
/// How long what was said last has to arrive.
const LAST_WORDS: Duration = Duration::from_secs(1);
/// While a question waits, the other side is asked this often to say
/// something, and is gone when it says nothing for twice as long.
const DOUBT: Duration = Duration::from_secs(4);
/// Questions asked at the same time, and answered: more wait for their turn.
/// [`Ask::Watch`], which waits for something to happen, takes none.
const AT_ONCE: usize = 4;
/// So long, at most. Shorter than [`LINGER`]: a connection stays while its
/// other side is watched.
pub(super) const HOLD: Duration = Duration::from_secs(50);
/// Questions that may wait here for an answer. Nobody asks as many, so
/// whoever does is cut off.
const WAITING: usize = 16;

/// Why a device leaves.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Farewell {
    Idle,
    Asleep,
    Stopped,
    Unpaired,
}

/// Who a device is, besides its key.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Card {
    pub name: String,
    pub platform: LinkPlatform,
    /// Where it listens, if it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub places: Option<Places>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub(super) enum Message {
    /// A guest's first message with a pairing code.
    Pair {
        secret: String,
        card: Card,
        /// To follow a configuration of the host.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        follow: bool,
    },
    /// A guest's first message otherwise.
    Hello {
        card: Card,
        via: LinkPath,
        /// The host's configuration it follows, empty for none; absent
        /// where it cannot tell.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        follows: Option<String>,
        /// What the host may do with it.
        #[serde(flatten)]
        lets: Lets,
    },
    /// The host's answer to either.
    Welcome {
        card: Card,
        /// What the guest may do with it.
        #[serde(flatten)]
        lets: Lets,
    },
    /// The host's answer to a code that does not hold.
    Refused {
        error: RpcError,
    },
    /// What the other side may do with this one from now on.
    Access {
        #[serde(flatten)]
        lets: Lets,
    },
    /// The host's configuration the guest follows from now on, empty for
    /// none.
    Follows {
        profile: String,
    },
    /// The host's configurations are not what they were.
    Changed {},
    /// Nobody asks for [`Watch::feed`] any more.
    Unwatch {
        feed: u64,
    },
    Ping {},
    Pong {},
    Bye {
        why: Farewell,
    },
    Ask {
        id: u64,
        ask: Ask,
    },
    Answer {
        id: u64,
        #[serde(default)]
        result: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<RpcError>,
    },
    /// Of a newer version.
    #[serde(other)]
    Unknown,
}

/// A question to the other side.
#[derive(Serialize, Deserialize)]
#[serde(tag = "ask", rename_all = "snake_case")]
pub(super) enum Ask {
    /// The host's configurations: `Vec<Offer>`.
    Profiles {},
    /// A configuration, unless it is still the version `have`: [`Export`],
    /// with its text as the bytes.
    Follow {
        /// Highest profile format the guest can read.
        #[serde(default = "rivulet_config::structure::initial_format")]
        config_format: u8,
        profile: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        have: Option<String>,
    },
    /// The next piece of a file of the last [`Export`].
    File { sha256: String, offset: u64 },
    /// A read-only control request.
    Query {
        method: String,
        #[serde(default)]
        params: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        viewer: Option<String>,
    },
    /// What happens there.
    Watch(Watch),
    /// A change to make there, as [`rivulet_control::LinkChange`] has it:
    /// [`Stands`].
    Change(Change),
    /// The change it made is to stay, asked over a connection begun since:
    /// [`Stands`].
    Confirm { change: String },
    #[serde(other)]
    Unknown,
}

/// Asks for what happens on the other device: the next batch of it, answered
/// once there is one. What was sent stays there until the next question says
/// that it arrived, so a connection that breaks loses and repeats nothing.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Watch {
    /// What the device that asks calls this row of questions.
    pub feed: u64,
    /// The events' names. Those the other side does not know or tell are
    /// left out.
    pub kinds: Vec<String>,
    /// The last batch that arrived, 0 for none.
    pub after: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewer: Option<String>,
}

/// The answer to [`Watch`], with the updates as the bytes: a JSON list, or
/// nothing when nothing happened.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(super) struct Batch {
    /// Its number, that of the last one when nothing happened.
    pub batch: u64,
    /// Something may have happened since the last batch that is not told.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub missed: bool,
}

/// What one device changes on another.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Change {
    /// What the device that makes it calls it: nothing any other is called.
    pub change: String,
    pub method: String,
    #[serde(default)]
    pub params: Value,
    pub base_generation: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_member: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewer: Option<String>,
}

/// Where a change stands. One that was not made or was taken back is an error.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "stands", rename_all = "snake_case")]
pub(super) enum Stands {
    /// It is being made.
    Working {},
    /// It is in effect, and is taken back unless it is confirmed in time.
    Waiting { within_ms: u64 },
    /// It stays; what the method answered.
    Made { value: Value },
    #[serde(other)]
    Unknown,
}

/// A configuration of the host.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Offer {
    pub name: String,
    pub current: bool,
    #[serde(default)]
    pub modified_at_ms: Option<u64>,
}

/// A version of a configuration.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Export {
    #[serde(default = "rivulet_config::structure::initial_format")]
    pub config_format: u8,
    /// The configuration's name now.
    pub profile: String,
    pub version: String,
    /// It is the version the guest has; nothing follows.
    #[serde(default)]
    pub unchanged: bool,
    #[serde(default)]
    pub modified_at_ms: Option<u64>,
    /// The files it names, by where in its document it names them.
    #[serde(default)]
    pub files: BTreeMap<String, ExportFile>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct ExportFile {
    /// Its name, without a directory.
    pub name: String,
    pub sha256: String,
    pub size: u64,
}

type Reader = Box<dyn AsyncRead + Send + Unpin>;
type Writer = Box<dyn AsyncWrite + Send + Unpin>;

pub(super) async fn write(
    to: &mut (impl AsyncWrite + Unpin),
    message: &Message,
    bytes: &[u8],
) -> io::Result<()> {
    let json = serde_json::to_vec(message)?;
    if json.len() > LARGEST_JSON {
        // Nothing was sent: the connection goes on.
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let len = |n: usize| u32::try_from(n).map(u32::to_be_bytes);
    let mut head = Vec::with_capacity(8 + json.len());
    head.extend(len(json.len()).map_err(io::Error::other)?);
    head.extend(len(bytes.len()).map_err(io::Error::other)?);
    head.extend(json);
    tokio::time::timeout(PATIENCE, to.write_all(&head)).await??;
    for chunk in bytes.chunks(CHUNK) {
        tokio::time::timeout(PATIENCE, to.write_all(chunk)).await??;
    }
    tokio::time::timeout(PATIENCE, to.flush()).await?
}

/// Reads one message of at most `limit` bytes.
pub(super) async fn read(
    from: &mut (impl AsyncRead + Unpin),
    limit: usize,
) -> io::Result<(Message, Vec<u8>)> {
    let json = from.read_u32().await? as usize;
    // Any length of silence between messages is the caller's matter.
    let bytes = tokio::time::timeout(PATIENCE, from.read_u32()).await?? as usize;
    if json > LARGEST_JSON || json.saturating_add(bytes) > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "message too large",
        ));
    }
    // Room is made for what arrives, not for what is announced.
    let mut part = async |len: usize| {
        let mut buffer = Vec::new();
        while buffer.len() < len {
            let chunk = CHUNK.min(len - buffer.len());
            let mut chunks = (&mut *from).take(chunk as u64);
            let read = chunks.read_to_end(&mut buffer);
            if tokio::time::timeout(PATIENCE, read).await?? < chunk {
                return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
            }
        }
        Ok(buffer)
    };
    let (json, bytes) = (part(json).await?, part(bytes).await?);
    let mut message = serde_json::from_slice(&json)?;
    // What the other side asks for is judged as it is.
    if let Message::Answer { result, .. } = &mut message {
        plain(result);
    }
    if let Message::Answer {
        error: Some(error), ..
    }
    | Message::Refused { error } = &mut message
    {
        plain_text(&mut error.message);
        error.data.iter_mut().for_each(plain);
        let params = error.params.iter_mut().flat_map(|p| p.values_mut());
        params.for_each(plain);
    }
    Ok((message, bytes))
}

/// Why a question got no result.
#[derive(Debug)]
pub(super) enum AskError {
    /// The connection is gone.
    Lost,
    /// The question itself is too large to send.
    TooLarge,
    /// The other side said no.
    Refused(RpcError),
}

/// How a connection ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum End {
    /// The other side said goodbye.
    Bye(Farewell),
    /// This side closed it.
    Here,
    /// The other side does not know this device any more.
    Refused,
    /// It broke.
    Lost,
}

/// The answer to a question, with bytes.
pub(super) type Answer = Result<(Value, Vec<u8>), RpcError>;

/// What one end does with what the other says.
pub(super) trait Side: Send + Sync {
    fn answer<'a>(&'a self, session: &'a Session, ask: Ask) -> BoxFuture<'a, Answer>;
    fn told(&self, session: &Arc<Session>, message: Message);
}

/// A connection to a paired device; either side can ask.
pub(super) struct Session {
    pub peer: Peer,
    /// When making it began, or just after.
    pub since: Instant,
    writer: tokio::sync::Mutex<Writer>,
    pending: Mutex<HashMap<u64, oneshot::Sender<Answer>>>,
    next: AtomicU64,
    /// Turns to ask.
    turns: Semaphore,
    /// When anything arrived last, even a part of a message.
    heard: Arc<Mutex<Instant>>,
    /// When one side last looked at the other over it.
    viewed: Mutex<Option<Instant>>,
    /// Somebody sees to it that it ends once nobody looks any more.
    lingering: AtomicBool,
    /// What the other side was told that it may do with this one.
    allowing: Mutex<Level>,
    /// It broke, rather than being closed here.
    broken: AtomicBool,
    /// Writing failed. What the other side said before that may still be
    /// there to read, such as why it left.
    deaf: AtomicBool,
    /// This side said goodbye.
    parted: AtomicBool,
    /// Fires when it is over, or to end it.
    pub closed: CancellationToken,
}

/// A question nobody waits for an answer to any more.
struct Forget<'a>(&'a Session, u64);
impl Drop for Forget<'_> {
    fn drop(&mut self) {
        self.0.pending.lock().unwrap().remove(&self.1);
    }
}

/// Notes when something arrives.
struct Heard<R>(R, Arc<Mutex<Instant>>);
impl<R: AsyncRead + Unpin> AsyncRead for Heard<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let result = Pin::new(&mut self.0).poll_read(cx, buf);
        if buf.filled().len() > before {
            *self.1.lock().unwrap() = Instant::now();
        }
        result
    }
}

impl Session {
    pub fn new(
        peer: Peer,
        stream: impl AsyncRead + AsyncWrite + Send + Unpin + 'static,
        since: Instant,
    ) -> (Arc<Self>, Reader) {
        let (reader, writer) = tokio::io::split(stream);
        let heard = Arc::new(Mutex::new(Instant::now()));
        let session = Arc::new(Self {
            peer,
            since,
            writer: tokio::sync::Mutex::new(Box::new(writer)),
            pending: Mutex::default(),
            next: AtomicU64::new(1),
            turns: Semaphore::new(AT_ONCE),
            heard: heard.clone(),
            viewed: Mutex::default(),
            lingering: false.into(),
            allowing: Mutex::default(),
            broken: false.into(),
            deaf: false.into(),
            parted: false.into(),
            closed: CancellationToken::new(),
        });
        (session, Box::new(Heard(reader, heard)))
    }

    /// Notes that one side looks at the other.
    pub fn view(&self) {
        *self.viewed.lock().unwrap() = Some(Instant::now());
    }

    /// How long nothing has been heard over it.
    pub fn silent_for(&self) -> Duration {
        self.heard.lock().unwrap().elapsed()
    }

    /// When one side last looked at the other over it, if any did lately.
    pub fn viewed(&self) -> Option<Instant> {
        self.viewed
            .lock()
            .unwrap()
            .filter(|at| at.elapsed() < PAUSE)
    }

    /// Whether somebody looked at the other side over it just now, and may go
    /// on: it is not to end between two questions.
    pub fn lingers(&self) -> bool {
        self.viewed().is_some_and(|at| at.elapsed() < LINGER)
    }

    /// Waits until nobody has looked for a while; `false` when somebody waits
    /// for that already.
    pub async fn linger(&self) -> bool {
        if self.lingering.swap(true, Ordering::Relaxed) {
            return false;
        }
        while let Some(viewed) = self.viewed().filter(|_| self.lingers()) {
            tokio::select! {
                () = tokio::time::sleep_until(viewed + LINGER) => {}
                () = self.closed.cancelled() => break,
            }
        }
        self.lingering.store(false, Ordering::Relaxed);
        true
    }

    /// What the other side is to know about what it may do with this one;
    /// whether that is news to it.
    pub fn allow(&self, level: Level) -> bool {
        std::mem::replace(&mut *self.allowing.lock().unwrap(), level) != level
    }

    fn allows(&self) -> Level {
        *self.allowing.lock().unwrap()
    }

    /// Says to the other side what it may do with this one, as it is when
    /// its turn comes.
    pub async fn tell_access(&self) {
        let writer = self.writer.lock().await;
        let lets = self.allows().into();
        let _ = self.say(writer, &Message::Access { lets }, &[]).await;
    }

    /// When the other side is to be asked to say something, `asked` to last,
    /// and when it is gone, unless something arrives before.
    fn due(&self, asked: Option<Instant>) -> (Instant, Instant) {
        let heard = *self.heard.lock().unwrap();
        let viewed = self.viewed();
        let Pace { mut beat, silence } = if viewed.is_some() { BUSY } else { QUIET };
        if self.peer.1 == LinkRole::Guest {
            // The guest asks first; its question tells the host as much.
            beat += beat / 5;
        }
        // It was quiet until now: what was heard before says nothing.
        let since = heard.max(viewed.unwrap_or(heard));
        (heard.max(asked.unwrap_or(heard)) + beat, since + silence)
    }

    /// Ends it because the other side cannot be reached over it any more.
    fn lose(&self) {
        self.broken.store(true, Ordering::Relaxed);
        self.closed.cancel();
    }

    /// To write what has to come first: whoever sends meanwhile waits.
    pub async fn first(&self) -> tokio::sync::MutexGuard<'_, Writer> {
        self.writer.lock().await
    }

    pub async fn send(&self, message: &Message, bytes: &[u8]) -> io::Result<()> {
        self.say(self.writer.lock().await, message, bytes).await
    }

    async fn say(
        &self,
        mut writer: tokio::sync::MutexGuard<'_, Writer>,
        message: &Message,
        bytes: &[u8],
    ) -> io::Result<()> {
        let result = write(&mut *writer, message, bytes).await;
        drop(writer);
        if result
            .as_ref()
            .is_err_and(|e| e.kind() != io::ErrorKind::InvalidInput)
            && !self.closed.is_cancelled()
        {
            self.deaf.store(true, Ordering::Relaxed);
            self.lose();
        }
        result
    }

    /// Says goodbye and closes. `false` if another goodbye went first or it
    /// was over: the other side does not hear this one.
    pub async fn leave(&self, why: Farewell) -> bool {
        if self.closed.is_cancelled() || self.parted.swap(true, Ordering::Relaxed) {
            return false;
        }
        let bye = async {
            let mut writer = self.writer.lock().await;
            write(&mut *writer, &Message::Bye { why }, &[]).await?;
            writer.shutdown().await
        };
        let said = tokio::time::timeout(Duration::from_secs(2), bye).await;
        self.closed.cancel();
        matches!(said, Ok(Ok(())))
    }

    /// Returns when the other side says nothing any more, not even that it is
    /// there.
    async fn silent(self: &Arc<Self>) {
        let asked = Instant::now();
        loop {
            tokio::time::sleep(DOUBT).await;
            let heard = (*self.heard.lock().unwrap()).max(asked);
            if heard.elapsed() >= DOUBT * 2 {
                return;
            }
            let session = self.clone();
            tokio::spawn(async move { session.send(&Message::Ping {}, &[]).await });
        }
    }

    /// Asks the other side, when as many as it answers at once are not
    /// waiting already.
    pub async fn ask(self: &Arc<Self>, ask: Ask) -> Result<(Value, Vec<u8>), AskError> {
        let watches = matches!(ask, Ask::Watch(_));
        let _turn = if watches {
            None
        } else {
            tokio::select! {
                turn = self.turns.acquire() => Some(turn.map_err(|_| AskError::Lost)?),
                () = self.closed.cancelled() => return Err(AskError::Lost),
            }
        };
        if watches || matches!(ask, Ask::Query { .. }) {
            self.view();
        }
        let patience = match ask {
            Ask::Change(_) | Ask::Query { .. } => LONG,
            Ask::Watch(_) => HOLD + PATIENCE,
            _ => PATIENCE * 2,
        };
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (answer, answered) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, answer);
        // Also when whoever asks stops waiting.
        let _forget = Forget(self, id);
        // On its own: whoever asks may stop waiting in the middle of it.
        let session = self.clone();
        let sent = tokio::spawn(async move { session.send(&Message::Ask { id, ask }, &[]).await });
        let sent = sent.await.map_err(|_| AskError::Lost)?;
        sent.map_err(|e| match e.kind() {
            io::ErrorKind::InvalidInput => AskError::TooLarge,
            _ => AskError::Lost,
        })?;
        let silent = async {
            // That nothing happens there says nothing: the usual beats do.
            if watches {
                std::future::pending::<()>().await;
            }
            self.silent().await;
        };
        tokio::select! {
            answer = answered => answer.map_err(|_| AskError::Lost)?.map_err(AskError::Refused),
            () = self.closed.cancelled() => Err(AskError::Lost),
            () = silent => {
                self.lose();
                Err(AskError::Lost)
            }
            () = tokio::time::sleep(patience) => {
                self.lose();
                Err(AskError::Lost)
            }
        }
    }

    /// Reads until the connection ends, answering what `side` is asked.
    pub async fn run(self: &Arc<Self>, mut reader: Reader, side: Arc<dyn Side>) -> End {
        let slots = Arc::new(Semaphore::new(WAITING));
        let answering = Arc::new(Semaphore::new(AT_ONCE));
        let ponging = Arc::new(Semaphore::new(1));
        // When it was last asked to say something.
        let mut asked: Option<Instant> = None;
        let end = loop {
            let next = read(&mut reader, LARGEST);
            tokio::pin!(next);
            let message = loop {
                let (beat, dead) = self.due(asked);
                tokio::select! {
                    message = &mut next => break Ok(message),
                    () = self.closed.cancelled() => {
                        break if self.deaf.load(Ordering::Relaxed) {
                            tokio::time::timeout(LAST_WORDS, &mut next).await
                        } else {
                            Ok(Ok((Message::Unknown, Vec::new())))
                        };
                    }
                    () = tokio::time::sleep_until(beat.min(dead)) => {
                        let (beat, dead) = self.due(asked);
                        if dead <= Instant::now() {
                            break tokio::time::timeout(Duration::ZERO, &mut next).await;
                        }
                        if beat <= Instant::now() {
                            asked = Some(Instant::now());
                            let session = self.clone();
                            tokio::spawn(async move { session.send(&Message::Ping {}, &[]).await });
                        }
                    }
                }
            };
            if self.closed.is_cancelled() {
                match message {
                    Ok(Ok((Message::Bye { why }, _))) => break End::Bye(why),
                    Ok(Ok(_)) if self.deaf.load(Ordering::Relaxed) => continue,
                    _ => {}
                }
                break if self.broken.load(Ordering::Relaxed) {
                    End::Lost
                } else {
                    End::Here
                };
            }
            let (message, bytes) = match message {
                Ok(Ok(message)) => message,
                Ok(Err(e)) if rivulet_tls::device::refused(&e) => break End::Refused,
                // It closed as soon as it heard the goodbye.
                _ if self.parted.load(Ordering::Relaxed) => break End::Here,
                _ => break End::Lost,
            };
            match message {
                Message::Bye { why } => break End::Bye(why),
                Message::Answer { id, result, error } => {
                    if let Some(waiting) = self.pending.lock().unwrap().remove(&id) {
                        let _ = waiting.send(match error {
                            Some(error) => Err(error),
                            None => Ok((result, bytes)),
                        });
                    }
                }
                Message::Ask { id, ask } => {
                    if matches!(ask, Ask::Query { .. } | Ask::Watch(_)) {
                        self.view();
                    }
                    // Not in this loop: two devices that write to each
                    // other without reading would wait forever.
                    let Ok(slot) = slots.clone().try_acquire_owned() else {
                        break End::Lost;
                    };
                    let (session, side) = (self.clone(), side.clone());
                    let answering = answering.clone();
                    tokio::spawn(async move {
                        let _slot = slot;
                        let watches = matches!(ask, Ask::Watch(_));
                        let _turn = match watches {
                            true => None,
                            false => Some(answering.acquire().await),
                        };
                        let answer = match ask {
                            Ask::Unknown => Err(RpcError::new(
                                ErrorCode::Unsupported,
                                "this version does not know that request",
                            )),
                            ask => side.answer(&session, ask).await,
                        };
                        if watches && session.closed.is_cancelled() {
                            // It is asked again over the next connection.
                            return;
                        }
                        let (result, bytes, error) = match answer {
                            Ok((result, bytes)) => (result, bytes, None),
                            Err(error) => (Value::Null, Vec::new(), Some(error)),
                        };
                        let answer = Message::Answer { id, result, error };
                        if session.send(&answer, &bytes).await.is_err() {
                            let error = RpcError::new(
                                ErrorCode::MessageTooLarge,
                                "the answer is too large",
                            );
                            let answer = Message::Answer {
                                id,
                                result: Value::Null,
                                error: Some(error),
                            };
                            let _ = session.send(&answer, &[]).await;
                        }
                    });
                }
                Message::Ping {} => {
                    // One on its way answers all that came until then.
                    if let Ok(turn) = ponging.clone().try_acquire_owned() {
                        let session = self.clone();
                        tokio::spawn(async move {
                            let _ = session.send(&Message::Pong {}, &[]).await;
                            drop(turn);
                        });
                    }
                }
                Message::Pong {} | Message::Unknown => {}
                message => side.told(self, message),
            }
        };
        self.closed.cancel();
        self.pending.lock().unwrap().clear();
        if self.parted.load(Ordering::Relaxed) {
            // The goodbye does not arrive if this closes with anything unread.
            tokio::spawn(tokio::time::timeout(LAST_WORDS, async move {
                tokio::io::copy(&mut reader, &mut tokio::io::sink()).await
            }));
        }
        end
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_tls::device::DeviceId;

    const PEER: Peer = (DeviceId([0; 32]), LinkRole::Host);

    #[test]
    fn an_old_follow_request_only_accepts_the_original_format() {
        let request: Ask = serde_json::from_str(r#"{"ask":"follow","profile":"a"}"#).unwrap();
        assert!(matches!(
            request,
            Ask::Follow {
                config_format: 1,
                ..
            }
        ));
    }

    struct Echo;
    impl Side for Echo {
        fn answer<'a>(&'a self, _: &'a Session, ask: Ask) -> BoxFuture<'a, Answer> {
            Box::pin(async move {
                match ask {
                    Ask::File { sha256, .. } => Ok((Value::String(sha256), vec![7; CHUNK])),
                    _ => Err(RpcError::new(ErrorCode::NotFound, "no")),
                }
            })
        }
        fn told(&self, _: &Arc<Session>, _: Message) {}
    }

    fn pair() -> [(Arc<Session>, tokio::task::JoinHandle<End>); 2] {
        let (a, b) = tokio::io::duplex(1 << 10);
        let run = |stream| {
            let (session, reader) = Session::new(PEER, stream, Instant::now());
            let running = session.clone();
            let end = tokio::spawn(async move { running.run(reader, Arc::new(Echo)).await });
            (session, end)
        };
        [run(a), run(b)]
    }

    #[tokio::test]
    async fn both_sides_can_ask_much_at_once() {
        let [(a, _), (b, ended)] = pair();
        let ask = || Ask::File {
            sha256: "x".into(),
            offset: 0,
        };
        let large = a.ask(Ask::File {
            sha256: "x".repeat(LARGEST_JSON),
            offset: 0,
        });
        assert!(matches!(large.await, Err(AskError::TooLarge)));
        let (one, two, three) = tokio::join!(a.ask(ask()), b.ask(ask()), a.ask(Ask::Profiles {}));
        assert_eq!(one.unwrap().1.len(), CHUNK);
        assert_eq!(two.unwrap().0, "x");
        assert!(matches!(three, Err(AskError::Refused(_))));
        a.leave(Farewell::Asleep).await;
        assert_eq!(ended.await.unwrap(), End::Bye(Farewell::Asleep));
        assert!(matches!(b.ask(ask()).await, Err(AskError::Lost)));
    }

    /// More than are answered at once wait for their turn.
    #[tokio::test]
    async fn many_questions_at_once_are_all_answered() {
        let [(a, _), (b, _)] = pair();
        let ask = |i: usize| {
            let a = a.clone();
            tokio::spawn(async move {
                let ask = Ask::File {
                    sha256: i.to_string(),
                    offset: 0,
                };
                a.ask(ask).await.unwrap().0
            })
        };
        let asking: Vec<_> = (0..40).map(ask).collect();
        for (i, answer) in asking.into_iter().enumerate() {
            assert_eq!(answer.await.unwrap(), i.to_string());
        }
        assert!(!b.closed.is_cancelled());
    }

    #[tokio::test]
    async fn a_message_larger_than_allowed_is_not_read() {
        let (mut a, mut b) = tokio::io::duplex(64);
        let mut head = Vec::new();
        head.extend(2u32.to_be_bytes());
        head.extend(u32::MAX.to_be_bytes());
        head.extend(b"{}");
        a.write_all(&head).await.unwrap();
        let error = read(&mut b, FIRST).await.err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    /// A phone that lost its network does not say so: the connection looks
    /// as before, and only silence tells.
    #[tokio::test(start_paused = true)]
    async fn who_says_nothing_any_more_is_gone_soon() {
        let (a, _b) = tokio::io::duplex(1 << 16);
        let (session, reader) = Session::new(PEER, a, Instant::now());
        let running = session.clone();
        let ended = tokio::spawn(async move { running.run(reader, Arc::new(Echo)).await });
        let start = Instant::now();
        let answer = session.ask(Ask::Profiles {}).await;
        assert!(matches!(answer, Err(AskError::Lost)));
        assert!(start.elapsed() < Duration::from_secs(12));
        assert_eq!(ended.await.unwrap(), End::Lost);
    }

    struct Slow;
    impl Side for Slow {
        fn answer<'a>(&'a self, _: &'a Session, _: Ask) -> BoxFuture<'a, Answer> {
            Box::pin(async {
                tokio::time::sleep(PATIENCE).await;
                Ok((Value::Null, Vec::new()))
            })
        }
        fn told(&self, _: &Arc<Session>, _: Message) {}
    }

    #[tokio::test(start_paused = true)]
    async fn who_only_takes_long_is_waited_for() {
        let (a, b) = tokio::io::duplex(1 << 10);
        let sessions = [a, b].map(|stream| {
            let (session, reader) = Session::new(PEER, stream, Instant::now());
            let running = session.clone();
            tokio::spawn(async move { running.run(reader, Arc::new(Slow)).await });
            session
        });
        assert!(sessions[0].ask(Ask::Profiles {}).await.is_ok());
    }

    /// Where nothing can be written any more, such as to a socket the other
    /// side closed, or where closing takes long.
    struct Stuck {
        io: tokio::io::DuplexStream,
        writable: bool,
    }
    impl AsyncRead for Stuck {
        fn poll_read(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            Pin::new(&mut self.io).poll_read(cx, buf)
        }
    }
    impl AsyncWrite for Stuck {
        fn poll_write(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            if self.writable {
                return Pin::new(&mut self.io).poll_write(cx, buf);
            }
            Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()))
        }
        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Pending
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_goodbye_is_read_though_writing_failed_before() {
        let (a, mut b) = tokio::io::duplex(1 << 16);
        let (session, reader) = Session::new(
            PEER,
            Stuck {
                io: a,
                writable: false,
            },
            Instant::now(),
        );
        let why = Farewell::Unpaired;
        write(&mut b, &Message::Changed {}, &[]).await.unwrap();
        write(&mut b, &Message::Bye { why }, &[]).await.unwrap();
        assert!(session.send(&Message::Ping {}, &[]).await.is_err());
        let end = session.run(reader, Arc::new(Echo)).await;
        assert_eq!(end, End::Bye(Farewell::Unpaired));
    }

    #[tokio::test(start_paused = true)]
    async fn who_leaves_waits_for_the_goodbye_to_arrive() {
        let (a, mut b) = tokio::io::duplex(1 << 16);
        let (session, reader) = Session::new(PEER, a, Instant::now());
        session.leave(Farewell::Idle).await;
        assert_eq!(session.run(reader, Arc::new(Echo)).await, End::Here);
        drop(session);
        tokio::task::yield_now().await;
        // Not known there yet.
        write(&mut b, &Message::Ping {}, &[]).await.unwrap();
        let (message, _) = read(&mut b, FIRST).await.unwrap();
        assert!(matches!(
            message,
            Message::Bye {
                why: Farewell::Idle
            }
        ));
        tokio::time::sleep(LAST_WORDS * 2).await;
        assert!(write(&mut b, &Message::Ping {}, &[]).await.is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn who_leaves_is_not_lost_when_the_other_side_closes_first() {
        let (io, mut b) = tokio::io::duplex(1 << 16);
        let (session, reader) = Session::new(PEER, Stuck { io, writable: true }, Instant::now());
        let running = session.clone();
        let ended = tokio::spawn(async move { running.run(reader, Arc::new(Echo)).await });
        let leaving = tokio::spawn(async move { session.leave(Farewell::Idle).await });
        let (message, _) = read(&mut b, FIRST).await.unwrap();
        assert!(matches!(message, Message::Bye { .. }));
        drop(b);
        assert_eq!(ended.await.unwrap(), End::Here);
        leaving.await.unwrap();
    }

    /// What two connected devices say to each other: how many messages in
    /// an hour, and how many times that wakes them.
    async fn an_hour(looking: bool) -> (usize, usize) {
        let (guest, near) = tokio::io::duplex(1 << 16);
        let (host, far) = tokio::io::duplex(1 << 16);
        let start = |stream, role| {
            let (session, reader) = Session::new((DeviceId([0; 32]), role), stream, Instant::now());
            let running = session.clone();
            let end = tokio::spawn(async move { running.run(reader, Arc::new(Echo)).await });
            (session, end)
        };
        // Each has the other's role as its peer's.
        let (a, first) = start(guest, LinkRole::Host);
        let (b, second) = start(host, LinkRole::Guest);
        let said = Arc::new(Mutex::new(Vec::new()));
        let carry = |mut from, mut to, said: Arc<Mutex<Vec<Instant>>>| async move {
            while let Ok((message, bytes)) = read(&mut from, LARGEST).await {
                said.lock().unwrap().push(Instant::now());
                write(&mut to, &message, &bytes).await.unwrap();
            }
        };
        let (near_in, near_out) = tokio::io::split(near);
        let (far_in, far_out) = tokio::io::split(far);
        tokio::spawn(carry(near_in, far_out, said.clone()));
        tokio::spawn(carry(far_in, near_out, said.clone()));
        for _ in 0..60 {
            if looking {
                a.view();
                b.view();
            }
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
        assert!(!first.is_finished() && !second.is_finished());
        let said = said.lock().unwrap();
        let mut woken = 0;
        let mut last: Option<Instant> = None;
        for at in said.iter() {
            if last.is_none_or(|last| *at - last > Duration::from_secs(1)) {
                woken += 1;
            }
            last = Some(*at);
        }
        println!(
            "looking {looking}: {} messages, {woken} wakeups",
            said.len()
        );
        (said.len(), woken)
    }

    /// A connection nobody looks over is kept with a message and its answer
    /// every four minutes; while one looks, every 25 seconds.
    #[tokio::test(start_paused = true)]
    async fn a_connection_nobody_looks_over_is_quiet() {
        let (messages, wakeups) = an_hour(false).await;
        assert!((14..=16).contains(&wakeups), "{wakeups}");
        assert!(messages <= 2 * wakeups, "{messages}");
        let (messages, wakeups) = an_hour(true).await;
        assert!((140..=145).contains(&wakeups), "{wakeups}");
        assert!(messages <= 2 * wakeups, "{messages}");
    }
}
