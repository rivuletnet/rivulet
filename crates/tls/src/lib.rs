//! TLS streams, a versioned Chrome ClientHello profile and the
//! [`crypto`] primitives that every other protocol uses.
#![allow(unsafe_code)]

mod blocklist;
pub mod crypto;
pub mod device;
mod handoff;
mod profile;
pub mod quic;
mod reality;
mod stream;
pub use handoff::HandoffStream;
pub use profile::ChromeProfile;
pub use reality::RealityConfig;
pub use stream::TlsStream;

use boring::{
    error::ErrorStack,
    ex_data::Index,
    pkey::PKey,
    ssl::{
        AlpnError, Ssl, SslContext, SslContextBuilder, SslMethod, SslRef, SslSessionCacheMode,
        SslVerifyMode, SslVersion,
    },
    x509::{X509, X509StoreContext, X509StoreContextRef, X509VerifyError, verify::X509CheckFlags},
};
use std::{
    borrow::Cow,
    fmt, io,
    net::IpAddr,
    sync::{Arc, LazyLock, Mutex, OnceLock},
};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_boring::{HandshakeError, SslStreamBuilder};

/// Why building a configuration or completing a handshake failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Invalid input to a builder, such as bad PEM or an ALPN name of the wrong length.
    #[error("TLS configuration: {0}")]
    Configuration(String),
    /// The peer presented a certificate that failed chain, validity or name checks.
    #[error("certificate verification: {0}")]
    InvalidCertificate(String),
    /// A valid target-site certificate arrived instead of REALITY authentication.
    #[error(
        "REALITY authentication failed: received the genuine target-site certificate; check public_key, short_id, server_name and the clock"
    )]
    RealityAuthentication,
    /// The handshake failed for a protocol reason other than certificate verification.
    #[error("TLS handshake: {0}")]
    Handshake(String),
    /// The underlying stream failed.
    #[error(transparent)]
    Io(#[from] io::Error),
}

impl From<ErrorStack> for Error {
    fn from(error: ErrorStack) -> Self {
        Self::Configuration(error.to_string())
    }
}

/// Where the certificate check records which certificate was blocked.
fn blocked_index() -> Index<Ssl, Mutex<Option<String>>> {
    static INDEX: OnceLock<Index<Ssl, Mutex<Option<String>>>> = OnceLock::new();
    *INDEX.get_or_init(|| Ssl::new_ex_index().expect("BoringSSL ex_data index"))
}

fn blocked_certificate(ssl: &SslRef) -> Option<String> {
    ssl.ex_data(blocked_index())?.lock().ok()?.clone()
}

/// BoringSSL's chain, validity and name checks, then Chromium's public key
/// blocklist over every certificate of the verified chain.
fn verify_chain(store: &mut X509StoreContextRef, blocked: &[[u8; 32]]) -> bool {
    if !store.verify_cert().unwrap_or(false) {
        return false;
    }
    let Some(reason) = store
        .chain()
        .and_then(|chain| blocklist::find(chain, blocked))
    else {
        return true;
    };
    if let Some(slot) = X509StoreContext::ssl_idx()
        .ok()
        .and_then(|index| store.ex_data(index))
        .and_then(|ssl| ssl.ex_data(blocked_index()))
        && let Ok(mut slot) = slot.lock()
    {
        *slot = Some(reason);
    }
    store.set_error(Err(X509VerifyError::CERT_REVOKED));
    false
}

/// Takes any certificate. The verdict is written down too, or a handshake
/// that fails later would be blamed on the certificate.
fn accept_any(store: &mut X509StoreContextRef) -> bool {
    store.set_error(Ok(()));
    true
}

fn handshake_error<S>(error: HandshakeError<S>) -> Error {
    if let Some(io) = error.as_io_error() {
        return Error::Io(io::Error::new(io.kind(), io.to_string()));
    }
    if let Some(reason) = error.ssl().and_then(blocked_certificate) {
        return Error::InvalidCertificate(reason);
    }
    // Before a session exists BoringSSL returns INVALID_CALL from SSL_get_verify_result.
    if let Some(Err(reason)) = error.ssl().map(|ssl| ssl.verify_result())
        && reason != X509VerifyError::INVALID_CALL
        && error
            .ssl()
            .is_some_and(|ssl| ssl.peer_certificate().is_some())
    {
        return Error::InvalidCertificate(reason.to_string());
    }
    Error::Handshake(error.to_string())
}

/// The identity a client expects from the server.
#[derive(Debug, Clone)]
pub enum ServerName {
    /// An ASCII DNS name (IDNs must already be punycode). Sent as SNI and checked against the certificate.
    Dns(String),
    /// An IP address. Like Chrome, no SNI is sent; the certificate must carry a matching IP SAN.
    Ip(IpAddr),
}

fn configure_peer_name(ssl: &mut Ssl, server: &ServerName) -> Result<(), Error> {
    match server {
        ServerName::Ip(ip) => ssl.verify_param_mut().set_ip(*ip)?,
        ServerName::Dns(host) => {
            // TLS SNI uses the ASCII name without the final DNS root label.
            let host = host.strip_suffix('.').unwrap_or(host);
            if host.is_empty()
                || host.len() > 253
                || host.parse::<IpAddr>().is_ok()
                || !host.split('.').all(|label| {
                    !label.is_empty()
                        && label.len() <= 63
                        && !label.starts_with('-')
                        && !label.ends_with('-')
                        && label
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                })
            {
                return Err(Error::Configuration(
                    "invalid DNS server name (expected ASCII DNS labels)".into(),
                ));
            }
            ssl.set_hostname(host)?;
            ssl.verify_param_mut()
                .set_hostflags(X509CheckFlags::NO_PARTIAL_WILDCARDS);
            ssl.verify_param_mut().set_host(host)?;
        }
    }
    Ok(())
}

/// The tagged Chrome TLS CA collection or a caller-provided replacement.
/// Certificate paths are verified by BoringSSL. Chromium-specific CT and
/// per-anchor browser policies require a separate verifier.
#[derive(Debug)]
pub struct RootStore(RootSource);

type BundledRoots = LazyLock<Result<Vec<X509>, String>>;

#[derive(Debug)]
enum RootSource {
    Chrome(&'static BundledRoots),
    Custom(Vec<X509>),
}

fn certificates(pem: &[u8]) -> Result<Vec<X509>, Error> {
    let certs = X509::stack_from_pem(pem)?;
    if certs.is_empty() {
        return Err(Error::Configuration("empty certificate collection".into()));
    }
    Ok(certs)
}

impl RootStore {
    /// The Chrome Root Store TLS anchors generated for the profile's upstream tag.
    pub fn chrome(profile: &ChromeProfile) -> Self {
        Self(RootSource::Chrome(profile.roots))
    }
    /// Replaces the Chrome anchors with the given PEM certificates, for example a test CA.
    pub fn from_pem(pem: &[u8]) -> Result<Self, Error> {
        Ok(Self(RootSource::Custom(certificates(pem)?)))
    }

    fn anchors(self) -> Result<Cow<'static, [X509]>, Error> {
        match self.0 {
            RootSource::Chrome(roots) => roots
                .as_ref()
                .map(|certs| Cow::Borrowed(certs.as_slice()))
                .map_err(|e| Error::Configuration(e.clone())),
            RootSource::Custom(roots) => Ok(Cow::Owned(roots)),
        }
    }
}

type ContextResult = Result<SslContext, ErrorStack>;
type ContextInit = Box<dyn FnOnce() -> ContextResult + Send + Sync>;

/// Allocate a private context at the first handshake. Only clones of this
/// configuration share it, including when several connections race to start.
#[derive(Clone, Debug)]
struct ClientContext(Arc<LazyLock<ContextResult, ContextInit>>);

impl ClientContext {
    fn new(
        trust: Option<(RootStore, Vec<X509>)>,
        configure: impl FnOnce(&mut SslContextBuilder) -> Result<(), ErrorStack> + Send + Sync + 'static,
    ) -> Result<Self, Error> {
        // Validate the bundled roots now. For user-supplied certificates also
        // check installation now, before a configuration can be committed.
        let (anchors, extra) = match trust {
            Some((roots, extra)) => (roots.anchors()?, extra),
            None => (Cow::Borrowed(&[][..]), Vec::new()),
        };
        let custom = matches!(anchors, Cow::Owned(_)) || !extra.is_empty();
        let init: ContextInit = Box::new(move || {
            let mut ctx = SslContextBuilder::new(SslMethod::tls())?;
            configure(&mut ctx)?;
            for cert in anchors.iter().chain(&extra) {
                ctx.cert_store_mut().add_cert(cert)?;
            }
            Ok(ctx.build())
        });
        let context = Self(Arc::new(LazyLock::new(init)));
        if custom {
            context.get()?;
        }
        Ok(context)
    }

    fn get(&self) -> Result<&SslContext, Error> {
        LazyLock::force(&self.0)
            .as_ref()
            .map_err(|e| e.clone().into())
    }
}

fn encode_alpn(protocols: &[Vec<u8>]) -> Result<Vec<u8>, Error> {
    let mut wire = Vec::new();
    for protocol in protocols {
        let len = u8::try_from(protocol.len())
            .ok()
            .filter(|&n| n != 0)
            .ok_or_else(|| Error::Configuration("ALPN name must contain 1–255 bytes".into()))?;
        wire.push(len);
        wire.extend(protocol);
    }
    if wire.len() > u16::MAX as usize - 2 {
        return Err(Error::Configuration("ALPN list too long".into()));
    }
    Ok(wire)
}

/// Builds a [`ClientConfig`]. Defaults follow the profile: ALPN `h2`, `http/1.1` and the Chrome root store.
#[derive(Debug)]
pub struct ClientConfigBuilder {
    profile: &'static ChromeProfile,
    alpn: Vec<Vec<u8>>,
    roots: RootStore,
    extra: Vec<X509>,
    blocked: Cow<'static, [[u8; 32]]>,
    reality: Option<RealityConfig>,
    verify_peer: bool,
}

impl ClientConfigBuilder {
    /// Adds public keys (SHA-256 of the SubjectPublicKeyInfo) to the blocklist.
    #[cfg(test)]
    fn block(mut self, hashes: &[[u8; 32]]) -> Self {
        let mut blocked = self.blocked.into_owned();
        blocked.extend_from_slice(hashes);
        blocked.sort_unstable();
        blocked.dedup();
        self.blocked = Cow::Owned(blocked);
        self
    }
    /// Replaces the offered ALPN protocols. The h2 ALPS setting is only sent when `h2` is offered.
    pub fn alpn(mut self, protocols: &[&[u8]]) -> Self {
        self.alpn = protocols.iter().map(|p| p.to_vec()).collect();
        self
    }
    /// Replaces the trusted roots.
    pub fn root_store(mut self, roots: RootStore) -> Self {
        self.roots = roots;
        self
    }
    /// Trusts additional CA certificates on top of the root store.
    pub fn add_ca_pem(mut self, pem: &[u8]) -> Result<Self, Error> {
        self.extra.extend(certificates(pem)?);
        Ok(self)
    }
    /// Uses REALITY authentication with the Chrome profile.
    pub fn reality(mut self, reality: RealityConfig) -> Self {
        self.reality = Some(reality);
        self
    }
    /// Disables certificate verification for a protocol's explicit insecure option.
    /// REALITY proves the server's identity in its own way and still does.
    pub fn danger_accept_invalid_certs(mut self) -> Self {
        self.verify_peer = false;
        self
    }

    pub fn build(self) -> Result<ClientConfig, Error> {
        let alpn = encode_alpn(&self.alpn)?;
        let reality = self.reality.is_some();
        let trust = (self.verify_peer || reality).then_some((self.roots, self.extra));
        let context = ClientContext::new(trust, move |ctx| {
            self.profile.configure(ctx)?;
            ctx.set_verify(SslVerifyMode::PEER);
            let blocked = self.blocked;
            if reality {
                ctx.set_session_cache_mode(SslSessionCacheMode::OFF);
                ctx.set_cert_verify_callback(move |store| reality::verify(store, &blocked));
            } else if !self.verify_peer {
                ctx.set_cert_verify_callback(accept_any);
            } else {
                ctx.set_cert_verify_callback(move |store| verify_chain(store, &blocked));
            }
            ctx.set_alpn_protos(&alpn)
        })?;
        Ok(ClientConfig {
            context,
            profile: self.profile,
            offer_h2: self.alpn.iter().any(|p| p == b"h2"),
            reality: self.reality.map(Arc::new),
        })
    }
}

/// An immutable client configuration. Cloning only bumps a reference count, so a new
/// configuration can be swapped in atomically on reload.
#[derive(Debug, Clone)]
pub struct ClientConfig {
    context: ClientContext,
    profile: &'static ChromeProfile,
    offer_h2: bool,
    reality: Option<Arc<RealityConfig>>,
}

impl ClientConfig {
    /// Runs a TLS 1.3 handshake with independent read and write handoffs.
    pub async fn connect_with_handoff<S: AsyncRead + AsyncWrite + Unpin + Send>(
        &self,
        server: &ServerName,
        stream: S,
    ) -> Result<HandoffStream<S>, Error> {
        HandoffStream::new(self.connect(server, handoff::RecordIo::new(stream)).await?)
    }

    /// Starts a configuration that reproduces the given Chrome profile's first flight.
    pub fn builder(profile: &'static ChromeProfile) -> ClientConfigBuilder {
        // net/http/http_network_session.cc:211-220.
        ClientConfigBuilder {
            profile,
            alpn: vec![b"h2".to_vec(), b"http/1.1".to_vec()],
            roots: RootStore::chrome(profile),
            extra: vec![],
            blocked: Cow::Borrowed(blocklist::SPKIS),
            reality: None,
            verify_peer: true,
        }
    }
    /// Runs a client handshake over `stream` and, unless that is turned off, verifies the
    /// server against `server`.
    pub async fn connect<S: AsyncRead + AsyncWrite + Unpin + Send>(
        &self,
        server: &ServerName,
        stream: S,
    ) -> Result<TlsStream<S>, Error> {
        let mut ssl = Ssl::new(self.context.get()?)?;
        ssl.set_ex_data(blocked_index(), Mutex::new(None));
        if matches!(server, ServerName::Ip(_)) && self.reality.is_some() {
            return Err(Error::Configuration(
                "REALITY requires a DNS server name".into(),
            ));
        }
        configure_peer_name(&mut ssl, server)?;
        self.profile.configure_connection(&mut ssl, self.offer_h2)?;
        let reality = self
            .reality
            .as_ref()
            .map(|config| reality::install(&mut ssl, config.clone()))
            .transpose()?;
        let result = SslStreamBuilder::new(ssl, stream).connect().await;
        if let Some(state) = reality {
            if let Some(error) = reality::finish(&state, result.is_ok()) {
                return Err(error);
            }
            if result
                .as_ref()
                .is_ok_and(|stream| stream.ssl().version_str() != "TLSv1.3")
            {
                return Err(Error::Handshake("REALITY requires TLS 1.3".into()));
            }
        }
        result.map(TlsStream).map_err(handshake_error)
    }
}

/// Builds a [`ServerConfig`] from a PEM certificate chain and private key.
pub struct ServerConfigBuilder<'a> {
    chain: &'a [u8],
    key: &'a [u8],
    alpn: Vec<Vec<u8>>,
}
impl fmt::Debug for ServerConfigBuilder<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerConfigBuilder")
            .field("alpn", &self.alpn)
            .finish_non_exhaustive()
    }
}

impl ServerConfigBuilder<'_> {
    /// Sets the protocols the server accepts, in server preference order. None by default.
    pub fn alpn(mut self, protocols: &[&[u8]]) -> Self {
        self.alpn = protocols.iter().map(|p| p.to_vec()).collect();
        self
    }
    pub fn build(self) -> Result<ServerConfig, Error> {
        let mut ctx = SslContextBuilder::new(SslMethod::tls())?;
        ctx.set_min_proto_version(Some(SslVersion::TLS1_2))?;
        let mut chain = certificates(self.chain)?.into_iter();
        ctx.set_certificate(&chain.next().expect("certificates rejects empty chains"))?;
        for cert in chain {
            ctx.add_extra_chain_cert(cert)?;
        }
        let key = PKey::private_key_from_pem(self.key)?;
        ctx.set_private_key(&key)?;
        ctx.check_private_key()?;
        encode_alpn(&self.alpn)?;
        if !self.alpn.is_empty() {
            ctx.set_alpn_select_callback(move |_, offered| {
                for wanted in &self.alpn {
                    let mut rest = offered;
                    while let Some((&len, tail)) = rest.split_first() {
                        let (proto, next) = tail
                            .split_at_checked(len as usize)
                            .ok_or(AlpnError::ALERT_FATAL)?;
                        if proto == wanted {
                            return Ok(proto);
                        }
                        rest = next;
                    }
                }
                Err(AlpnError::NOACK)
            });
        }
        Ok(ServerConfig(ctx.build()))
    }
}

/// An immutable server configuration, cheap to clone.
#[derive(Debug, Clone)]
pub struct ServerConfig(SslContext);

impl ServerConfig {
    /// Starts a configuration from a leaf-first PEM chain and its private key.
    pub fn builder<'a>(cert_chain_pem: &'a [u8], key_pem: &'a [u8]) -> ServerConfigBuilder<'a> {
        ServerConfigBuilder {
            chain: cert_chain_pem,
            key: key_pem,
            alpn: Vec::new(),
        }
    }
    /// Runs a server handshake over `stream`.
    pub async fn accept<S: AsyncRead + AsyncWrite + Unpin + Send>(
        &self,
        stream: S,
    ) -> Result<TlsStream<S>, Error> {
        SslStreamBuilder::new(Ssl::new(&self.0)?, stream)
            .accept()
            .await
            .map(TlsStream)
            .map_err(handshake_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reports_transport_failures() {
        let (stream, peer) = tokio::io::duplex(4096);
        drop(peer);
        let client = ClientConfig::builder(ChromeProfile::v154())
            .build()
            .unwrap();
        let result = client
            .connect(&ServerName::Dns("naive.test".into()), stream)
            .await;
        assert!(matches!(result, Err(Error::Io(_))), "{result:?}");
    }

    #[test]
    fn client_configuration() {
        let build = || ClientConfig::builder(ChromeProfile::v154());
        let a = build().build().unwrap();
        let b = build().build().unwrap();
        let shared = a.clone();
        assert!(LazyLock::get(&a.context.0).is_none());
        std::thread::scope(|scope| {
            let first = scope.spawn(|| shared.context.get().unwrap());
            let second = a.context.get().unwrap();
            assert!(std::ptr::eq(first.join().unwrap(), second));
        });
        assert!(LazyLock::get(&b.context.0).is_none());
        assert!(matches!(
            build().alpn(&[b""]).build(),
            Err(Error::Configuration(_))
        ));
        assert!(matches!(
            RootStore::from_pem(b"garbage"),
            Err(Error::Configuration(_))
        ));
    }

    pub(super) fn certificate(
        name: &str,
        key: &PKey<boring::pkey::Private>,
        issuer: Option<(&X509, &PKey<boring::pkey::Private>)>,
    ) -> X509 {
        use boring::{
            asn1::Asn1Time,
            bn::BigNum,
            hash::MessageDigest,
            x509::{
                X509Name,
                extension::{BasicConstraints, KeyUsage, SubjectAlternativeName},
            },
        };
        let mut subject = X509Name::builder().unwrap();
        subject.append_entry_by_text("CN", name).unwrap();
        let subject = subject.build();
        let mut x = X509::builder().unwrap();
        x.set_version(2).unwrap();
        let serial = BigNum::from_u32(if issuer.is_some() { 2 } else { 1 }).unwrap();
        x.set_serial_number(&serial.to_asn1_integer().unwrap())
            .unwrap();
        x.set_subject_name(&subject).unwrap();
        x.set_issuer_name(issuer.map_or(&*subject, |(ca, _)| ca.subject_name()))
            .unwrap();
        x.set_pubkey(key).unwrap();
        x.set_not_before(&Asn1Time::from_unix(1).unwrap()).unwrap();
        x.set_not_after(&Asn1Time::days_from_now(1).unwrap())
            .unwrap();
        if let Some((ca, _)) = issuer {
            let san = SubjectAlternativeName::new()
                .dns(name)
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

    #[tokio::test]
    async fn rejects_chains_with_blocked_public_keys() {
        use boring::ec::{EcGroup, EcKey};
        let key = || {
            let group = EcGroup::from_curve_name(boring::nid::Nid::X9_62_PRIME256V1).unwrap();
            PKey::from_ec_key(EcKey::generate(&group).unwrap()).unwrap()
        };
        let (ca_key, leaf_key) = (key(), key());
        let ca = certificate("Loopback CA", &ca_key, None);
        let leaf = certificate("naive.test", &leaf_key, Some((&ca, &ca_key)));
        let server = ServerConfig::builder(
            &leaf.to_pem().unwrap(),
            &leaf_key.private_key_to_pem_pkcs8().unwrap(),
        )
        .build()
        .unwrap();
        let hash =
            |cert: &X509| boring::sha::sha256(blocklist::spki(&cert.to_der().unwrap()).unwrap());
        for (blocked, expected) in [
            (None, None),
            (Some(hash(&leaf)), Some("\"naive.test\"")),
            (Some(hash(&ca)), Some("\"Loopback CA\"")),
        ] {
            let mut client = ClientConfig::builder(ChromeProfile::v154())
                .root_store(RootStore::from_pem(&ca.to_pem().unwrap()).unwrap());
            if let Some(hash) = blocked {
                client = client.block(&[hash]);
            }
            let client = client.build().unwrap();
            let (a, b) = tokio::io::duplex(65536);
            let name = ServerName::Dns("naive.test".into());
            let (result, _) = tokio::join!(client.connect(&name, a), server.accept(b));
            match (result, expected) {
                (Ok(_), None) => {}
                (Err(Error::InvalidCertificate(reason)), Some(subject)) => {
                    assert!(reason.contains(subject), "{reason}");
                    assert!(reason.contains("blocklist"), "{reason}");
                }
                (result, _) => panic!("blocked {blocked:?}: {result:?}"),
            }
        }
    }
}
