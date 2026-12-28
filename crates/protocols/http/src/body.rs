//! HTTP/1.1 message body framing (RFC 9112 sections 6 and 7).
//!
//! Bodies are passed through unchanged; framing only tracks where a message
//! ends so the next message on the connection can be found.

/// Longest chunk-size line (size plus extensions) accepted.
const MAX_CHUNK_LINE: usize = 4096;
/// Most trailer bytes accepted after the last chunk.
const MAX_TRAILERS: usize = 64 * 1024;

/// The body of one message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Framing {
    /// Exactly this many bytes remain; 0 means the body is complete.
    Length(u64),
    /// Chunked transfer coding.
    Chunked(Chunked),
}

/// The body violates its framing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FramingError;

impl Framing {
    /// A body that is already complete.
    pub(crate) const EMPTY: Self = Self::Length(0);

    pub(crate) fn chunked() -> Self {
        Self::Chunked(Chunked {
            state: State::Size,
            size: 0,
            digits: 0,
            line: 0,
        })
    }

    /// Whether the body is complete.
    pub(crate) fn is_done(&self) -> bool {
        match self {
            Self::Length(n) => *n == 0,
            Self::Chunked(c) => c.state == State::Done,
        }
    }

    /// Consumes body bytes from the front of `data`, returning how many belong
    /// to this body. Bytes past the returned count start the next message.
    pub(crate) fn advance(&mut self, data: &[u8]) -> Result<usize, FramingError> {
        match self {
            Self::Length(remaining) => {
                let n = usize::try_from(*remaining).map_or(data.len(), |r| r.min(data.len()));
                *remaining -= n as u64;
                Ok(n)
            }
            Self::Chunked(chunked) => chunked.advance(data),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// Hex digits of the chunk size.
    Size,
    /// Whitespace or extensions after the size, up to CR.
    Extension,
    /// LF ending the size line.
    SizeLf,
    /// Chunk data; `size` bytes remain.
    Data,
    /// CR after chunk data.
    DataCr,
    /// LF after chunk data.
    DataLf,
    /// Start of a trailer line, or the final CRLF.
    TrailerStart,
    /// Inside a trailer line.
    Trailer,
    /// LF ending a trailer line.
    TrailerLf,
    /// LF ending the message.
    FinalLf,
    /// The message is complete.
    Done,
}

/// Progress through a chunked body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Chunked {
    state: State,
    size: u64,
    digits: u8,
    /// Bytes seen in the current size line, or in all trailers.
    line: usize,
}

impl Chunked {
    fn advance(&mut self, data: &[u8]) -> Result<usize, FramingError> {
        let mut i = 0;
        while i < data.len() && self.state != State::Done {
            if self.state == State::Data {
                let n =
                    usize::try_from(self.size).map_or(data.len() - i, |s| s.min(data.len() - i));
                self.size -= n as u64;
                i += n;
                if self.size == 0 {
                    self.state = State::DataCr;
                }
                continue;
            }
            let b = data[i];
            i += 1;
            self.state = match self.state {
                State::Size => {
                    self.line += 1;
                    match (b as char).to_digit(16) {
                        Some(d) => {
                            self.digits += 1;
                            if self.digits > 16 {
                                return Err(FramingError);
                            }
                            self.size = self.size << 4 | u64::from(d);
                            State::Size
                        }
                        None if self.digits == 0 => return Err(FramingError),
                        None if b == b'\r' => State::SizeLf,
                        None if matches!(b, b';' | b' ' | b'\t') => State::Extension,
                        None => return Err(FramingError),
                    }
                }
                State::Extension => {
                    self.line += 1;
                    if self.line > MAX_CHUNK_LINE {
                        return Err(FramingError);
                    }
                    match b {
                        b'\r' => State::SizeLf,
                        b'\n' => return Err(FramingError),
                        _ => State::Extension,
                    }
                }
                State::SizeLf => {
                    if b != b'\n' {
                        return Err(FramingError);
                    }
                    self.line = 0;
                    self.digits = 0;
                    if self.size == 0 {
                        State::TrailerStart
                    } else {
                        State::Data
                    }
                }
                State::DataCr if b == b'\r' => State::DataLf,
                State::DataLf if b == b'\n' => State::Size,
                State::DataCr | State::DataLf => return Err(FramingError),
                State::TrailerStart if b == b'\r' => State::FinalLf,
                State::TrailerStart | State::Trailer => {
                    self.line += 1;
                    if self.line > MAX_TRAILERS {
                        return Err(FramingError);
                    }
                    match b {
                        b'\r' => State::TrailerLf,
                        b'\n' => return Err(FramingError),
                        _ => State::Trailer,
                    }
                }
                State::TrailerLf if b == b'\n' => State::TrailerStart,
                State::FinalLf if b == b'\n' => State::Done,
                State::TrailerLf | State::FinalLf => return Err(FramingError),
                State::Data | State::Done => unreachable!("handled above"),
            };
        }
        Ok(i)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feeds `input` in pieces of `step` bytes, returning the body length.
    fn feed(input: &[u8], step: usize) -> Result<Option<usize>, FramingError> {
        let mut framing = Framing::chunked();
        let mut total = 0;
        for piece in input.chunks(step) {
            let n = framing.advance(piece)?;
            total += n;
            if framing.is_done() {
                return Ok(Some(total));
            }
            assert_eq!(n, piece.len());
        }
        Ok(None)
    }

    #[test]
    fn chunked_finds_the_end_at_any_split() {
        let body =
            b"4\r\nWiki\r\n5;ext=1\r\npedia\r\nE\r\n in\r\n\r\nchunks.\r\n0\r\nExpires: x\r\n\r\n";
        let mut input = body.to_vec();
        input.extend_from_slice(b"GET / HTTP/1.1\r\n");
        for step in 1..input.len() {
            assert_eq!(feed(&input, step), Ok(Some(body.len())), "step {step}");
        }
    }

    #[test]
    fn chunked_rejects_malformed() {
        for bad in [
            &b"\r\n"[..],
            b"g\r\n",
            b"4\nWiki",
            b"4\r\nWikiX",
            b"11111111111111111\r\n",
            b"0\r\n\n",
        ] {
            assert_eq!(feed(bad, bad.len()), Err(FramingError), "{bad:?}");
        }
        assert_eq!(feed(b"4\r\nWi", 2), Ok(None));
    }

    #[test]
    fn length_stops_at_the_boundary() {
        let mut framing = Framing::Length(5);
        assert_eq!(framing.advance(b"abc"), Ok(3));
        assert_eq!(framing.advance(b"defgh"), Ok(2));
        assert!(framing.is_done());
        assert_eq!(framing.advance(b"x"), Ok(0));
    }
}
