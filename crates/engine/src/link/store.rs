//! What this device keeps about its pairings: its own key and the devices it
//! is paired with, in `link/` of the state directory. Neither ever enters a
//! configuration.
use super::code::{self, Places};
use rivulet_control::types::{LinkPath, LinkPlatform, LinkRole};
use rivulet_tls::device::{DeviceId, DeviceKey};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    time::SystemTime,
};

/// Paired devices kept at most.
pub(super) const MOST_DEVICES: usize = 32;

/// How a device's last connection ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Left {
    /// It had nothing more to ask.
    Idle,
    /// It was going to sleep.
    Asleep,
    /// Its kernel was stopping.
    Stopped,
    /// It removed this device, or was never told of it.
    Unpaired,
    /// Without a word.
    Lost,
}

/// One way two devices are paired: which device, and what it is to this one.
/// Two computers can each be the other's host. The ways end together, and are
/// otherwise nothing to each other: each has its own connections.
pub(super) type Peer = (DeviceId, LinkRole);

/// 「允许接入」: how far a device may go on another. Each includes the ones
/// before it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Level {
    #[default]
    Off,
    Look,
    Manage,
}

/// The same as devices tell each other.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Lets {
    /// To look.
    #[serde(default)]
    pub allows: bool,
    /// To manage; absent from versions that know nothing of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manages: Option<bool>,
}
impl From<Level> for Lets {
    fn from(level: Level) -> Self {
        Self {
            allows: level >= Level::Look,
            manages: Some(level >= Level::Manage),
        }
    }
}

/// A paired device, one way.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Device {
    #[serde(with = "id")]
    pub id: DeviceId,
    /// What it calls itself.
    pub own_name: String,
    /// What it is called here, when that is something else.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub platform: LinkPlatform,
    pub role: LinkRole,
    pub paired_at_ms: u64,
    pub left: Left,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<LinkPath>,
    /// Of a host: where it listens, as it said last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub places: Option<Places>,
    /// Of a guest: the configuration here it follows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follows: Option<String>,
    /// Of a host: what it was last told that this device follows of it,
    /// empty for nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub told: Option<String>,
    /// 「允许接入」: it may look at this device. The same for each way.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub access: bool,
    /// Of one with `access`: it may also change what
    /// [`rivulet_control::manageable`] lists. A field of its own, so that a
    /// kernel from before it reads 「查看」.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub manage: bool,
    /// It lets this device look at it, as it said last. The same for each
    /// way.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lets_look: bool,
    /// Whether it lets this device manage it too, as it said last; absent
    /// where its version knows nothing of that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lets_manage: Option<bool>,
    /// Of a guest: 「允许跟随」, that it may read the configurations here.
    /// One written before this was asked is decided once, as it is read
    /// ([`Book::settle`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub may_follow: Option<bool>,
}
impl Device {
    pub fn peer(&self) -> Peer {
        (self.id, self.role)
    }
    /// A guest that may read the configurations here.
    pub fn follows_here(&self) -> bool {
        self.role == LinkRole::Guest && self.may_follow == Some(true)
    }
    /// Notes how its last connection ended. That the pairing is over there
    /// stays until they pair again ([`Book::add`]): nothing heard, or not
    /// heard, afterwards says otherwise.
    pub fn leave(&mut self, left: Left) {
        if self.left != Left::Unpaired {
            self.left = left;
        }
    }
    /// A device just met, without anything it may do.
    pub fn new(id: DeviceId, role: LinkRole, own_name: String, platform: LinkPlatform) -> Self {
        Self {
            id,
            own_name,
            name: None,
            platform,
            role,
            paired_at_ms: 0,
            left: Left::Idle,
            last_seen_ms: None,
            via: None,
            places: None,
            follows: None,
            told: None,
            access: false,
            manage: false,
            lets_look: false,
            lets_manage: None,
            may_follow: (role == LinkRole::Guest).then_some(false),
        }
    }
    pub fn called(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.own_name)
    }
    /// What it may do here.
    pub fn level(&self) -> Level {
        match (self.access, self.manage) {
            (false, _) => Level::Off,
            (true, false) => Level::Look,
            (true, true) => Level::Manage,
        }
    }
    pub fn allow(&mut self, level: Level) {
        self.access = level >= Level::Look;
        self.manage = level >= Level::Manage;
    }
    /// Notes what it says that this device may do there.
    pub fn says(&mut self, lets: Lets) {
        self.lets_look = lets.allows;
        self.lets_manage = lets.manages;
    }
    pub fn said(&self) -> Lets {
        Lets {
            allows: self.lets_look,
            manages: self.lets_manage,
        }
    }
    /// Whatever either lets the other do is for a pairing that is over.
    pub fn start_over(&mut self) {
        self.allow(Level::Off);
        self.says(Lets::default());
    }
    /// A guest says what it follows, or with an empty name that it follows
    /// nothing.
    pub fn follow(&mut self, name: String) {
        self.follows = Some(name).filter(|name| rivulet_config::valid_profile_name(name));
    }
}

mod id {
    use super::{DeviceId, code};
    use serde::{Deserialize, Deserializer, Serializer, de::Error};
    pub fn serialize<S: Serializer>(id: &DeviceId, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&code::id_text(*id))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<DeviceId, D::Error> {
        code::parse_id(&String::deserialize(d)?).ok_or_else(|| D::Error::custom("device id"))
    }
}

/// The devices and what goes with them.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct Book {
    /// The port guests dial.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// What this device is to be called on others, where the system's name
    /// for it says nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub own_name: Option<String>,
    #[serde(default)]
    pub devices: Vec<Device>,
    /// The names configurations had before, for the guests that follow them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub renamed: BTreeMap<String, String>,
}
impl Book {
    /// Decides for guests from before 「允许跟随」: those that follow go on,
    /// the others may not start. Once decided, what a guest says it follows
    /// changes nothing.
    fn settle(mut self) -> Self {
        for device in &mut self.devices {
            if device.role == LinkRole::Guest && device.may_follow.is_none() {
                device.may_follow = Some(device.follows.is_some());
            }
        }
        self
    }
    /// Every way a device is paired.
    pub fn ways(&mut self, id: DeviceId) -> impl Iterator<Item = &mut Device> {
        self.devices.iter_mut().filter(move |d| d.id == id)
    }
    /// The devices that may look at this one, or do more.
    pub fn viewers(&self) -> impl Iterator<Item = (DeviceId, Level)> {
        let devices = self.devices.iter().filter(|d| d.access);
        devices.map(|d| (d.id, d.level()))
    }
    /// A configuration has another name now.
    pub fn profile_renamed(&mut self, old: &str, new: &str) {
        self.renamed.remove(new);
        self.renamed.insert(old.to_owned(), new.to_owned());
    }
    pub fn get(&self, peer: Peer) -> Option<&Device> {
        self.devices.iter().find(|d| d.peer() == peer)
    }
    pub fn get_mut(&mut self, peer: Peer) -> Option<&mut Device> {
        self.devices.iter_mut().find(|d| d.peer() == peer)
    }
    /// The device with this identifier, or the only one with this name, each
    /// way it is paired.
    pub fn named(&self, target: &str) -> Vec<&Device> {
        let id = code::parse_id(target).filter(|id| self.devices.iter().any(|d| d.id == *id));
        let is = |d: &&Device| id.map_or_else(|| d.called() == target, |id| d.id == id);
        let found: Vec<_> = self.devices.iter().filter(is).collect();
        let one = found.windows(2).all(|two| two[0].id == two[1].id);
        if one { found } else { Vec::new() }
    }
    /// What this device calls itself to others.
    pub fn called(&self) -> String {
        self.own_name.clone().unwrap_or_else(super::own_name)
    }
    /// A device says what it calls itself and runs.
    pub fn met(&mut self, id: DeviceId, own_name: Option<String>, platform: LinkPlatform) {
        let own_name = own_name.map(|name| self.distinct(id, name));
        for device in self.ways(id) {
            if let Some(name) = &own_name {
                device.own_name.clone_from(name);
            }
            device.platform = platform;
        }
    }
    /// `name`, or with a number when another device is called that: a device
    /// chooses its own name, and must not pass for another by it.
    fn distinct(&self, id: DeviceId, name: String) -> String {
        let taken = |name: &str| {
            let mut others = self.devices.iter().filter(|d| d.id != id);
            others.any(|d| d.called() == name || d.own_name == name)
        };
        if !taken(&name) {
            return name;
        }
        (2..)
            .map(|n| format!("{name} ({n})"))
            .find(|name| !taken(name))
            .expect("fewer devices than numbers")
    }
    /// Adds a device just paired with, or brings up to date what is known
    /// of one paired with before. Paired the same way again it starts over:
    /// it may not look here until that is allowed again.
    pub fn add(&mut self, device: Device) {
        let own_name = self.distinct(device.id, device.own_name);
        self.met(device.id, Some(own_name.clone()), device.platform);
        let peer = (device.id, device.role);
        let again = self.get(peer).is_some();
        if again {
            for way in self.ways(device.id) {
                way.start_over();
            }
        }
        let other = self.devices.iter().find(|d| d.id == device.id);
        let device = Device {
            name: other.and_then(|d| d.name.clone()),
            access: other.is_some_and(|d| d.access),
            manage: other.is_some_and(|d| d.manage),
            lets_look: other.is_some_and(|d| d.lets_look),
            lets_manage: other.and_then(|d| d.lets_manage),
            own_name,
            ..device
        };
        match self.get_mut(peer) {
            Some(known) => {
                *known = Device {
                    follows: known.follows.take(),
                    told: known.told.take(),
                    ..device
                }
            }
            None => self.devices.push(device),
        }
    }
}

/// Tells one content of the devices' file from another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Stamp {
    modified: Option<SystemTime>,
    len: u64,
    #[cfg(unix)]
    inode: u64,
}

/// Holds off the other processes that change what `link/` keeps: on a phone
/// the App and the kernel are two. Only for the time of a change, never
/// while something is waited for.
pub(super) struct Locked {
    _file: fs::File,
}
impl Locked {
    pub fn new(dir: &Path) -> io::Result<Self> {
        create(dir)?;
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(false);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let file = options.open(dir.join(".lock"))?;
        file.lock()?;
        Ok(Self { _file: file })
    }
}

fn create(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// `link/` in the state directory.
#[derive(Clone, Debug)]
pub(super) struct Store(PathBuf);
impl Store {
    pub fn new(state_dir: &Path) -> Self {
        Self(state_dir.join("link"))
    }
    pub fn dir(&self) -> &Path {
        &self.0
    }
    /// Reads the devices. A file that cannot be read is an error, so that
    /// it is not written over.
    pub fn load(&self) -> io::Result<Book> {
        match fs::read(self.devices()) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map(Book::settle)
                .map_err(io::Error::other),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Book::default()),
            Err(e) => Err(e),
        }
    }
    fn devices(&self) -> PathBuf {
        self.0.join("devices.json")
    }
    /// Of the file as it is now; none while there is none.
    pub fn stamp(&self) -> Option<Stamp> {
        let meta = fs::metadata(self.devices()).ok()?;
        Some(Stamp {
            modified: meta.modified().ok(),
            len: meta.len(),
            #[cfg(unix)]
            inode: std::os::unix::fs::MetadataExt::ino(&meta),
        })
    }
    /// Changes the devices as they are in the file by now, which another
    /// process may have changed.
    pub fn change<T>(
        &self,
        change: impl FnOnce(&mut Book) -> T,
    ) -> io::Result<(Book, Option<Stamp>, T)> {
        crate::check_state_dir(self.0.parent().expect("link directory has a parent"))?;
        let _locked = Locked::new(&self.0)?;
        let mut book = self.load()?;
        let before = serde_json::to_vec_pretty(&book)?;
        let result = change(&mut book);
        let after = serde_json::to_vec_pretty(&book)?;
        if after != before {
            crate::device::write_private(&self.devices(), &after)?;
        }
        Ok((book, self.stamp(), result))
    }
    /// This device's key, if it ever paired.
    pub fn key(&self) -> io::Result<Option<DeviceKey>> {
        match fs::read(self.0.join("key.pem")) {
            Ok(pem) => DeviceKey::from_pem(&pem)
                .map(Some)
                .map_err(io::Error::other),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
    /// This device's key, made now if there is none.
    pub fn own_key(&self) -> io::Result<DeviceKey> {
        crate::check_state_dir(self.0.parent().expect("link directory has a parent"))?;
        let _locked = Locked::new(&self.0)?;
        if let Some(key) = self.key()? {
            return Ok(key);
        }
        let key = DeviceKey::generate().map_err(io::Error::other)?;
        crate::device::write_private(
            &self.0.join("key.pem"),
            &key.to_pem().map_err(io::Error::other)?,
        )?;
        Ok(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_stays_and_only_its_owner_can_read_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        // As a directory at the root of a drive, which others may use.
        #[cfg(windows)]
        {
            let granted = std::process::Command::new("icacls")
                .arg(dir.path())
                .args(["/grant", "*S-1-1-0:(OI)(CI)F"])
                .output()
                .unwrap();
            assert!(granted.status.success(), "{granted:?}");
            fs::write(dir.path().join("open"), "").unwrap();
            assert!(!rivulet_windows::fs::is_private(&dir.path().join("open")).unwrap());
        }
        assert!(store.key().unwrap().is_none());
        let id = store.own_key().unwrap().id();
        assert_eq!(store.own_key().unwrap().id(), id);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(store.dir()), 0o700);
            assert_eq!(mode(&store.dir().join("key.pem")), 0o600);
        }
        #[cfg(windows)]
        assert!(rivulet_windows::fs::is_private(&store.dir().join("key.pem")).unwrap());
    }

    fn way(byte: u8, own_name: &str, role: LinkRole) -> Device {
        Device::new(
            DeviceId([byte; 32]),
            role,
            own_name.into(),
            LinkPlatform::Ios,
        )
    }

    fn device(byte: u8, own_name: &str) -> Device {
        way(byte, own_name, LinkRole::Guest)
    }

    #[test]
    fn a_device_cannot_take_the_name_of_another() {
        let mut book = Book::default();
        book.add(device(1, "iPhone"));
        assert_eq!(book.named("iPhone").len(), 1);
        book.add(device(2, "iPhone"));
        assert_eq!(book.named("iPhone")[0].id, DeviceId([1; 32]));
        assert_eq!(book.named("iPhone (2)")[0].id, DeviceId([2; 32]));
        assert_eq!(book.named(&code::id_text(DeviceId([2; 32]))).len(), 1);
        // Nor later, by calling itself something else.
        let said = |book: &mut Book, name: &str| {
            book.met(DeviceId([2; 32]), Some(name.into()), LinkPlatform::Ios);
            book.get((DeviceId([2; 32]), LinkRole::Guest))
                .unwrap()
                .called()
                .to_owned()
        };
        assert_eq!(said(&mut book, "iPad"), "iPad");
        assert_eq!(said(&mut book, "iPhone"), "iPhone (2)");
        assert_eq!(said(&mut book, "iPhone"), "iPhone (2)", "said again");
        // Pairing again keeps the name given here.
        let first = (DeviceId([1; 32]), LinkRole::Guest);
        book.get_mut(first).unwrap().name = Some("手机".into());
        book.add(device(1, "iPhone 2"));
        assert_eq!(book.named("手机")[0].own_name, "iPhone 2");
        assert_eq!(book.devices.len(), 2);
        // Also the other way, which leaves this one as it is.
        book.add(way(1, "iPhone 3", LinkRole::Host));
        let ways = book.named("手机");
        assert_eq!(ways.len(), 2);
        assert!(ways.iter().all(|way| way.own_name == "iPhone 3"));
    }

    #[test]
    fn what_a_device_may_starts_over_when_it_pairs_again() {
        let mut book = Book::default();
        book.add(device(1, "desk"));
        let id = DeviceId([1; 32]);
        for way in book.ways(id) {
            (way.access, way.lets_look) = (true, true);
        }
        // The other way round it is the same device.
        book.add(way(1, "desk", LinkRole::Host));
        assert!(book.devices.iter().all(|way| way.access && way.lets_look));
        assert_eq!(book.viewers().count(), 2);
        book.add(way(1, "desk", LinkRole::Host));
        assert!(book.devices.iter().all(|way| !way.access && !way.lets_look));
    }

    /// Written before there was anything to allow.
    #[test]
    fn who_follows_already_goes_on_and_nobody_else_may() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        let device = |byte: u8, role: &str, more: &str| {
            format!(
                r#"{{"id": "{}", "own_name": "{byte}", "platform": "ios", "role": "{role}",
                    "paired_at_ms": 1, "left": "idle"{more}}}"#,
                code::id_text(DeviceId([byte; 32]))
            )
        };
        let text = format!(
            r#"{{"port": 27843, "devices": [{}, {}, {}]}}"#,
            device(1, "guest", r#", "follows": "work""#),
            device(2, "guest", ""),
            device(3, "host", ""),
        );
        fs::create_dir_all(store.dir()).unwrap();
        fs::write(store.devices(), text).unwrap();
        let may = |book: &Book| -> Vec<_> { book.devices.iter().map(|d| d.may_follow).collect() };
        let book = store.load().unwrap();
        assert_eq!(may(&book), [Some(true), Some(false), None]);
        assert!(book.devices.iter().all(|d| !d.access && !d.lets_look));
        // Saying that it follows does not make it one that may, nor the
        // other way round.
        let (book, ..) = store
            .change(|book| {
                book.devices[0].follow(String::new());
                book.devices[1].follow("work".into());
            })
            .unwrap();
        assert_eq!(may(&book), [Some(true), Some(false), None]);
        assert_eq!(may(&store.load().unwrap()), may(&book));
    }
}
