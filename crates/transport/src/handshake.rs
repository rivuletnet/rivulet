//! Plumbing shared by inbounds that read a handshake from a TCP connection
//! and then relay it: buffered handshake reads, a lingering error reply and
//! the established stream.
use rivulet_core::{
    buf::{AllocHint, BufPool},
    stream::Duplex,
};
use std::{io, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

/// Bytes requested from the socket per handshake read.
const HANDSHAKE_READ: usize = 4096;

/// Buffered reads over a connection whose handshake messages are parsed in
/// place. Bytes read past the last message stay buffered and become the first
/// chunk of the established stream, so data a client sends early is not lost.
#[derive(Debug)]
pub struct Handshake {
    /// The client connection, for writing replies during the handshake.
    pub stream: TcpStream,
    buf: Vec<u8>,
    pos: usize,
}

impl Handshake {
    /// Starts reading a handshake with nothing buffered.
    pub fn new(stream: TcpStream) -> Self {
        Self {
            stream,
            buf: Vec::new(),
            pos: 0,
        }
    }

    /// Waits until at least `n` unconsumed bytes are buffered and returns them
    /// all. Fails with `UnexpectedEof` if the client closes first.
    pub async fn need(&mut self, n: usize) -> io::Result<&[u8]> {
        while self.buf.len() - self.pos < n {
            if self.pos == self.buf.len() {
                self.buf.clear();
                self.pos = 0;
            }
            self.buf.reserve(HANDSHAKE_READ.max(n));
            if self.stream.read_buf(&mut self.buf).await? == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        }
        Ok(&self.buf[self.pos..])
    }

    /// Marks `n` buffered bytes as parsed.
    pub fn consume(&mut self, n: usize) {
        assert!(n <= self.buf.len() - self.pos);
        self.pos += n;
    }

    /// Returns the connection and any bytes read past the parsed messages.
    pub fn into_parts(self) -> (TcpStream, Vec<u8>) {
        // A stream with no early payload must not retain the handshake buffer.
        (self.stream, self.buf[self.pos..].to_vec())
    }
}

/// How long a refused connection keeps reading after its error reply, so the
/// kernel does not answer unread client data with a reset that could destroy
/// the reply before the client reads it.
const LINGER: Duration = Duration::from_secs(1);
/// Upper bound on bytes discarded while lingering.
const LINGER_BYTES: usize = 64 * 1024;

/// Sends `reply` on a best-effort basis and half-closes the connection. The
/// rest of the close (draining what the client still sends) continues in the
/// background, so callers are not held up by the linger.
pub async fn reply_and_close(mut stream: TcpStream, reply: &[u8]) {
    if stream.write_all(reply).await.is_err() || stream.shutdown().await.is_err() {
        return;
    }
    tokio::spawn(async move {
        let drain = async {
            let mut scratch = [0; 4096];
            let mut total = 0;
            while total < LINGER_BYTES {
                match stream.read(&mut scratch).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => total += n,
                }
            }
        };
        let _ = tokio::time::timeout(LINGER, drain).await;
    });
}

/// Keeps a connection open without answering until `deadline` or until the
/// client closes it, discarding whatever the client sends, then closes it.
/// This is how an inbound drops a flow: the client sees a destination that
/// does not respond. Dropping the future closes the connection at once.
pub async fn hold_and_close(mut stream: TcpStream, deadline: tokio::time::Instant) {
    let drain = async {
        let mut scratch = [0; 4096];
        loop {
            match stream.read(&mut scratch).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
    };
    let _ = tokio::time::timeout_at(deadline, drain).await;
}

/// Wraps an established connection, returning `early` (if nonempty) as the
/// first received chunk. Every received chunk, including that first one,
/// reserves the framing space in `hint`.
///
/// Both halves give their [`RawSocket`](rivulet_core::stream::RawSocket);
/// the receive half only once it has returned `early`.
pub fn duplex(stream: TcpStream, early: Vec<u8>, pool: BufPool, hint: AllocHint) -> Duplex {
    crate::tcp::halves(stream, early, pool, hint, None)
}
