//! Where a test's control socket is, and a client that knows only bytes.
use std::{
    io,
    path::{Path, PathBuf},
};

#[cfg(unix)]
pub type Stream = tokio::net::UnixStream;
#[cfg(windows)]
pub type Stream = tokio::net::windows::named_pipe::NamedPipeClient;

/// A socket path belonging to `dir`.
pub fn socket_path(dir: &Path) -> PathBuf {
    if cfg!(windows) {
        let name = dir.file_name().unwrap().to_string_lossy();
        PathBuf::from(format!(r"\\.\pipe\rivulet-test-{name}"))
    } else {
        dir.join("s")
    }
}

#[cfg(unix)]
pub async fn connect(path: &Path) -> io::Result<Stream> {
    Stream::connect(path).await
}
#[cfg(windows)]
pub async fn connect(path: &Path) -> io::Result<Stream> {
    tokio::net::windows::named_pipe::ClientOptions::new().open(path)
}
