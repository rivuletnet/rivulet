//! What the two sides say: JSON messages behind their length, and the
//! configuration as bytes behind its own.
use super::Platform;
use base64ct::{Base64UrlUnpadded, Encoding};
use rivulet_tls::{crypto, device::DeviceId};
use serde::{Deserialize, Serialize};
use std::{io, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    time::timeout,
};

/// The longest message.
const LONGEST: usize = 8 << 10;
type Nonce = [u8; 16];

#[derive(Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub(super) enum Message {
    /// The sender's first.
    Offer {
        #[serde(default = "rivulet_config::structure::initial_format")]
        config_format: u8,
        device: String,
        platform: Platform,
        name: String,
        /// To the number the sender tells later.
        commitment: String,
    },
    /// The receiver's number, and then the sender's.
    Number {
        #[serde(default = "rivulet_config::structure::initial_format")]
        config_format: u8,
        number: String,
    },
    /// The receiver has another offer on its screen.
    Busy {},
    /// What the receiver's user decided.
    Answer { accept: bool },
    /// The receiver has everything.
    Received {},
    /// Of a newer version.
    #[serde(other)]
    Unknown,
}

pub(super) fn text(bytes: &[u8]) -> String {
    Base64UrlUnpadded::encode_string(bytes)
}

pub(super) fn bytes<const N: usize>(text: &str) -> Option<[u8; N]> {
    Base64UrlUnpadded::decode_vec(text).ok()?.try_into().ok()
}

pub(super) fn nonce() -> Nonce {
    let mut nonce = [0; 16];
    crypto::random(&mut nonce);
    nonce
}

pub(super) fn commitment(sender: DeviceId, number: &Nonce) -> String {
    text(&crypto::sha256(&[
        b"rivulet-share commitment",
        &sender.0,
        number,
    ]))
}

/// The digits both sides show.
pub(super) fn digits(sender: DeviceId, receiver: DeviceId, a: &Nonce, b: &Nonce) -> String {
    let hash = crypto::sha256(&[b"rivulet-share digits", &sender.0, &receiver.0, a, b]);
    let number = u64::from_be_bytes(*hash.first_chunk().expect("32 bytes"));
    format!("{:04}", number % 10_000)
}

pub(super) async fn write_bytes(
    stream: &mut (impl AsyncWrite + Unpin),
    bytes: &[u8],
) -> io::Result<()> {
    let len = u32::try_from(bytes.len()).map_err(io::Error::other)?;
    stream.write_all(&len.to_be_bytes()).await?;
    stream.write_all(bytes).await?;
    stream.flush().await
}

pub(super) async fn read_bytes(
    stream: &mut (impl AsyncRead + Unpin),
    longest: usize,
) -> io::Result<Vec<u8>> {
    let len = stream.read_u32().await? as usize;
    if len > longest {
        return Err(io::ErrorKind::InvalidData.into());
    }
    // Not all at once: a length alone takes no memory.
    let mut bytes = Vec::new();
    stream.take(len as u64).read_to_end(&mut bytes).await?;
    if bytes.len() < len {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(bytes)
}

pub(super) async fn write(
    stream: &mut (impl AsyncWrite + Unpin),
    message: &Message,
) -> io::Result<()> {
    write_bytes(stream, &serde_json::to_vec(message)?).await
}

pub(super) async fn read(stream: &mut (impl AsyncRead + Unpin)) -> io::Result<Message> {
    Ok(serde_json::from_slice(&read_bytes(stream, LONGEST).await?)?)
}

/// Closes a connection so that what was said last arrives.
pub(super) async fn let_go(mut stream: impl AsyncRead + AsyncWrite + Unpin) {
    let _ = timeout(Duration::from_secs(1), async {
        stream.shutdown().await?;
        let mut unread = [0; 1024];
        while stream.read(&mut unread).await? > 0 {}
        io::Result::Ok(())
    })
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unversioned_nearby_peers_only_know_the_original_format() {
        let offer: Message = serde_json::from_str(
            r#"{"t":"offer","platform":"ios","name":"a","device":"b","commitment":"c"}"#,
        )
        .unwrap();
        let reply: Message = serde_json::from_str(r#"{"t":"number","number":"abcd"}"#).unwrap();
        assert!(matches!(
            offer,
            Message::Offer {
                config_format: 1,
                ..
            }
        ));
        assert!(matches!(
            reply,
            Message::Number {
                config_format: 1,
                ..
            }
        ));
    }

    #[test]
    fn someone_between_the_two_makes_the_digits_differ() {
        let [a, b, between] = [1, 2, 3].map(|n| DeviceId([n; 32]));
        let (mine, theirs) = ([1; 16], [2; 16]);
        assert_eq!(digits(a, b, &mine, &theirs).len(), 4);
        assert_ne!(
            digits(a, between, &mine, &theirs),
            digits(between, b, &mine, &theirs)
        );
        assert_ne!(commitment(a, &mine), commitment(between, &mine));
    }

    #[tokio::test]
    async fn a_length_too_long_or_cut_off_is_refused() {
        let error = |bytes: &'static [u8]| async move {
            let mut from = bytes;
            read_bytes(&mut from, 4).await.unwrap_err().kind()
        };
        assert_eq!(error(&[0, 0, 0, 5, 1]).await, io::ErrorKind::InvalidData);
        assert_eq!(error(&[0, 0, 0, 4, 1]).await, io::ErrorKind::UnexpectedEof);
    }
}
