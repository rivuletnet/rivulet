//! Moving one direction of a relay between two kernel TCP sockets with
//! Linux `splice(2)`: socket → pipe → socket, without copying the payload
//! into user space.
use rivulet_core::stream::RawSocket;
use rustix::pipe::{self, PipeFlags, SpliceFlags};
use std::{
    future::poll_fn,
    io,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    task::{Poll, ready},
};

/// Requested pipe capacity per direction. A larger pipe moves more per
/// `splice` call; the kernel default (64 KiB) costs about a quarter more CPU.
pub const PIPE_SIZE: usize = 256 * 1024;

/// How a spliced direction ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Spliced {
    /// The source ended its sending direction in an orderly way; every
    /// byte before that was written to the destination.
    Ended,
    /// No pipe could be created (for example, descriptors ran out). Nothing
    /// was read, so the caller can move the direction another way.
    Unavailable,
}

/// The socket a splice error came from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SpliceEnd {
    /// The socket read from.
    Source,
    /// The socket written to.
    Destination,
}

/// A socket error that ended a splice, and which socket it came from.
#[derive(Debug)]
pub struct SpliceError {
    /// The socket it came from.
    pub end: SpliceEnd,
    /// The socket's error.
    pub error: io::Error,
}
impl SpliceError {
    fn source(error: io::Error) -> Self {
        Self {
            end: SpliceEnd::Source,
            error,
        }
    }
    fn destination(error: io::Error) -> Self {
        Self {
            end: SpliceEnd::Destination,
            error,
        }
    }
}

/// Moves bytes from `from` to `to` until `from` ends, calling `moved` with
/// each count written to `to`. The destination is not closed; the caller
/// ends it like any other send half.
///
/// The pipe is created when the first data is ready, so idle directions
/// hold no pipe. Errors are those of the sockets (for example
/// [`io::ErrorKind::ConnectionReset`]), with the socket they came from;
/// bytes still in the pipe when an error occurs, or when the future is
/// dropped, are lost, as for any aborted relay.
pub async fn splice(
    from: &dyn RawSocket,
    to: &dyn RawSocket,
    moved: &mut (dyn FnMut(u64) + Send),
) -> Result<Spliced, SpliceError> {
    poll_fn(|cx| from.poll_ready(cx))
        .await
        .map_err(SpliceError::source)?;
    let Ok(pipe) = Pipe::new() else {
        return Ok(Spliced::Unavailable);
    };
    let (source, sink) = (from.as_fd(), to.as_fd());
    let mut left = 0;
    poll_fn(|cx| {
        loop {
            if left == 0 {
                ready!(from.poll_ready(cx)).map_err(SpliceError::source)?;
                match from.try_io(&mut || splice_once(source, pipe.write.as_fd(), PIPE_SIZE)) {
                    Ok(0) => return Poll::Ready(Ok(Spliced::Ended)),
                    Ok(n) => left = n,
                    Err(e) if retry(&e) => continue,
                    Err(e) => return Poll::Ready(Err(SpliceError::source(e))),
                }
                // The read consumed a unit of the task's I/O budget. Try the
                // first write with cached readiness.
            } else {
                // Resuming a blocked or partial write: keep the pipe contents
                // and wait on the destination before reading any more.
                ready!(to.poll_ready(cx)).map_err(SpliceError::destination)?;
            }
            match to.try_io(&mut || splice_once(pipe.read.as_fd(), sink, left)) {
                Ok(0) => {
                    return Poll::Ready(Err(SpliceError::destination(
                        io::ErrorKind::WriteZero.into(),
                    )));
                }
                Ok(n) => {
                    left -= n;
                    moved(n as u64);
                }
                Err(e) if retry(&e) => continue,
                Err(e) => return Poll::Ready(Err(SpliceError::destination(e))),
            }
        }
    })
    .await
}

fn retry(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
    )
}

fn splice_once(from: BorrowedFd<'_>, to: BorrowedFd<'_>, len: usize) -> io::Result<usize> {
    Ok(pipe::splice(
        from,
        None,
        to,
        None,
        len,
        SpliceFlags::MOVE | SpliceFlags::NONBLOCK,
    )?)
}

/// A nonblocking pipe, closed on drop.
struct Pipe {
    read: OwnedFd,
    write: OwnedFd,
}
impl Pipe {
    fn new() -> io::Result<Self> {
        let (read, write) = pipe::pipe_with(PipeFlags::NONBLOCK | PipeFlags::CLOEXEC)?;
        // A failure (for example the per-user pipe limit) keeps the default size.
        let _ = pipe::fcntl_setpipe_size(&write, PIPE_SIZE);
        Ok(Self { read, write })
    }
}
