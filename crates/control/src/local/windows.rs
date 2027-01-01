//! A named pipe. Its access list decides who may connect: the system,
//! administrators, the user the daemon runs as and those the configuration
//! names. With the console user allowed, everyone at the computer may open
//! it, and the user of the process that did is checked.
use crate::access::LocalUsers;
use rivulet_windows::{
    fs::{Descriptor, owner},
    pipe::{FileAccess, PipeClient},
    user::{ADMINISTRATORS, SYSTEM, Token, current, pipe_client},
};
use std::{
    collections::VecDeque,
    fs::File,
    io,
    os::windows::io::AsHandle,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, split},
    net::windows::named_pipe::{ClientOptions, NamedPipeServer, PipeMode, ServerOptions},
};

/// Both ends are generic streams here; only a type can name the halves.
type Stream = Box<dyn Pipe>;
pub(crate) trait Pipe: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + Unpin {}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + Unpin> Pipe for T {}

pub(crate) type ReadHalf = tokio::io::ReadHalf<Stream>;
pub(crate) type WriteHalf = tokio::io::WriteHalf<Stream>;

// Win32 error codes.
const ERROR_ACCESS_DENIED: i32 = 5;
const ERROR_PIPE_BUSY: i32 = 231;

/// Connects to a server, which must be [`trusted`].
pub(crate) async fn connect(path: &Path) -> io::Result<(ReadHalf, WriteHalf)> {
    // Every instance taken: the server makes the next one at once.
    let mut tries = 0;
    let client = loop {
        match ClientOptions::new().open(path) {
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) && tries < 100 => {
                tries += 1;
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            result => break result?,
        }
    };
    let owner = owner(client.as_handle())?;
    if !trusted(path, &owner, &current()?) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "another program uses the name of the control pipe",
        ));
    }
    Ok(split(Box::new(client) as Stream))
}

/// Whether `me` may talk to the pipe at `path` that belongs to `owner`: to
/// the system, administrators or the user itself. Anyone can create a pipe
/// with a name nobody uses yet, and any program of the user's could wait for
/// the clients of a system daemon that does not run.
fn trusted(path: &Path, owner: &str, me: &str) -> bool {
    owner == SYSTEM
        || owner == ADMINISTRATORS
        || (owner == me && !path.as_os_str().eq_ignore_ascii_case(crate::SYSTEM_PIPE))
}

/// The pipe, with an instance waiting for the next client.
#[derive(Debug)]
pub(crate) struct Listener {
    path: PathBuf,
    next: NamedPipeServer,
}

impl Listener {
    pub(crate) async fn bind(path: &Path, users: &LocalUsers) -> io::Result<Self> {
        let next = instance(path, users, true).map_err(|e| {
            if e.raw_os_error() == Some(ERROR_ACCESS_DENIED) {
                io::Error::new(io::ErrorKind::AddrInUse, "the pipe exists already")
            } else {
                e
            }
        })?;
        Ok(Self {
            path: path.to_owned(),
            next,
        })
    }

    pub(crate) fn adopt(path: &Path, users: &LocalUsers) -> io::Result<Self> {
        Ok(Self {
            path: path.to_owned(),
            next: instance(path, users, false)?,
        })
    }

    /// Lets `users` in from now on. Every instance shares one access list.
    pub(crate) fn allow(&mut self, users: &LocalUsers) -> io::Result<()> {
        access(users)?.apply_to(self.next.as_handle())
    }

    /// The next connection; `None` for one of a user who is not allowed.
    /// Cancel-safe.
    pub(crate) async fn accept(
        &mut self,
        users: &LocalUsers,
        _: Option<&tokio::sync::mpsc::UnboundedSender<i32>>,
    ) -> io::Result<Option<((ReadHalf, Option<PipeClient>), WriteHalf)>> {
        let connected = self.next.connect().await;
        // The next instance comes first, so that the name never goes away.
        let pipe = std::mem::replace(&mut self.next, instance(&self.path, users, false)?);
        // The client may have left again.
        let allowed = connected.is_ok() && (!users.allows_console_user() || admits(users, &pipe));
        Ok(allowed.then(|| {
            // Failure to identify a file source need not break ordinary calls.
            let client = PipeClient::identify(pipe.as_handle()).ok();
            let (read, write) = split(Box::new(pipe) as Stream);
            ((read, client), write)
        }))
    }

    /// A pipe does not outlive its instances, so there is nothing to repair.
    pub(crate) fn is_dead(&self, _: &io::Error) -> bool {
        false
    }
    pub(crate) fn handed_over(&self) -> bool {
        false
    }
    pub(crate) fn rebind(&mut self, _: &LocalUsers) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// Whether the process at the other end of `pipe` runs as an allowed user,
/// or has an administrator's rights.
fn admits(users: &LocalUsers, pipe: &NamedPipeServer) -> bool {
    pipe_client(pipe.as_handle())
        .and_then(Token::of_process)
        .and_then(|token| {
            let user = token.user()?;
            Ok(user == SYSTEM || users.allows(&user) || token.is_administrator()?)
        })
        .unwrap_or(false)
}

fn access(users: &LocalUsers) -> io::Result<Descriptor> {
    let others = users.others();
    let mut others: Vec<&str> = others.iter().map(String::as_str).collect();
    if users.allows_console_user() {
        // Whoever logged in at the computer or by remote desktop.
        others.push("IU");
    }
    Descriptor::pipe(&others)
}

fn instance(path: &Path, users: &LocalUsers, first: bool) -> io::Result<NamedPipeServer> {
    create(path, first, access(users)?, true)
}

/// A local, SYSTEM-only pipe between the service and its kernels. The
/// caller must still identify its peer before handing over any resources.
pub fn system_pipe_instance(path: &Path, first: bool) -> io::Result<NamedPipeServer> {
    create(path, first, Descriptor::parse("D:P(A;;GA;;;SY)")?, false)
}

#[allow(unsafe_code)]
fn create(
    path: &Path,
    first: bool,
    access: Descriptor,
    reconfigurable: bool,
) -> io::Result<NamedPipeServer> {
    let mut attributes = access.attributes();
    // SAFETY: valid security attributes, which outlive the call.
    unsafe {
        ServerOptions::new()
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            .write_dac(reconfigurable)
            .pipe_mode(PipeMode::Byte)
            .create_with_security_attributes_raw(path, (&raw mut attributes).cast())
    }
}

/// Reads what is there; answers how many bytes. Cancel-safe.
pub(crate) async fn recv(
    read: &mut ReadHalf,
    buffered: &mut Vec<u8>,
    _: &mut VecDeque<File>,
) -> io::Result<usize> {
    buffered.reserve(16 * 1024);
    read.read_buf(buffered).await
}

/// Only local named pipes can carry a client's handle values.
pub(crate) fn is_local(path: &Path) -> bool {
    let prefix = br"\\.\pipe\";
    path.as_os_str()
        .as_encoded_bytes()
        .get(..prefix.len())
        .is_some_and(|p| p.eq_ignore_ascii_case(prefix))
}

pub(crate) fn file_access(method: &str) -> Option<FileAccess> {
    use crate::methods::{Method, TailscaleFileSend, TailscaleFileTake};
    match method {
        TailscaleFileSend::NAME => Some(FileAccess::Read),
        TailscaleFileTake::NAME => Some(FileAccess::Write),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_system_serves_the_system_pipe() {
        let me = "S-1-5-21-1-2-3-1001";
        let mine = Path::new(r"\\.\pipe\rivulet-S-1-5-21-1-2-3-1001");
        assert!(!is_local(Path::new(r"\\host\pipe\rivulet")));
        for pipe in [
            Path::new(crate::SYSTEM_PIPE),
            Path::new(r"\\.\PIPE\Rivulet"),
            mine,
        ] {
            assert!(is_local(pipe));
            assert!(trusted(pipe, SYSTEM, me) && trusted(pipe, ADMINISTRATORS, me));
            assert!(!trusted(pipe, "S-1-5-21-1-2-3-1002", me));
            assert_eq!(trusted(pipe, me, me), pipe == mine);
        }
    }
}
