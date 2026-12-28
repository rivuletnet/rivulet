//! A Unix socket. Its file mode and the peer credential check decide who may
//! connect.
use crate::access::LocalUsers;
use std::{
    collections::VecDeque,
    fs::{self, File},
    io,
    os::{
        fd::{AsFd, OwnedFd},
        unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::unix::AsyncFd,
    net::{UnixSocket, UnixStream},
    sync::mpsc::UnboundedSender,
    time::timeout,
};

pub(crate) use tokio::net::unix::{OwnedReadHalf as ReadHalf, OwnedWriteHalf as WriteHalf};

/// The most files a connection holds that no request took yet; more are
/// closed.
const PENDING_FILES: usize = 8;

/// Connects to a server.
pub(crate) async fn connect(path: &Path) -> io::Result<(ReadHalf, WriteHalf)> {
    Ok(UnixStream::connect(path).await?.into_split())
}

#[derive(Debug)]
struct SocketPath {
    path: PathBuf,
    dev: u64,
    ino: u64,
    /// Set when another process took the socket over: the path stays.
    keep: Arc<AtomicBool>,
}
impl Drop for SocketPath {
    fn drop(&mut self) {
        if self.keep.load(Ordering::SeqCst) {
            return;
        }
        if let Ok(m) = fs::symlink_metadata(&self.path)
            && (m.dev(), m.ino()) == (self.dev, self.ino)
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}

type Socket = AsyncFd<std::os::unix::net::UnixListener>;

/// The listening socket and its path.
#[derive(Debug)]
pub(crate) struct Listener {
    // Unlink before closing the listener so another binder cannot mistake it for stale.
    path: SocketPath,
    listener: Socket,
    handover: Arc<Mutex<OwnedFd>>,
    /// Whether the directory's search bits were opened for other users.
    dir_opened: bool,
    /// When to look whether the system took the socket away.
    #[cfg(target_os = "macos")]
    health: tokio::time::Interval,
}

impl Listener {
    pub(crate) async fn bind(path: &Path, users: &LocalUsers) -> io::Result<Self> {
        let path = std::path::absolute(path)?;
        let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)?;
        // Whoever made it could put another socket in the place of this one.
        // Root is told where to go.
        let me = crate::current_user();
        if me != 0 && fs::symlink_metadata(parent)?.uid() != me {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{} belongs to another user", parent.display()),
            ));
        }
        // Serialize stale probes, unlink and bind among competing Rivulet starters.
        let guard = fs::File::open(parent)?;
        guard.try_lock().map_err(io::Error::from)?;
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_socket() => {
                match timeout(Duration::from_secs(1), UnixStream::connect(&path)).await {
                    Ok(Err(e)) if e.kind() == io::ErrorKind::ConnectionRefused => {
                        fs::remove_file(&path)?
                    }
                    Ok(Err(e)) if e.kind() == io::ErrorKind::NotFound => (),
                    Ok(Err(e)) => return Err(e),
                    _ => {
                        return Err(io::Error::new(
                            io::ErrorKind::AddrInUse,
                            "Socket is listening",
                        ));
                    }
                }
            }
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "Path is not a socket",
                ));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        let socket = UnixSocket::new_stream()?;
        socket.bind(&path)?;
        let meta = fs::symlink_metadata(&path)?;
        let path = SocketPath {
            path,
            dev: meta.dev(),
            ino: meta.ino(),
            keep: Arc::default(),
        };
        let listener = socket.listen(128)?.into_std()?;
        Self::new(path, listener, users)
    }

    /// Serves a listening socket bound at `path` by another process.
    pub(crate) fn adopt(
        path: &Path,
        listener: std::os::unix::net::UnixListener,
        users: &LocalUsers,
    ) -> io::Result<Self> {
        let path = std::path::absolute(path)?;
        let meta = fs::symlink_metadata(&path)?;
        listener.set_nonblocking(true)?;
        let path = SocketPath {
            path,
            dev: meta.dev(),
            ino: meta.ino(),
            keep: Arc::default(),
        };
        Self::new(path, listener, users)
    }

    fn new(
        path: SocketPath,
        listener: std::os::unix::net::UnixListener,
        users: &LocalUsers,
    ) -> io::Result<Self> {
        let mut dir_opened = false;
        open_to_others(&path.path, users.shared(), &mut dir_opened)?;
        let handover = Arc::new(Mutex::new(listener.as_fd().try_clone_to_owned()?));
        Ok(Self {
            path,
            listener: register_listener(listener)?,
            handover,
            dir_opened,
            #[cfg(target_os = "macos")]
            health: tokio::time::interval(Duration::from_secs(5)),
        })
    }

    pub(crate) fn duplicate(&self) -> io::Result<OwnedFd> {
        self.listener.get_ref().as_fd().try_clone_to_owned()
    }
    pub(crate) fn handover(&self) -> Arc<Mutex<OwnedFd>> {
        self.handover.clone()
    }
    pub(crate) fn keep_path(&self) -> Arc<AtomicBool> {
        self.path.keep.clone()
    }
    /// Another process took the socket over.
    pub(crate) fn handed_over(&self) -> bool {
        self.path.keep.load(Ordering::SeqCst)
    }

    /// Lets `users` in from now on.
    pub(crate) fn allow(&mut self, users: &LocalUsers) -> io::Result<()> {
        open_to_others(&self.path.path, users.shared(), &mut self.dir_opened)
    }

    /// The next connection; `None` for one of a user who is not allowed.
    /// Cancel-safe.
    pub(crate) async fn accept(
        &mut self,
        users: &LocalUsers,
        clients: Option<&UnboundedSender<i32>>,
    ) -> io::Result<Option<(ReadHalf, WriteHalf)>> {
        #[cfg(target_os = "macos")]
        let stream = loop {
            tokio::select! {
                result = accept_control(&self.listener) => break result?,
                _ = self.health.tick() => {
                    if matches!(rustix::net::sockopt::socket_recv_buffer_size(self.listener.get_ref()), Ok(0)) {
                        return Err(io::ErrorKind::NotConnected.into());
                    }
                }
            }
        };
        #[cfg(not(target_os = "macos"))]
        let stream = accept_control(&self.listener).await?;
        let allowed = stream
            .peer_cred()
            .ok()
            .filter(|cred| users.allows(&cred.uid()));
        if let (Some(clients), Some(pid)) = (clients, allowed.and_then(|cred| cred.pid())) {
            let _ = clients.send(pid);
        }
        Ok(allowed.is_some().then(|| stream.into_split()))
    }

    /// Whether the system took the socket away, so that only
    /// [`Listener::rebind`] helps.
    pub(crate) fn is_dead(&self, error: &io::Error) -> bool {
        rivulet_transport::batch_udp::socket_is_dead(error)
            || error.raw_os_error() == Some(libc::EINVAL)
    }

    /// Only unlink the inode this server bound. Serialize with other binders;
    /// a failed bind leaves the path available for a later retry.
    pub(crate) fn rebind(&mut self, users: &LocalUsers) -> io::Result<()> {
        let path = &mut self.path;
        let guard = fs::File::open(path.path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
        guard.try_lock().map_err(io::Error::from)?;
        match fs::symlink_metadata(&path.path) {
            Ok(meta) if (meta.dev(), meta.ino()) == (path.dev, path.ino) => {
                fs::remove_file(&path.path)?
            }
            Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let socket = UnixSocket::new_stream()?;
        socket.bind(&path.path)?;
        let meta = fs::symlink_metadata(&path.path)?;
        (path.dev, path.ino) = (meta.dev(), meta.ino());
        open_to_others(&path.path, users.shared(), &mut self.dir_opened)?;
        let listener = register_listener(socket.listen(128)?.into_std()?)?;
        *self.handover.lock().unwrap() = listener.get_ref().as_fd().try_clone_to_owned()?;
        self.listener = listener;
        Ok(())
    }
}

/// Reads what is there, with any descriptors; answers how many bytes.
/// Cancel-safe.
pub(crate) async fn recv(
    read: &mut ReadHalf,
    buffered: &mut Vec<u8>,
    files: &mut VecDeque<File>,
) -> io::Result<usize> {
    use rustix::net::{RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags};
    use std::mem::MaybeUninit;
    let stream = read.as_ref();
    loop {
        stream.readable().await?;
        let mut chunk = [0u8; 16 * 1024];
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(PENDING_FILES))];
        let mut control = RecvAncillaryBuffer::new(&mut space);
        #[cfg(any(target_os = "linux", target_os = "android"))]
        let flags = RecvFlags::CMSG_CLOEXEC;
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        let flags = RecvFlags::empty();
        let received = stream.try_io(tokio::io::Interest::READABLE, || {
            let mut iov = [io::IoSliceMut::new(&mut chunk)];
            rustix::net::recvmsg(stream, &mut iov, &mut control, flags)
                .map(|m| m.bytes)
                .map_err(io::Error::from)
        });
        let n = match received {
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
            Err(e) => return Err(e),
        };
        for message in control.drain() {
            if let RecvAncillaryMessage::ScmRights(fds) = message {
                for fd in fds {
                    #[cfg(not(any(target_os = "linux", target_os = "android")))]
                    let _ = rustix::io::fcntl_setfd(&fd, rustix::io::FdFlags::CLOEXEC);
                    if files.len() < PENDING_FILES {
                        files.push_back(fd.into());
                    }
                }
            }
        }
        buffered.extend_from_slice(&chunk[..n]);
        return Ok(n);
    }
}
/// Sends a message with `fd` attached to its first bytes (`SCM_RIGHTS`).
pub(crate) async fn send_with_file(
    write: &mut WriteHalf,
    mut bytes: Vec<u8>,
    file: &File,
) -> io::Result<()> {
    use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags};
    use std::mem::MaybeUninit;
    use tokio::io::AsyncWriteExt;
    bytes.push(b'\n');
    let stream = write.as_ref();
    let sent = loop {
        stream.writable().await?;
        let fds = [file.as_fd()];
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut control = SendAncillaryBuffer::new(&mut space);
        if !control.push(SendAncillaryMessage::ScmRights(&fds)) {
            return Err(io::Error::other("no room for the descriptor"));
        }
        match stream.try_io(tokio::io::Interest::WRITABLE, || {
            rustix::net::sendmsg(
                stream,
                &[io::IoSlice::new(&bytes)],
                &mut control,
                SendFlags::empty(),
            )
            .map_err(io::Error::from)
        }) {
            Ok(n) => break n,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
            Err(e) => return Err(e),
        }
    };
    write.write_all(&bytes[sent..]).await
}

#[allow(unsafe_code)]
fn register_listener(listener: std::os::unix::net::UnixListener) -> io::Result<Socket> {
    // SAFETY: AsyncFd owns the UnixListener and its stable, nonblocking fd.
    unsafe { AsyncFd::register_with_interest(listener, tokio::io::Interest::READABLE) }
        .map_err(io::Error::from)
}

// Linux can report a persistent read hangup on a shutdown Unix listener
// while accept still returns EAGAIN. Inspect readiness before accepting:
// an accept loop that only retries EAGAIN never returns to its caller.
async fn accept_control(listener: &Socket) -> io::Result<UnixStream> {
    loop {
        let mut ready = listener.readable().await?;
        if ready.ready().is_read_closed() {
            return Err(io::ErrorKind::NotConnected.into());
        }
        if let Ok(accepted) = ready.try_io(|io| io.get_ref().accept()) {
            let (stream, _) = accepted?;
            stream.set_nonblocking(true)?;
            return UnixStream::from_std(stream);
        }
    }
}

/// Sets the socket's permissions: private to the daemon's user (0600), or
/// reachable by everyone (0666) when other users are allowed; the peer
/// credential check still admits only those. Other users also need to search
/// the directory, so its group and other search bits are added while shared,
/// and removed again later only if they were added here (`dir_opened`).
fn open_to_others(socket: &Path, shared: bool, dir_opened: &mut bool) -> io::Result<()> {
    fs::set_permissions(
        socket,
        fs::Permissions::from_mode(if shared { 0o666 } else { 0o600 }),
    )?;
    let Some(parent) = socket.parent() else {
        return Ok(());
    };
    let mode = fs::metadata(parent)?.permissions().mode() & 0o7777;
    if shared && mode & 0o011 != 0o011 {
        fs::set_permissions(parent, fs::Permissions::from_mode(mode | 0o011))?;
        *dir_opened = true;
    } else if !shared && *dir_opened {
        fs::set_permissions(parent, fs::Permissions::from_mode(mode & !0o011))?;
        *dir_opened = false;
    }
    Ok(())
}
