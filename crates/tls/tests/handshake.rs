use boring::{
    asn1::Asn1Time,
    bn::BigNum,
    ec::{EcGroup, EcKey},
    hash::MessageDigest,
    nid::Nid,
    pkey::{PKey, Private},
    x509::{
        X509, X509Name,
        extension::{BasicConstraints, KeyUsage, SubjectAlternativeName},
    },
};
use rivulet_tls::{ChromeProfile, ClientConfig, Error, RootStore, ServerConfig, ServerName};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

fn key() -> PKey<Private> {
    let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).unwrap();
    PKey::from_ec_key(EcKey::generate(&group).unwrap()).unwrap()
}

fn cert(key: &PKey<Private>, issuer: Option<(&X509, &PKey<Private>)>, expired: bool) -> X509 {
    let mut name = X509Name::builder().unwrap();
    name.append_entry_by_text(
        "CN",
        if issuer.is_none() {
            "Loopback CA"
        } else {
            "naive.test"
        },
    )
    .unwrap();
    let name = name.build();
    let mut x = X509::builder().unwrap();
    x.set_version(2).unwrap();
    let serial = BigNum::from_u32(if issuer.is_some() { 2 } else { 1 })
        .unwrap()
        .to_asn1_integer()
        .unwrap();
    x.set_serial_number(&serial).unwrap();
    x.set_subject_name(&name).unwrap();
    x.set_issuer_name(issuer.map_or(&*name, |(ca, _)| ca.subject_name()))
        .unwrap();
    x.set_pubkey(key).unwrap();
    x.set_not_before(&Asn1Time::from_unix(1).unwrap()).unwrap();
    let expiry = if expired {
        Asn1Time::from_unix(2)
    } else {
        Asn1Time::days_from_now(1)
    }
    .unwrap();
    x.set_not_after(&expiry).unwrap();
    if let Some((ca, _)) = issuer {
        let san = SubjectAlternativeName::new()
            .dns("naive.test")
            .ip("127.0.0.1")
            .build(&x.x509v3_context(Some(ca), None))
            .unwrap();
        x.append_extension(&san).unwrap();
    } else {
        x.append_extension(&BasicConstraints::new().critical().ca().build().unwrap())
            .unwrap();
        x.append_extension(&KeyUsage::new().critical().key_cert_sign().build().unwrap())
            .unwrap();
    }
    x.sign(issuer.map_or(key, |(_, k)| k), MessageDigest::sha256())
        .unwrap();
    x.build()
}

fn server_with_ca(expired: bool) -> (ServerConfig, Vec<u8>) {
    let ca_key = key();
    let ca = cert(&ca_key, None, false);
    let leaf_key = key();
    let leaf = cert(&leaf_key, Some((&ca, &ca_key)), expired);
    let server = ServerConfig::builder(
        &leaf.to_pem().unwrap(),
        &leaf_key.private_key_to_pem_pkcs8().unwrap(),
    )
    .alpn(&[b"http/1.1", b"h2"])
    .build()
    .unwrap();
    (server, ca.to_pem().unwrap())
}

fn configs(expired: bool, trust_ca: bool) -> (ClientConfig, ServerConfig) {
    let (server, ca) = server_with_ca(expired);
    let mut client = ClientConfig::builder(ChromeProfile::v154());
    if trust_ca {
        client = client.root_store(RootStore::from_pem(&ca).unwrap());
    }
    (client.build().unwrap(), server)
}

async fn pair() -> (TcpStream, TcpStream) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (a, b) = tokio::join!(
        TcpStream::connect(listener.local_addr().unwrap()),
        listener.accept()
    );
    (a.unwrap(), b.unwrap().0)
}

#[tokio::test]
async fn verified_tls_streams() {
    let (client, server) = configs(false, true);
    for name in [
        ServerName::Dns("naive.test".into()),
        ServerName::Ip("127.0.0.1".parse().unwrap()),
    ] {
        let (a, b) = pair().await;
        let (client, server) = tokio::join!(client.connect(&name, a), server.accept(b));
        let (mut client, mut server) = (client.unwrap(), server.unwrap());
        assert_eq!(client.alpn(), Some(b"http/1.1".as_slice()));
        assert_eq!(client.alpn(), server.alpn());
        assert_eq!(client.protocol_version(), "TLSv1.3");
        assert!(client.cipher().is_some());
        let payload: Vec<u8> = (0..65536).map(|i| (i % 251) as u8).collect();
        let mut received = vec![0; payload.len()];
        let (write, read) =
            tokio::join!(client.write_all(&payload), server.read_exact(&mut received));
        write.unwrap();
        read.unwrap();
        assert_eq!(received, payload);
        received.fill(0);
        let (write, read) =
            tokio::join!(server.write_all(&payload), client.read_exact(&mut received));
        write.unwrap();
        read.unwrap();
        assert_eq!(received, payload);
    }
}

#[tokio::test]
async fn additional_authorities_are_local_to_one_client() {
    let (server, ca) = server_with_ca(false);
    let builder = || ClientConfig::builder(ChromeProfile::v154());
    let trusted = builder().add_ca_pem(&ca).unwrap().build().unwrap();
    let ordinary = builder().build().unwrap();
    let name = ServerName::Dns("naive.test".into());
    let (a, b) = pair().await;
    let (ok, _) = tokio::join!(trusted.connect(&name, a), server.accept(b));
    ok.unwrap();
    let (a, b) = pair().await;
    let (err, _) = tokio::join!(ordinary.connect(&name, a), server.accept(b));
    assert!(matches!(err, Err(Error::InvalidCertificate(_))), "{err:?}");
}

#[tokio::test]
async fn rejects_invalid_certificates() {
    for (domain, expired, trusted) in [
        ("wrong.test", false, true),
        ("naive.test", true, true),
        ("naive.test", false, false),
    ] {
        let (client, server) = configs(expired, trusted);
        let (a, b) = pair().await;
        let name = ServerName::Dns(domain.into());
        let (result, _) = tokio::join!(client.connect(&name, a), server.accept(b));
        assert!(
            matches!(result, Err(Error::InvalidCertificate(_))),
            "{result:?}"
        );
    }
}

#[tokio::test]
async fn takes_any_certificate_when_told_to() {
    let (server, _) = server_with_ca(true);
    let client = ClientConfig::builder(ChromeProfile::v154())
        .danger_accept_invalid_certs()
        .build()
        .unwrap();
    let (a, b) = pair().await;
    let name = ServerName::Dns("wrong.test".into());
    let (client, server) = tokio::join!(client.connect(&name, a), server.accept(b));
    let (mut client, mut server) = (client.unwrap(), server.unwrap());
    client.write_all(b"ping").await.unwrap();
    let mut received = [0; 4];
    server.read_exact(&mut received).await.unwrap();
    assert_eq!(&received, b"ping");
}

#[tokio::test]
async fn reports_protocol_error_before_certificate_verification() {
    let client = ClientConfig::builder(ChromeProfile::v154())
        .build()
        .unwrap();
    let (a, mut b) = pair().await;
    b.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n")
        .await
        .unwrap();
    let result = client
        .connect(&ServerName::Dns("naive.test".into()), a)
        .await;
    assert!(matches!(result, Err(Error::Handshake(_))), "{result:?}");
}

/// Shutting down one side (close_notify, then the TCP write side) ends
/// only that direction: the other side still answers afterwards.
#[tokio::test]
async fn shutdown_is_a_half_close() {
    let (client, server) = configs(false, true);
    let (a, b) = pair().await;
    let name = ServerName::Dns("naive.test".into());
    let (client, server) = tokio::join!(client.connect(&name, a), server.accept(b));
    let (mut client, mut server) = (client.unwrap(), server.unwrap());
    client.write_all(b"request").await.unwrap();
    client.shutdown().await.unwrap();
    let mut got = Vec::new();
    server.read_to_end(&mut got).await.unwrap();
    assert_eq!(got, b"request");
    server.write_all(b"response").await.unwrap();
    server.shutdown().await.unwrap();
    let mut back = Vec::new();
    client.read_to_end(&mut back).await.unwrap();
    assert_eq!(back, b"response");
}
