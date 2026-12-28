//! Mutual authentication by key fingerprint between paired devices.
use rivulet_tls::device::{Admit, DeviceAcceptor, DeviceError, DeviceId, DeviceKey, refused};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const LINK: &[u8] = b"rivulet-link/1";
const PAIR: &[u8] = b"rivulet-pair/1";

fn acceptor(key: &DeviceKey, admit: Arc<Admit>) -> DeviceAcceptor {
    DeviceAcceptor::new(key, &[LINK, PAIR], admit).unwrap()
}

fn only(id: DeviceId) -> Arc<Admit> {
    Arc::new(move |protocol, device| Some(protocol == LINK && device.is_none_or(|d| d == id)))
}

#[tokio::test]
async fn both_sides_know_each_other_by_key() {
    let (host, guest) = (
        DeviceKey::generate().unwrap(),
        DeviceKey::generate().unwrap(),
    );
    // The saved key is the same device.
    let host = DeviceKey::from_pem(&host.to_pem().unwrap()).unwrap();
    let (a, b) = tokio::io::duplex(1 << 16);
    let server = acceptor(&host, only(guest.id()));
    let (client, accepted) = tokio::join!(guest.connect(a, host.id(), LINK), server.accept(b));
    let (mut client, (mut accepted, id)) = (client.unwrap(), accepted.unwrap());
    assert_eq!(id, guest.id());
    assert_eq!(client.protocol_version(), "TLSv1.3");
    client.write_all(b"hello").await.unwrap();
    client.flush().await.unwrap();
    let mut read = [0; 5];
    accepted.read_exact(&mut read).await.unwrap();
    assert_eq!(&read, b"hello");
}

#[tokio::test]
async fn an_unknown_device_is_refused_in_the_handshake() {
    let (host, guest) = (
        DeviceKey::generate().unwrap(),
        DeviceKey::generate().unwrap(),
    );
    let stranger = DeviceKey::generate().unwrap();
    let (a, b) = tokio::io::duplex(1 << 16);
    let server = acceptor(&host, only(guest.id()));
    let (client, accepted) = tokio::join!(stranger.connect(a, host.id(), LINK), async {
        // The stream goes with the failed handshake, as in the kernel.
        server.accept(b).await.map(|_| ())
    });
    assert!(accepted.is_err());
    // The client learns it with the first read.
    let mut client = client.unwrap();
    let error = client.read_u8().await.unwrap_err();
    assert!(refused(&error), "{error}");
}

/// Such as while it stops: being refused ends a pairing.
#[tokio::test]
async fn who_cannot_tell_does_not_refuse() {
    let (host, guest) = (
        DeviceKey::generate().unwrap(),
        DeviceKey::generate().unwrap(),
    );
    let (a, b) = tokio::io::duplex(1 << 16);
    let server = acceptor(&host, Arc::new(|_, _| None));
    let (client, accepted) = tokio::join!(guest.connect(a, host.id(), LINK), async {
        server.accept(b).await.map(|_| ())
    });
    assert!(accepted.is_err());
    let error = client.unwrap().read_u8().await.unwrap_err();
    assert!(!refused(&error), "{error}");
}

/// Also when it went on talking before it noticed.
#[tokio::test]
async fn a_refusal_arrives_whatever_was_said_meanwhile() {
    let (host, stranger) = (
        DeviceKey::generate().unwrap(),
        DeviceKey::generate().unwrap(),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let to = listener.local_addr().unwrap();
    let server = acceptor(&host, only(host.id()));
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let _ = server.accept(stream).await;
    });
    let stream = tokio::net::TcpStream::connect(to).await.unwrap();
    let mut client = stranger.connect(stream, host.id(), LINK).await.unwrap();
    for _ in 0..3 {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        client.write_all(b"hello").await.unwrap();
    }
    let error = client.read_u8().await.unwrap_err();
    assert!(refused(&error), "{error}");
}

#[tokio::test]
async fn a_device_with_another_key_is_not_talked_to() {
    let (impostor, guest) = (
        DeviceKey::generate().unwrap(),
        DeviceKey::generate().unwrap(),
    );
    let expected = DeviceKey::generate().unwrap().id();
    let (a, b) = tokio::io::duplex(1 << 16);
    let server = acceptor(&impostor, Arc::new(|_, _| Some(true)));
    let (client, accepted) = tokio::join!(guest.connect(a, expected, LINK), async {
        server.accept(b).await.map(|_| ())
    });
    assert!(matches!(client, Err(DeviceError::Identity)), "{client:?}");
    assert!(accepted.is_err());
}

#[tokio::test]
async fn a_protocol_not_spoken_now_is_named_as_such() {
    let (host, guest) = (
        DeviceKey::generate().unwrap(),
        DeviceKey::generate().unwrap(),
    );
    let (a, b) = tokio::io::duplex(1 << 16);
    let server = acceptor(&host, only(guest.id()));
    let (client, accepted) = tokio::join!(guest.connect(a, host.id(), PAIR), async {
        server.accept(b).await.map(|_| ())
    });
    assert!(matches!(client, Err(DeviceError::Protocol)), "{client:?}");
    assert!(accepted.is_err());
}

#[tokio::test]
async fn a_client_without_a_certificate_learns_nothing_past_the_handshake() {
    let host = DeviceKey::generate().unwrap();
    let (a, b) = tokio::io::duplex(1 << 16);
    let server = acceptor(&host, Arc::new(|_, _| Some(true)));
    let client = rivulet_tls::ClientConfig::builder(rivulet_tls::ChromeProfile::v154())
        .alpn(&[LINK])
        .build()
        .unwrap();
    let name = rivulet_tls::ServerName::Dns("rivulet".into());
    let (client, accepted) = tokio::join!(client.connect(&name, a), async {
        server.accept(b).await.map(|_| ())
    });
    assert!(client.is_err());
    assert!(accepted.is_err());
}
