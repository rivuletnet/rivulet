//! Taildrop, the receiving side: files peers put through the peerAPI.
//!
//! Files arrive in an inbox under the state directory, where a client
//! (the app, `rivulet tailscale file get`) takes them with its own identity,
//! or straight in `taildrop_directory`. While a file arrives it is a partial
//! file, `<name>.<sender's stable ID>.partial`, that does not count as
//! received; a sender that was cut off resumes it (it asks for the SHA-256
//! of each 64 KiB block and skips the blocks that match). Partial files
//! untouched for an hour are removed. A finished file that clashes with an
//! existing one with different content is renamed `name (1).ext`.
//!
//! The daemon may run as root and `taildrop_directory` may be writable by
//! others, so files are opened relative to the directory without following
//! symbolic links ([`crate::folder`]), a partial file must be one this process created (a
//! single link, owned by it), and finished files are moved into place with
//! a rename that never replaces anything.
//!
//! The rules (who may send, valid names, the partial files, resuming, the
//! rename on clash) follow Tailscale's `feature/taildrop`, Copyright (c)
//! Tailscale Inc & contributors, BSD-3-Clause; the names and the clash
//! renaming are ported from it.
use crate::{
    filter::Acl,
    folder::{self, Folder},
    tailcfg::Node,
};
use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use rivulet_core::share::{ShareError, ShareErrorKind, ShareEvent, WaitingFile};
use std::{
    collections::HashSet,
    fs::File,
    io::{self, Read, Write},
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, Mutex, RwLock},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::AsyncWriteExt,
    sync::{broadcast, watch},
};

/// The node capability that turns file sharing on for this node.
pub(crate) const CAP_FILE_SHARING: &str = "https://tailscale.com/cap/file-sharing";
/// The peer capability that lets a peer of another user send to this node.
pub(crate) const CAP_FILE_SEND: &str = "https://tailscale.com/cap/file-send";
/// The peer capability that makes a peer of another user a file target.
pub(crate) const CAP_FILE_TARGET: &str = "https://tailscale.com/cap/file-sharing-target";
const PARTIAL: &str = ".partial";
const DELETED: &str = ".deleted";
/// The block size of resume checksums.
pub(crate) const BLOCK: usize = 64 << 10;
/// Partial files untouched this long are removed.
const PARTIAL_LIFETIME: Duration = Duration::from_secs(3600);
/// How many other names a clashing file tries.
const RENAMES: usize = 10;

/// Where `peer`'s peerAPI is, from this node (Go's `PeerAPIBase`): over
/// IPv4 when both have it, else over IPv6.
pub(crate) fn peerapi_address(me: &Node, peer: &Node) -> Option<SocketAddr> {
    let (p4, p6) = peer.peerapi_ports();
    let has = |node: &Node, v6: bool| {
        node.addresses
            .iter()
            .filter(|a| a.prefix_len() == a.max_prefix_len())
            .map(|a| a.addr())
            .find(|a| a.is_ipv6() == v6)
    };
    if p4 != 0
        && has(me, false).is_some()
        && let Some(ip) = has(peer, false)
    {
        return Some(SocketAddr::new(ip, p4));
    }
    if p6 != 0
        && has(me, true).is_some()
        && let Some(ip) = has(peer, true)
    {
        return Some(SocketAddr::new(ip, p6));
    }
    None
}

/// Whether this node can send files to `peer` (Go's `FileTargets`): file
/// sharing is on for this node, the peer is not an Apple TV, belongs to the
/// same user or the ACL makes it a target, and runs a peerAPI.
pub(crate) fn is_target(me: &Node, peer: &Node, acl: &Acl) -> bool {
    if !me.has_cap(CAP_FILE_SHARING) || peer.hostinfo.os == "tvOS" {
        return false;
    }
    let granted = || {
        peer.addresses.first().is_some_and(|from| {
            me.addresses.iter().any(|to| {
                to.addr().is_ipv6() == from.addr().is_ipv6()
                    && acl.grants_cap(from.addr(), to.addr(), CAP_FILE_TARGET)
            })
        })
    };
    (peer.user == me.user || granted()) && peerapi_address(me, peer).is_some()
}

/// Where received files go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    /// The inbox in the state directory, private to the daemon.
    Inbox(PathBuf),
    /// `taildrop_directory`.
    Directory(PathBuf),
}

/// Why a put failed, with the HTTP status Tailscale's peerAPI answers.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PutError {
    /// The name is not a valid file name (400).
    InvalidName,
    /// The same sender is putting the same file now (409).
    Exists,
    /// The `Range` asks for an offset past what this node has (400).
    Range,
    /// Not enough disk space (507).
    NoSpace,
    /// Reading the body or writing the file failed (500).
    Io(String),
}

impl PutError {
    /// The HTTP status and message of the answer.
    pub(crate) fn answer(&self) -> (u16, String) {
        match self {
            Self::InvalidName => (400, "invalid filename".into()),
            Self::Exists => (409, "file already exists".into()),
            Self::Range => (400, "invalid Range header".into()),
            Self::NoSpace => (507, "not enough free disk space".into()),
            Self::Io(message) => (500, message.clone()),
        }
    }
}

fn io_error(stage: &str, e: &io::Error) -> PutError {
    if matches!(
        e.kind(),
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded
    ) {
        return PutError::NoSpace;
    }
    PutError::Io(format!("{stage}: {e}"))
}

/// One block checksum of a partial file, as Tailscale's peerAPI streams
/// them.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct BlockChecksum {
    /// SHA-256 of the block, in hex.
    pub(crate) checksum: String,
    /// Always `sha256`.
    #[serde(rename = "algo")]
    pub(crate) algorithm: String,
    /// The block's length; only the last one is shorter than [`BLOCK`].
    pub(crate) size: u64,
}

impl BlockChecksum {
    pub(crate) fn of(block: &[u8]) -> Self {
        Self {
            checksum: hex(&rivulet_tls::crypto::sha256(&[block])),
            algorithm: "sha256".into(),
            size: block.len() as u64,
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Whether `r` may appear in a file name: Go's `unicode.IsGraphic` minus
/// the characters Windows forbids. Without Unicode tables this rejects the
/// control, format, separator (other than spaces), private-use and
/// non-characters ranges; unassigned code points pass.
fn valid_rune(r: char) -> bool {
    if matches!(r, '/' | '\\' | ':' | '*' | '"' | '<' | '>' | '|') || r.is_control() {
        return false;
    }
    let c = u32::from(r);
    let format = matches!(c,
        0xad | 0x600..=0x605 | 0x61c | 0x6dd | 0x70f | 0x890..=0x891 | 0x8e2 | 0x180e
        | 0x200b..=0x200f | 0x2028..=0x202e | 0x2060..=0x2064 | 0x2066..=0x206f
        | 0xfeff | 0xfff9..=0xfffb | 0x110bd | 0x110cd | 0x13430..=0x1343f
        | 0x1bca0..=0x1bca3 | 0x1d173..=0x1d17a | 0xe0001 | 0xe0020..=0xe007f);
    let private = matches!(c, 0xe000..=0xf8ff | 0xf0000..=0x10ffff);
    let nonchar = matches!(c, 0xfdd0..=0xfdef) || c & 0xfffe == 0xfffe;
    !(format || private || nonchar)
}

/// Whether `name` is a valid name for a received file (Go's
/// `validateBaseName`): UTF-8 (a `&str` already is), at most 255 bytes, no
/// leading or trailing white space, not `.` or `..`, no slash or other
/// forbidden character, and not a partial or deleted marker's name.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name.trim() == name
        && name != "."
        && name != ".."
        && !name.ends_with(PARTIAL)
        && !name.ends_with(DELETED)
        && name.chars().all(valid_rune)
}

/// Whether `group` (between dots) is an extension in Go's
/// `rxExtensionSuffix`: 1 to 7 letters or digits with a letter among the
/// first four and at most three characters after it.
fn extension_group(group: &str) -> bool {
    let b = group.as_bytes();
    !b.is_empty()
        && b.iter().all(u8::is_ascii_alphanumeric)
        && (0..b.len().min(4)).any(|k| b[k].is_ascii_alphabetic() && b.len() - 1 - k <= 3)
}

/// The extension suffix of `name`, such as `.tar.gz`.
fn extension(name: &str) -> &str {
    let search = name.strip_prefix('.').unwrap_or(name);
    for (i, _) in search
        .char_indices()
        .filter(|(_, c)| *c == '.')
        .chain([(search.len(), '.')])
    {
        let tail = &search[i..];
        if tail.is_empty() || tail[1..].split('.').all(extension_group) {
            return tail;
        }
    }
    ""
}

/// The next name in a sequence, for a name that clashes (Go's
/// `nextFilename`): `Foo.jpg` becomes `Foo (1).jpg`, `Foo (1).jpg` becomes
/// `Foo (2).jpg`.
pub fn next_name(name: &str) -> String {
    let ext = extension(name);
    let mut base = &name[..name.len() - ext.len()];
    let mut n: u64 = 0;
    let has_number = base.match_indices(" (").any(|(i, _)| {
        let rest = &base[i + 2..];
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        digits > 0 && rest.as_bytes().get(digits) == Some(&b')')
    });
    if has_number
        && let Some(i) = base.rfind(" (")
        && base.len() >= i + 3
        && let Some(Ok(found)) = base.get(i + 2..base.len() - 1).map(str::parse::<u64>)
        && found > 0
    {
        n = found;
        base = &base[..i];
    }
    format!("{base} ({}){ext}", n.saturating_add(1))
}

/// The part of a sender's stable ID that may appear in a file name.
pub(crate) fn client_id(stable_id: &str) -> String {
    stable_id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

fn partial_name(name: &str, id: &str) -> String {
    format!("{name}.{id}{PARTIAL}")
}

fn unix_ms(at: SystemTime) -> u64 {
    at.duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn not_found(name: &str) -> ShareError {
    ShareError::new(
        ShareErrorKind::NotFound,
        format!("no waiting file '{name}'"),
    )
}

fn share_io(what: &str, e: impl std::fmt::Display) -> ShareError {
    ShareError::new(ShareErrorKind::Io, format!("{what}: {e}"))
}

/// The receiving side of Taildrop for one endpoint.
pub(crate) struct Taildrop {
    place: RwLock<Place>,
    /// Files being received now, by sender and name.
    incoming: Mutex<HashSet<(String, String)>>,
    /// How many received files wait in the inbox.
    waiting: watch::Sender<usize>,
    events: broadcast::Sender<ShareEvent>,
}

impl std::fmt::Debug for Taildrop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Taildrop")
            .field(
                "place",
                &*self.place.read().unwrap_or_else(|e| e.into_inner()),
            )
            .finish_non_exhaustive()
    }
}

impl Taildrop {
    pub(crate) fn new(place: Place) -> Arc<Self> {
        let taildrop = Arc::new(Self {
            place: RwLock::new(place),
            incoming: Mutex::default(),
            waiting: watch::Sender::new(0),
            events: broadcast::Sender::new(64),
        });
        taildrop.recount();
        taildrop
    }

    fn place(&self) -> Place {
        self.place.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Changes where files go from now on.
    pub(crate) fn set_place(&self, place: Place) {
        let changed = {
            let mut current = self.place.write().unwrap_or_else(|e| e.into_inner());
            std::mem::replace(&mut *current, place.clone()) != place
        };
        if changed {
            self.recount();
        }
    }

    /// Whether files go straight into `taildrop_directory`.
    pub(crate) fn is_direct(&self) -> bool {
        matches!(self.place(), Place::Directory(_))
    }

    /// The number of waiting files, following changes.
    pub(crate) fn waiting_count(&self) -> watch::Receiver<usize> {
        self.waiting.subscribe()
    }

    /// Events from now on.
    pub(crate) fn subscribe(&self) -> broadcast::Receiver<ShareEvent> {
        self.events.subscribe()
    }

    pub(crate) fn emit(&self, event: ShareEvent) {
        let _ = self.events.send(event);
    }

    fn recount(&self) {
        let count = self.waiting().map_or(0, |files| files.len());
        self.waiting
            .send_if_modified(|n| std::mem::replace(n, count) != count);
    }

    /// Opens the directory files go to, creating it when missing.
    fn open_dir(&self) -> io::Result<Folder> {
        Folder::open(&self.place())
    }

    /// The partial files of sender `id`, with their suffix (Go's
    /// `PartialFiles`).
    pub(crate) fn partial_files(&self, id: &str) -> io::Result<Vec<String>> {
        let dir = self.open_dir()?;
        let suffix = format!(".{id}{PARTIAL}");
        let mut names: Vec<String> = dir
            .entries()?
            .into_iter()
            .map(|entry| entry.name)
            .filter(|name| name.ends_with(&suffix))
            .collect();
        names.sort();
        Ok(names)
    }

    /// The block checksums of sender `id`'s partial file for `name`, one
    /// JSON line each (Go's `HashPartialFile`); none when there is no such
    /// file. Computed on a blocking thread, sent as they are ready.
    pub(crate) fn hashes(
        &self,
        id: &str,
        name: &str,
    ) -> impl Stream<Item = io::Result<Bytes>> + Send + 'static + use<> {
        let (tx, rx) = tokio::sync::mpsc::channel::<io::Result<Bytes>>(16);
        let opened = (|| -> io::Result<Option<File>> {
            if !valid_name(name) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "invalid filename",
                ));
            }
            let dir = self.open_dir()?;
            match dir.read(&partial_name(name, id)) {
                Ok(file) => Ok(Some(file)),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e),
            }
        })();
        match opened {
            Err(e) => {
                let _ = tx.try_send(Err(e));
            }
            Ok(None) => {}
            Ok(Some(mut file)) => {
                tokio::task::spawn_blocking(move || {
                    let mut block = vec![0; BLOCK];
                    loop {
                        let n = match read_full(&mut file, &mut block) {
                            Ok(0) => return,
                            Ok(n) => n,
                            Err(e) => {
                                let _ = tx.blocking_send(Err(e));
                                return;
                            }
                        };
                        let mut line = serde_json::to_vec(&BlockChecksum::of(&block[..n]))
                            .expect("serializable");
                        line.push(b'\n');
                        if tx.blocking_send(Ok(line.into())).is_err() {
                            return;
                        }
                    }
                });
            }
        }
        tokio_stream(rx)
    }

    /// Receives `name` from sender `id` (`from` is its name, for the
    /// event): writes `body` into the partial file from `offset`, checks it
    /// has `length` bytes when known, then moves the file into place.
    /// Answers with the whole file's length.
    pub(crate) async fn put(
        &self,
        id: &str,
        name: &str,
        from: &str,
        body: impl Stream<Item = io::Result<Bytes>>,
        offset: u64,
        length: Option<u64>,
    ) -> Result<u64, PutError> {
        if !valid_name(name) {
            return Err(PutError::InvalidName);
        }
        let key = (id.to_owned(), name.to_owned());
        if !self
            .incoming
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone())
        {
            return Err(PutError::Exists);
        }
        let _incoming = Incoming {
            set: &self.incoming,
            key,
        };
        let place = self.place();
        let dir = Folder::open(&place).map_err(|e| io_error("open directory", &e))?;
        // What is left to write must fit, before anything is written.
        if length.is_some_and(|length| dir.free().is_some_and(|free| length > free)) {
            return Err(PutError::NoSpace);
        }
        let partial = partial_name(name, id);
        let file = dir
            .write(&partial, &place)
            .map_err(|e| io_error("create", &e))?;
        let have = file.metadata().map_err(|e| io_error("stat", &e))?.len();
        if offset > have {
            return Err(PutError::Range);
        }
        file.set_len(offset).map_err(|e| io_error("truncate", &e))?;
        let mut writer = tokio::fs::File::from_std(file);
        use tokio::io::AsyncSeekExt;
        writer
            .seek(io::SeekFrom::Start(offset))
            .await
            .map_err(|e| io_error("seek", &e))?;
        let mut copied: u64 = 0;
        tokio::pin!(body);
        while let Some(chunk) = body.next().await {
            let chunk = chunk.map_err(|e| PutError::Io(format!("receive: {e}")))?;
            writer
                .write_all(&chunk)
                .await
                .map_err(|e| io_error("write", &e))?;
            copied += chunk.len() as u64;
            if length.is_some_and(|l| copied > l) {
                break;
            }
        }
        writer.flush().await.map_err(|e| io_error("write", &e))?;
        if let Some(length) = length
            && copied != length
        {
            return Err(PutError::Io(format!(
                "copied {copied} bytes; expected {length}"
            )));
        }
        writer.sync_data().await.map_err(|e| io_error("sync", &e))?;
        let file = writer.into_std().await;
        let total = offset + copied;
        let final_name =
            finish(&dir, &partial, name, &file, &place).map_err(|e| io_error("rename", &e))?;
        drop(file);
        tracing::info!(name = %final_name, size = total, from, "taildrop: received a file");
        if matches!(place, Place::Inbox(_)) {
            self.recount();
        }
        self.emit(ShareEvent::Received {
            name: final_name,
            size: total,
            from: from.to_owned(),
        });
        Ok(total)
    }

    /// The files waiting in the inbox, by name; none in direct mode.
    pub(crate) fn waiting(&self) -> io::Result<Vec<WaitingFile>> {
        let place = self.place();
        let Place::Inbox(_) = place else {
            return Ok(Vec::new());
        };
        let dir = Folder::open(&place)?;
        let mut files: Vec<WaitingFile> = dir
            .entries()?
            .into_iter()
            .filter(|entry| !entry.name.ends_with(PARTIAL) && !entry.name.ends_with(DELETED))
            .map(|entry| WaitingFile {
                name: entry.name,
                size: entry.size,
                received_ms: entry.modified_ms,
            })
            .collect();
        files.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(files)
    }

    fn inbox(&self, name: &str) -> Result<Folder, ShareError> {
        let place = self.place();
        if matches!(place, Place::Directory(_)) {
            return Err(ShareError::new(
                ShareErrorKind::Invalid,
                "received files go straight into taildrop_directory; nothing waits",
            ));
        }
        if !valid_name(name) {
            return Err(not_found(name));
        }
        Folder::open(&place).map_err(|e| share_io("open the inbox", e))
    }

    /// Copies the waiting file `name` into `into` and removes it.
    pub(crate) async fn take(&self, name: &str, mut into: File) -> Result<u64, ShareError> {
        let dir = self.inbox(name)?;
        check_writable(&into)?;
        let mut file = match dir.read(name) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(not_found(name)),
            Err(e) => return Err(share_io("open", e)),
        };
        let size = tokio::task::spawn_blocking(move || -> io::Result<u64> {
            let n = io::copy(&mut file, &mut into)?;
            into.flush()?;
            into.sync_all()?;
            Ok(n)
        })
        .await
        .map_err(|e| share_io("copy", e))?
        .map_err(|e| share_io("copy", e))?;
        dir.remove(name).map_err(|e| share_io("remove", e))?;
        self.recount();
        Ok(size)
    }

    /// Removes the waiting file `name`.
    pub(crate) fn delete(&self, name: &str) -> Result<(), ShareError> {
        let dir = self.inbox(name)?;
        match dir.remove(name) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(not_found(name)),
            Err(e) => return Err(share_io("remove", e)),
        }
        self.recount();
        Ok(())
    }

    /// Removes partial files nobody is sending and nobody touched for an
    /// hour.
    pub(crate) fn sweep(&self, now: SystemTime) {
        let Ok(dir) = self.open_dir() else { return };
        let Ok(list) = dir.entries() else { return };
        let now_ms = unix_ms(now);
        let lifetime = u64::try_from(PARTIAL_LIFETIME.as_millis()).unwrap_or(u64::MAX);
        let incoming = self
            .incoming
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        for entry in list {
            let Some(stem) = entry.name.strip_suffix(PARTIAL) else {
                continue;
            };
            let busy = stem
                .rsplit_once('.')
                .is_some_and(|(file, id)| incoming.contains(&(id.to_owned(), file.to_owned())));
            if busy || now_ms.saturating_sub(entry.modified_ms) < lifetime {
                continue;
            }
            let _ = dir.remove(&entry.name);
        }
    }
}

/// Removes a file from the incoming set when its put ends.
struct Incoming<'a> {
    set: &'a Mutex<HashSet<(String, String)>>,
    key: (String, String),
}

impl Drop for Incoming<'_> {
    fn drop(&mut self) {
        self.set
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.key);
    }
}

fn tokio_stream<T: Send + 'static>(
    rx: tokio::sync::mpsc::Receiver<T>,
) -> impl Stream<Item = T> + Send + 'static {
    futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|v| (v, rx)) })
}

/// Reads until `buf` is full or the end; answers how much it read.
pub(crate) fn read_full(file: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match file.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(m) => n += m,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

/// Whether the regular file `name` in `dir` has the same content as
/// `file`.
fn same_content(dir: &Folder, name: &str, file: &File) -> io::Result<bool> {
    let Ok(other) = dir.read(name) else {
        return Ok(false);
    };
    if file.metadata()?.len() != other.metadata()?.len() {
        return Ok(false);
    }
    let (mut a, mut b) = (file.try_clone()?, other);
    use std::io::Seek;
    a.seek(io::SeekFrom::Start(0))?;
    let (mut x, mut y) = (vec![0; BLOCK], vec![0; BLOCK]);
    loop {
        let n = read_full(&mut a, &mut x)?;
        let m = read_full(&mut b, &mut y)?;
        if n != m || x[..n] != y[..m] {
            return Ok(false);
        }
        if n == 0 {
            return Ok(true);
        }
    }
}

/// Moves the finished partial file into place as `name`, or a free
/// variant of it; a file of that name with the same content takes its
/// place instead. In `taildrop_directory` the file goes to the
/// directory's owner. Answers with the final name.
fn finish(
    dir: &Folder,
    partial: &str,
    name: &str,
    file: &File,
    place: &Place,
) -> io::Result<String> {
    if let Place::Directory(_) = place {
        dir.give(file);
    }
    let mut target = name.to_owned();
    for _ in 0..RENAMES {
        match dir.rename_new(partial, &target) {
            Ok(()) => return Ok(target),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        if same_content(dir, &target, file)? {
            dir.remove(partial)?;
            return Ok(target);
        }
        target = next_name(&target);
    }
    Err(io::Error::other("too many files with that name"))
}

#[cfg(unix)]
const ACCESS_CHECK: &str = "fcntl";
#[cfg(windows)]
const ACCESS_CHECK: &str = "file access";

/// Checks that a client's file can take a received file: a regular file
/// open for writing.
pub(crate) fn check_writable(file: &File) -> Result<(), ShareError> {
    let invalid = |m: &str| ShareError::new(ShareErrorKind::Invalid, m);
    if !file.metadata().map_err(|e| share_io("stat", e))?.is_file() {
        return Err(invalid("the destination is not a regular file"));
    }
    if !folder::writable(file).map_err(|e| share_io(ACCESS_CHECK, e))? {
        return Err(invalid("the destination is not open for writing"));
    }
    Ok(())
}

/// Checks that a client's file can be sent: a regular file open for
/// reading. Answers with its size.
pub(crate) fn check_readable(file: &File) -> Result<u64, ShareError> {
    let invalid = |m: &str| ShareError::new(ShareErrorKind::Invalid, m);
    let meta = file.metadata().map_err(|e| share_io("stat", e))?;
    if !meta.is_file() {
        return Err(invalid("only regular files can be sent"));
    }
    if !folder::readable(file).map_err(|e| share_io(ACCESS_CHECK, e))? {
        return Err(invalid("the file is not open for reading"));
    }
    Ok(meta.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        for good in [
            "a.txt",
            "Foo bar.jpg",
            "日本語.png",
            ".hidden",
            "a..b",
            "x\u{3000}y",
        ] {
            assert!(valid_name(good), "{good:?}");
        }
        for bad in [
            "",
            ".",
            "..",
            "../etc",
            "a/b",
            "a\\b",
            "c:d",
            "a*",
            "q\"",
            "<",
            ">",
            "|",
            " a",
            "a ",
            "a\n",
            "a\0b",
            "x.partial",
            "x.deleted",
            "rtl\u{202e}gpj.exe",
            "zw\u{200b}j",
            "pua\u{e000}",
        ] {
            assert!(!valid_name(bad), "{bad:?}");
        }
        assert!(valid_name(&"a".repeat(255)));
        assert!(!valid_name(&"a".repeat(256)));
    }

    #[test]
    fn next_names_take_any_text() {
        assert_eq!(next_name("a (1)é"), "a (1)é (1)");
        let last = format!("a ({})", u64::MAX);
        assert_eq!(next_name(&last), last);
    }

    #[test]
    fn next_names_follow_go() {
        // Go's `TestNextFilename`: each name, its next and the one after.
        for (name, next, after) in [
            ("foo", "foo (1)", "foo (2)"),
            ("foo(1)", "foo(1) (1)", "foo(1) (2)"),
            ("foo.tar", "foo (1).tar", "foo (2).tar"),
            ("foo.tar.gz", "foo (1).tar.gz", "foo (2).tar.gz"),
            (".bashrc", ".bashrc (1)", ".bashrc (2)"),
            (
                "fizz buzz.torrent",
                "fizz buzz (1).torrent",
                "fizz buzz (2).torrent",
            ),
            (
                "rawr 2023.12.15.txt",
                "rawr 2023.12.15 (1).txt",
                "rawr 2023.12.15 (2).txt",
            ),
            ("IMG_7934.JPEG", "IMG_7934 (1).JPEG", "IMG_7934 (2).JPEG"),
            ("my song.mp3", "my song (1).mp3", "my song (2).mp3"),
            ("archive.7z", "archive (1).7z", "archive (2).7z"),
            ("foo/bar/fizz", "foo/bar/fizz (1)", "foo/bar/fizz (2)"),
            (
                "新完全マスター　N2　文法.pdf",
                "新完全マスター　N2　文法 (1).pdf",
                "新完全マスター　N2　文法 (2).pdf",
            ),
        ] {
            assert_eq!(next_name(name), next, "{name}");
            assert_eq!(next_name(next), after, "{next}");
        }
        for (name, next) in [
            ("foo (99)", "foo (100)"),
            ("foo (0)", "foo (0) (1)"),
            ("foo (-1)", "foo (-1) (1)"),
            ("a (1) (", "a (1) ( (1)"),
        ] {
            assert_eq!(next_name(name), next, "{name}");
        }
    }

    fn body(parts: &[&[u8]]) -> impl Stream<Item = io::Result<Bytes>> + use<> {
        let parts: Vec<io::Result<Bytes>> = parts
            .iter()
            .map(|p| Ok(Bytes::copy_from_slice(p)))
            .collect();
        futures_util::stream::iter(parts)
    }

    fn inbox() -> (tempfile::TempDir, Arc<Taildrop>) {
        let dir = tempfile::tempdir().unwrap();
        let taildrop = Taildrop::new(Place::Inbox(dir.path().join("files")));
        (dir, taildrop)
    }

    #[tokio::test]
    async fn receives_resumes_and_renames() {
        let (dir, taildrop) = inbox();
        let files = dir.path().join("files");
        let mut events = taildrop.subscribe();
        let count = taildrop.waiting_count();
        assert_eq!(
            taildrop
                .put(
                    "n1",
                    "a.txt",
                    "phone",
                    body(&[b"hello ", b"world"]),
                    0,
                    Some(11)
                )
                .await,
            Ok(11)
        );
        assert_eq!(std::fs::read(files.join("a.txt")).unwrap(), b"hello world");
        #[cfg(unix)]
        assert_eq!(
            std::os::unix::fs::PermissionsExt::mode(
                &std::fs::metadata(&files).unwrap().permissions()
            ) & 0o777,
            0o700
        );
        assert_eq!(
            events.recv().await.unwrap(),
            ShareEvent::Received {
                name: "a.txt".into(),
                size: 11,
                from: "phone".into()
            }
        );
        assert_eq!(*count.borrow(), 1);

        // Cut off: the partial file stays and does not count.
        let cut = futures_util::stream::iter(vec![
            Ok(Bytes::from_static(b"0123456789")),
            Err(io::Error::from(io::ErrorKind::ConnectionReset)),
        ]);
        assert!(matches!(
            taildrop.put("n1", "b.bin", "phone", cut, 0, Some(20)).await,
            Err(PutError::Io(_))
        ));
        assert_eq!(taildrop.waiting().unwrap().len(), 1);
        assert_eq!(taildrop.partial_files("n1").unwrap(), ["b.bin.n1.partial"]);
        assert!(taildrop.partial_files("n2").unwrap().is_empty());
        let hashes: Vec<_> = taildrop.hashes("n1", "b.bin").collect().await;
        assert_eq!(hashes.len(), 1);
        let line: BlockChecksum = serde_json::from_slice(hashes[0].as_ref().unwrap()).unwrap();
        assert_eq!(line, BlockChecksum::of(b"0123456789"));
        // Another sender has no partial file of that name.
        assert!(
            taildrop
                .hashes("n2", "b.bin")
                .collect::<Vec<_>>()
                .await
                .is_empty()
        );
        // Past what this node has.
        assert_eq!(
            taildrop
                .put("n1", "b.bin", "phone", body(&[b"x"]), 11, Some(9))
                .await,
            Err(PutError::Range)
        );
        assert_eq!(
            taildrop
                .put("n1", "b.bin", "phone", body(&[b"abcdefghij"]), 10, Some(10))
                .await,
            Ok(20)
        );
        assert_eq!(
            std::fs::read(files.join("b.bin")).unwrap(),
            b"0123456789abcdefghij"
        );
        assert!(taildrop.partial_files("n1").unwrap().is_empty());

        // The same content again takes the same name; other content a new one.
        assert_eq!(
            taildrop
                .put("n2", "a.txt", "laptop", body(&[b"hello world"]), 0, None)
                .await,
            Ok(11)
        );
        let _ = events.recv().await;
        assert_eq!(
            events.recv().await.unwrap(),
            ShareEvent::Received {
                name: "a.txt".into(),
                size: 11,
                from: "laptop".into()
            }
        );
        taildrop
            .put("n2", "a.txt", "laptop", body(&[b"other"]), 0, Some(5))
            .await
            .unwrap();
        assert_eq!(std::fs::read(files.join("a (1).txt")).unwrap(), b"other");
        // Short and long bodies fail.
        assert!(matches!(
            taildrop
                .put("n2", "c", "laptop", body(&[b"abc"]), 0, Some(4))
                .await,
            Err(PutError::Io(_))
        ));
        assert!(matches!(
            taildrop
                .put("n2", "c", "laptop", body(&[b"abcde"]), 0, Some(4))
                .await,
            Err(PutError::Io(_))
        ));
        assert_eq!(
            taildrop
                .put("n2", "../x", "laptop", body(&[]), 0, Some(0))
                .await,
            Err(PutError::InvalidName)
        );
        let names: Vec<String> = taildrop
            .waiting()
            .unwrap()
            .into_iter()
            .map(|f| f.name)
            .collect();
        assert_eq!(names, ["a (1).txt", "a.txt", "b.bin"]);
        assert_eq!(*count.borrow(), 3);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_planted_partial_file_is_refused() {
        let (dir, taildrop) = inbox();
        let files = dir.path().join("files");
        std::fs::create_dir_all(&files).unwrap();
        let secret = dir.path().join("secret");
        std::fs::write(&secret, b"keep").unwrap();
        std::os::unix::fs::symlink(&secret, files.join("s.n1.partial")).unwrap();
        assert!(matches!(
            taildrop
                .put("n1", "s", "x", body(&[b"evil"]), 0, Some(4))
                .await,
            Err(PutError::Io(_))
        ));
        std::fs::hard_link(&secret, files.join("h.n1.partial")).unwrap();
        assert!(matches!(
            taildrop
                .put("n1", "h", "x", body(&[b"evil"]), 0, Some(4))
                .await,
            Err(PutError::Io(_))
        ));
        assert_eq!(std::fs::read(&secret).unwrap(), b"keep");
        // A link in the inbox is not a waiting file and cannot be taken.
        std::os::unix::fs::symlink(&secret, files.join("link")).unwrap();
        assert!(taildrop.waiting().unwrap().is_empty());
        let out = tempfile::tempfile().unwrap();
        assert_eq!(
            taildrop.take("link", out).await.unwrap_err().kind,
            ShareErrorKind::NotFound
        );
    }

    #[tokio::test]
    async fn take_and_delete() {
        let (dir, taildrop) = inbox();
        taildrop
            .put("n1", "a.txt", "p", body(&[b"data"]), 0, Some(4))
            .await
            .unwrap();
        taildrop
            .put("n1", "b.txt", "p", body(&[b"more"]), 0, Some(4))
            .await
            .unwrap();
        let path = dir.path().join("out");
        let out = std::fs::File::create(&path).unwrap();
        assert_eq!(taildrop.take("a.txt", out).await, Ok(4));
        assert_eq!(std::fs::read(&path).unwrap(), b"data");
        assert_eq!(*taildrop.waiting_count().borrow(), 1);
        // Read-only destinations and missing files.
        {
            let ro = std::fs::File::open(&path).unwrap();
            assert_eq!(
                taildrop.take("b.txt", ro).await.unwrap_err().kind,
                ShareErrorKind::Invalid
            );
        }
        let out = tempfile::tempfile().unwrap();
        assert_eq!(
            taildrop.take("a.txt", out).await.unwrap_err().kind,
            ShareErrorKind::NotFound
        );
        assert_eq!(
            taildrop.delete("../b.txt").unwrap_err().kind,
            ShareErrorKind::NotFound
        );
        taildrop.delete("b.txt").unwrap();
        assert!(taildrop.waiting().unwrap().is_empty());
        assert_eq!(*taildrop.waiting_count().borrow(), 0);
    }

    #[tokio::test]
    async fn direct_mode_and_the_sweeper() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("Taildrop");
        let taildrop = Taildrop::new(Place::Directory(target.clone()));
        taildrop
            .put("n1", "a.txt", "p", body(&[b"data"]), 0, Some(4))
            .await
            .unwrap();
        assert_eq!(std::fs::read(target.join("a.txt")).unwrap(), b"data");
        assert!(taildrop.waiting().unwrap().is_empty());
        let out = tempfile::tempfile().unwrap();
        assert_eq!(
            taildrop.take("a.txt", out).await.unwrap_err().kind,
            ShareErrorKind::Invalid
        );
        let cut = futures_util::stream::iter(vec![Err(io::Error::from(io::ErrorKind::BrokenPipe))]);
        let _ = taildrop.put("n1", "b", "p", cut, 0, Some(3)).await;
        assert!(target.join("b.n1.partial").exists());
        taildrop.sweep(SystemTime::now());
        assert!(target.join("b.n1.partial").exists(), "too recent");
        taildrop.sweep(SystemTime::now() + PARTIAL_LIFETIME + Duration::from_secs(1));
        assert!(!target.join("b.n1.partial").exists());
        assert!(target.join("a.txt").exists());
        // Switching back to an inbox.
        taildrop.set_place(Place::Inbox(dir.path().join("inbox")));
        assert!(!taildrop.is_direct());
    }

    #[tokio::test]
    async fn a_read_only_destination_keeps_even_an_empty_file_waiting() {
        let (dir, taildrop) = inbox();
        taildrop
            .put("n1", "empty", "p", body(&[]), 0, Some(0))
            .await
            .unwrap();
        let path = dir.path().join("out");
        std::fs::write(&path, b"").unwrap();
        let ro = File::open(&path).unwrap();
        assert_eq!(
            taildrop.take("empty", ro).await.unwrap_err().kind,
            ShareErrorKind::Invalid
        );
        assert_eq!(
            taildrop.take("empty", File::create(path).unwrap()).await,
            Ok(0)
        );
    }

    #[test]
    fn client_files_are_checked() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f");
        std::fs::write(&path, b"abc").unwrap();
        assert_eq!(check_readable(&File::open(&path).unwrap()), Ok(3));
        let wo = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        assert_eq!(
            check_readable(&wo).unwrap_err().kind,
            ShareErrorKind::Invalid
        );
        assert!(check_writable(&wo).is_ok());
        #[cfg(unix)]
        let d = File::open(dir.path()).unwrap();
        #[cfg(windows)]
        let d = {
            use std::os::windows::fs::OpenOptionsExt;
            std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(0x0200_0000)
                .open(dir.path())
                .unwrap()
        };
        assert_eq!(
            check_readable(&d).unwrap_err().kind,
            ShareErrorKind::Invalid
        );
    }
}
