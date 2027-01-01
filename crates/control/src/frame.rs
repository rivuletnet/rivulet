//! Size-limited newline framing. The delimiter does not count towards the bound.
use serde::Serialize;
use std::io::{self, Write};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

/// Default maximum JSON payload size of a request, excluding its terminating
/// newline: the kernel parses it before it knows what is asked.
pub const DEFAULT_MESSAGE_LIMIT: usize = 1024 * 1024;
/// The same of what the kernel sends. A list with an entry for each of many
/// thousand nodes or rules comes whole.
pub const DEFAULT_REPLY_LIMIT: usize = 16 * DEFAULT_MESSAGE_LIMIT;

#[derive(Debug, thiserror::Error)]
pub(crate) enum FrameError {
    #[error("Message too large")]
    Limit,
    #[error(transparent)]
    Io(#[from] io::Error),
}

pub(crate) struct Reader<R> {
    input: BufReader<R>,
    limit: usize,
    partial: Vec<u8>,
}
impl<R: AsyncRead + Unpin> Reader<R> {
    pub(crate) fn new(input: R, limit: usize) -> Self {
        Self {
            input: BufReader::new(input),
            limit,
            partial: Vec::new(),
        }
    }
    // Keep incomplete frames across select! cancellations.
    pub(crate) async fn next(&mut self) -> Result<Option<Vec<u8>>, FrameError> {
        loop {
            let chunk = self.input.fill_buf().await?;
            if chunk.is_empty() {
                return if self.partial.is_empty() {
                    Ok(None)
                } else {
                    Err(io::Error::new(io::ErrorKind::UnexpectedEof, "Unterminated frame").into())
                };
            }
            let end = chunk.iter().position(|&b| b == b'\n');
            let len = end.unwrap_or(chunk.len());
            if len > self.limit - self.partial.len() {
                return Err(FrameError::Limit);
            }
            self.partial.extend_from_slice(&chunk[..len]);
            self.input.consume(len + usize::from(end.is_some()));
            if end.is_some() {
                return Ok(Some(std::mem::take(&mut self.partial)));
            }
        }
    }
}

pub(crate) struct Frame {
    bytes: Vec<u8>,
    limit: usize,
}
impl Frame {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            bytes: Vec::new(),
            limit,
        }
    }
    pub(crate) fn json(&mut self, value: &impl Serialize) -> Result<(), FrameError> {
        serde_json::to_writer(self, value).map_err(|e| {
            if e.io_error_kind() == Some(io::ErrorKind::FileTooLarge) {
                FrameError::Limit
            } else {
                FrameError::Io(io::Error::other(e))
            }
        })
    }
    /// The message without a delimiter.
    pub(crate) fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
    pub(crate) async fn send(mut self, output: &mut (impl AsyncWrite + Unpin)) -> io::Result<()> {
        self.bytes.push(b'\n');
        output.write_all(&self.bytes).await
    }
}
impl Write for Frame {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.len() > self.limit - self.bytes.len() {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        self.bytes.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Reads newline-framed messages from the local control socket like
/// [`Reader`], keeping the files the client sends along (`SCM_RIGHTS`)
/// in arrival order for the requests that take them.
pub(crate) struct SocketReader {
    socket: crate::local::ReadHalf,
    limit: usize,
    /// Bytes read and not yet framed.
    buffered: Vec<u8>,
    partial: Vec<u8>,
    files: std::collections::VecDeque<std::fs::File>,
}

impl SocketReader {
    pub(crate) fn new(socket: crate::local::ReadHalf, limit: usize) -> Self {
        Self {
            socket,
            limit,
            buffered: Vec::new(),
            partial: Vec::new(),
            files: std::collections::VecDeque::new(),
        }
    }

    /// The oldest descriptor not taken yet.
    #[cfg(unix)]
    pub(crate) fn take_file(&mut self) -> Option<std::fs::File> {
        self.files.pop_front()
    }

    /// Like [`Reader::next`]; cancel-safe.
    pub(crate) async fn next(&mut self) -> Result<Option<Vec<u8>>, FrameError> {
        loop {
            if !self.buffered.is_empty() {
                let end = self.buffered.iter().position(|&b| b == b'\n');
                let len = end.unwrap_or(self.buffered.len());
                if len > self.limit - self.partial.len() {
                    return Err(FrameError::Limit);
                }
                self.partial.extend_from_slice(&self.buffered[..len]);
                self.buffered.drain(..len + usize::from(end.is_some()));
                if end.is_some() {
                    return Ok(Some(std::mem::take(&mut self.partial)));
                }
                continue;
            }
            if self.fill().await? == 0 {
                return if self.partial.is_empty() {
                    Ok(None)
                } else {
                    Err(io::Error::new(io::ErrorKind::UnexpectedEof, "Unterminated frame").into())
                };
            }
        }
    }

    /// Reads what is there, with any files; answers how many bytes.
    async fn fill(&mut self) -> io::Result<usize> {
        crate::local::recv(&mut self.socket, &mut self.buffered, &mut self.files).await
    }
}
