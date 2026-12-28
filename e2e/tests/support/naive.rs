//! A local stand-in for a Naive server: a temporary CA with a leaf for
//! 127.0.0.1, and an HTTP/2 CONNECT proxy over TLS.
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
use bytes::Bytes;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub fn key() -> PKey<Private> {
    let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).unwrap();
    PKey::from_ec_key(EcKey::generate(&group).unwrap()).unwrap()
}

/// A self-signed CA, or a leaf for 127.0.0.1 signed by `issuer`.
pub fn cert(key: &PKey<Private>, issuer: Option<(&X509, &PKey<Private>)>) -> X509 {
    let mut name = X509Name::builder().unwrap();
    name.append_entry_by_text(
        "CN",
        if issuer.is_none() {
            "Test CA"
        } else {
            "127.0.0.1"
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
    x.set_issuer_name(issuer.map_or(&name, |(ca, _)| ca.subject_name()))
        .unwrap();
    x.set_pubkey(key).unwrap();
    x.set_not_before(&Asn1Time::days_from_now(0).unwrap())
        .unwrap();
    x.set_not_after(&Asn1Time::days_from_now(2).unwrap())
        .unwrap();
    if issuer.is_none() {
        x.append_extension(&BasicConstraints::new().critical().ca().build().unwrap())
            .unwrap();
        x.append_extension(&KeyUsage::new().key_cert_sign().build().unwrap())
            .unwrap();
    } else {
        let san = SubjectAlternativeName::new()
            .ip("127.0.0.1")
            .build(&x.x509v3_context(issuer.map(|(ca, _)| &**ca), None))
            .unwrap();
        x.append_extension(&san).unwrap();
    }
    x.sign(issuer.map_or(key, |(_, k)| k), MessageDigest::sha256())
        .unwrap();
    x.build()
}

/// The CA's PEM, and the leaf's certificate and key PEM.
pub fn pki() -> (String, Vec<u8>, Vec<u8>) {
    let ca_key = key();
    let ca = cert(&ca_key, None);
    let leaf_key = key();
    let leaf = cert(&leaf_key, Some((&ca, &ca_key)));
    (
        String::from_utf8(ca.to_pem().unwrap()).unwrap(),
        leaf.to_pem().unwrap(),
        leaf_key.private_key_to_pem_pkcs8().unwrap(),
    )
}

/// An HTTP/2 CONNECT proxy, as Naive servers are, recording the
/// authorities it opened tunnels to.
pub async fn serve_proxy(
    listener: tokio::net::TcpListener,
    server: Arc<rivulet_tls::ServerConfig>,
    seen: Arc<Mutex<Vec<String>>>,
) {
    serve_cuttable_proxy(listener, server, seen, Arc::new(tokio::sync::Notify::new())).await;
}

/// [`serve_proxy`] that drops every connection, and with it every session
/// and its tunnels, each time `cut` is notified (`notify_waiters`), as a
/// node or a middlebox cutting the session does.
pub async fn serve_cuttable_proxy(
    listener: tokio::net::TcpListener,
    server: Arc<rivulet_tls::ServerConfig>,
    seen: Arc<Mutex<Vec<String>>>,
    cut: Arc<tokio::sync::Notify>,
) {
    loop {
        let Ok((tcp, _)) = listener.accept().await else {
            return;
        };
        let (server, seen, cut) = (server.clone(), seen.clone(), cut.clone());
        tokio::spawn(async move {
            let cut = cut.notified();
            let serve = async move {
                let Ok(tls) = server.accept(tcp).await else {
                    return;
                };
                let Ok(mut conn) = h2::server::handshake(tls).await else {
                    return;
                };
                let mut tunnels = tokio::task::JoinSet::new();
                while let Some(Ok((request, respond))) = conn.accept().await {
                    tunnels.spawn(tunnel(request, respond, seen.clone()));
                }
            };
            tokio::select! {
                () = cut => {}
                () = serve => {}
            }
        });
    }
}

pub async fn tunnel(
    request: http::Request<h2::RecvStream>,
    mut respond: h2::server::SendResponse<Bytes>,
    seen: Arc<Mutex<Vec<String>>>,
) {
    let status = |code: u16| http::Response::builder().status(code).body(()).unwrap();
    let Some(authority) = request.uri().authority().map(|a| a.to_string()) else {
        let _ = respond.send_response(status(400), true);
        return;
    };
    let Ok(target) = tokio::net::TcpStream::connect(&authority).await else {
        let _ = respond.send_response(status(502), true);
        return;
    };
    seen.lock().unwrap().push(authority);
    let Ok(mut send) = respond.send_response(status(200), false) else {
        return;
    };
    let mut body = request.into_body();
    let (mut read, mut write) = target.into_split();
    let up = async move {
        while let Some(Ok(data)) = body.data().await {
            let _ = body.flow_control().release_capacity(data.len());
            if write.write_all(&data).await.is_err() {
                break;
            }
        }
        let _ = write.shutdown().await;
    };
    let down = async move {
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            let n = match read.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            send.reserve_capacity(n);
            let mut sent = 0;
            while sent < n {
                let Some(Ok(cap)) = std::future::poll_fn(|cx| send.poll_capacity(cx)).await else {
                    return;
                };
                let take = cap.min(n - sent);
                if send
                    .send_data(Bytes::copy_from_slice(&buf[sent..sent + take]), false)
                    .is_err()
                {
                    return;
                }
                sent += take;
            }
        }
        let _ = send.send_data(Bytes::new(), true);
    };
    tokio::join!(up, down);
}

/// Starts [`serve_proxy`] on a loopback port of `runtime`: the port, the CA
/// PEM the Naive outbound must trust, and the authorities tunneled to.
pub fn start_proxy(runtime: &tokio::runtime::Runtime) -> (u16, String, Arc<Mutex<Vec<String>>>) {
    let (port, ca, seen, _) = start_cuttable_proxy(runtime);
    (port, ca, seen)
}

/// [`start_proxy`], with the notifier that cuts every connection
/// ([`serve_cuttable_proxy`]).
pub fn start_cuttable_proxy(
    runtime: &tokio::runtime::Runtime,
) -> (
    u16,
    String,
    Arc<Mutex<Vec<String>>>,
    Arc<tokio::sync::Notify>,
) {
    let (ca, leaf, leaf_key) = pki();
    let listener = runtime
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = rivulet_tls::ServerConfig::builder(&leaf, &leaf_key)
        .alpn(&[b"h2"])
        .build()
        .unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let cut = Arc::new(tokio::sync::Notify::new());
    runtime.spawn(serve_cuttable_proxy(
        listener,
        Arc::new(server),
        seen.clone(),
        cut.clone(),
    ));
    (port, ca, seen, cut)
}
