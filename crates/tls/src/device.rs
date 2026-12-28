//! Connections between paired devices: TLS 1.3 with a certificate on both
//! sides, each known by the fingerprint of its public key. No authority
//! signs them; what a certificate says besides its key means nothing.
use crate::{Error, TlsStream, crypto};
use boring::{
    asn1::Asn1Time,
    bn::BigNum,
    ec::{EcGroup, EcKey},
    hash::MessageDigest,
    nid::Nid,
    pkey::{PKey, Private},
    ssl::{
        AlpnError, Ssl, SslAlert, SslContext, SslContextBuilder, SslMethod, SslRef,
        SslSessionCacheMode, SslVerifyError, SslVerifyMode, SslVersion,
    },
    x509::{X509, X509Name},
};
use std::{fmt, io, sync::Arc, time::Duration};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio_boring::{HandshakeError, SslStreamBuilder};

/// The SHA-256 of a device's public key (its SubjectPublicKeyInfo).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DeviceId(pub [u8; crypto::SHA256_LEN]);

impl fmt::Debug for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in &self.0[..4] {
            write!(f, "{byte:02x}")?;
        }
        f.write_str("…")
    }
}

fn id_of(certificate: &X509) -> Option<DeviceId> {
    let key = certificate.public_key().ok()?.public_key_to_der().ok()?;
    Some(DeviceId(crypto::sha256(&[&key])))
}

/// Why a connection to or from a device was not made.
#[derive(Debug, thiserror::Error)]
pub enum DeviceError {
    /// The other side is not the device expected.
    #[error("the other side has another key")]
    Identity,
    /// The other side does not know this device's key, or not any more.
    #[error("the other side does not know this device")]
    Refused,
    /// The other side does not speak the protocol asked for now.
    #[error("the other side does not speak this protocol")]
    Protocol,
    /// Anything else.
    #[error(transparent)]
    Tls(#[from] Error),
}

impl From<boring::error::ErrorStack> for DeviceError {
    fn from(error: boring::error::ErrorStack) -> Self {
        Self::Tls(error.into())
    }
}

/// Whether reading from a connection failed because the other side refused
/// this device's certificate: in TLS 1.3 that only shows after the
/// handshake is done here.
pub fn refused(error: &io::Error) -> bool {
    error.to_string().contains("ACCESS_DENIED")
}

/// A device's own key, with the certificate that carries it.
#[derive(Clone)]
pub struct DeviceKey {
    key: PKey<Private>,
    certificate: X509,
    id: DeviceId,
}

impl fmt::Debug for DeviceKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeviceKey")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl DeviceKey {
    /// A new random P-256 key.
    pub fn generate() -> Result<Self, Error> {
        let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1)?;
        Self::with_key(PKey::from_ec_key(EcKey::generate(&group)?)?)
    }

    /// The key saved by [`DeviceKey::to_pem`].
    pub fn from_pem(pem: &[u8]) -> Result<Self, Error> {
        Self::with_key(PKey::private_key_from_pem(pem)?)
    }

    /// The private key, as PKCS #8 in PEM.
    pub fn to_pem(&self) -> Result<Vec<u8>, Error> {
        Ok(self.key.private_key_to_pem_pkcs8()?)
    }

    fn with_key(key: PKey<Private>) -> Result<Self, Error> {
        // The same for every device, so that it says nothing about this one.
        let mut name = X509Name::builder()?;
        name.append_entry_by_text("CN", "rivulet")?;
        let name = name.build();
        let mut x = X509::builder()?;
        x.set_version(2)?;
        x.set_serial_number(&*BigNum::from_u32(1)?.to_asn1_integer()?)?;
        x.set_subject_name(&name)?;
        x.set_issuer_name(&name)?;
        x.set_pubkey(&key)?;
        x.set_not_before(&*Asn1Time::from_unix(0)?)?;
        x.set_not_after(&*Asn1Time::from_str("99991231235959Z")?)?;
        x.sign(&key, MessageDigest::sha256())?;
        let certificate = x.build();
        let id = id_of(&certificate)
            .ok_or_else(|| Error::Configuration("device key without a public key".into()))?;
        Ok(Self {
            key,
            certificate,
            id,
        })
    }

    /// The fingerprint other devices know this one by.
    pub fn id(&self) -> DeviceId {
        self.id
    }

    fn context(&self) -> Result<SslContextBuilder, Error> {
        let mut ctx = SslContextBuilder::new(SslMethod::tls())?;
        ctx.set_min_proto_version(Some(SslVersion::TLS1_3))?;
        ctx.set_max_proto_version(Some(SslVersion::TLS1_3))?;
        ctx.set_certificate(&self.certificate)?;
        ctx.set_private_key(&self.key)?;
        // A resumed session skips the certificates.
        ctx.set_session_cache_mode(SslSessionCacheMode::OFF);
        ctx.set_options(boring::ssl::SslOptions::NO_TICKET);
        Ok(ctx)
    }

    /// Connects over `stream` to the device `expected`, for `protocol`.
    pub async fn connect<S: AsyncRead + AsyncWrite + Unpin + Send>(
        &self,
        stream: S,
        expected: DeviceId,
        protocol: &[u8],
    ) -> Result<TlsStream<S>, DeviceError> {
        let mut ctx = self.context()?;
        ctx.set_custom_verify_callback(SslVerifyMode::PEER, move |ssl| {
            if peer(ssl) == Some(expected) {
                Ok(())
            } else {
                Err(SslVerifyError::Invalid(SslAlert::BAD_CERTIFICATE))
            }
        });
        ctx.set_alpn_protos(&super::encode_alpn(&[protocol.to_vec()])?)?;
        let stream = SslStreamBuilder::new(Ssl::new(&ctx.build())?, stream)
            .connect()
            .await
            .map(TlsStream)
            .map_err(failure)?;
        if stream.alpn() != Some(protocol) {
            return Err(DeviceError::Protocol);
        }
        Ok(stream)
    }
}

/// The other side's key; in a verification callback too, where nothing is
/// proven yet.
fn peer(ssl: &SslRef) -> Option<DeviceId> {
    id_of(&ssl.peer_certificate()?)
}

fn failure<S>(error: HandshakeError<S>) -> DeviceError {
    let text = error.to_string();
    if text.contains("NO_APPLICATION_PROTOCOL") {
        DeviceError::Protocol
    } else if text.contains("ACCESS_DENIED") {
        DeviceError::Refused
    } else if text.contains("CERTIFICATE_VERIFY_FAILED") {
        DeviceError::Identity
    } else {
        DeviceError::Tls(crate::handshake_error(error))
    }
}

/// Closes a connection so that the last thing said arrives: closed with
/// something of the other side's unread, the system resets it, and the other
/// side finds an error instead.
async fn let_go(mut stream: impl AsyncRead + AsyncWrite + Unpin) {
    let _ = tokio::time::timeout(Duration::from_secs(1), async {
        stream.shutdown().await?;
        let mut unread = [0; 4096];
        while stream.read(&mut unread).await? > 0 {}
        io::Result::Ok(())
    })
    .await;
}

/// Says whether a device may connect for a protocol: `None` for the device
/// asks whether anyone may speak the protocol now. Without an answer it is
/// turned away too, but not told that it is unknown here.
pub type Admit = dyn Fn(&[u8], Option<DeviceId>) -> Option<bool> + Send + Sync;

/// Accepts connections from devices.
#[derive(Clone)]
pub struct DeviceAcceptor(SslContext);

impl fmt::Debug for DeviceAcceptor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DeviceAcceptor")
    }
}

impl DeviceAcceptor {
    /// Accepts with `key` for the `protocols` that `admit` allows. A device
    /// it does not admit is refused in the handshake, before anything it
    /// sent is read.
    pub fn new(
        key: &DeviceKey,
        protocols: &'static [&'static [u8]],
        admit: Arc<Admit>,
    ) -> Result<Self, Error> {
        let mut ctx = key.context()?;
        let open = admit.clone();
        ctx.set_alpn_select_callback(move |_, offered| {
            let mut rest = offered;
            while let Some((&len, tail)) = rest.split_first() {
                let (protocol, next) = tail
                    .split_at_checked(len as usize)
                    .ok_or(AlpnError::ALERT_FATAL)?;
                if protocols.contains(&protocol) && open(protocol, None) != Some(false) {
                    return Ok(protocol);
                }
                rest = next;
            }
            Err(AlpnError::ALERT_FATAL)
        });
        ctx.set_custom_verify_callback(
            SslVerifyMode::PEER | SslVerifyMode::FAIL_IF_NO_PEER_CERT,
            move |ssl| {
                let admitted = ssl
                    .selected_alpn_protocol()
                    .zip(peer(ssl))
                    .map_or(Some(false), |(protocol, id)| admit(protocol, Some(id)));
                match admitted {
                    Some(true) => Ok(()),
                    Some(false) => Err(SslVerifyError::Invalid(SslAlert::ACCESS_DENIED)),
                    None => Err(SslVerifyError::Invalid(SslAlert::INTERNAL_ERROR)),
                }
            },
        );
        Ok(Self(ctx.build()))
    }

    /// Runs the handshake; the device and the protocol it speaks.
    pub async fn accept<S: AsyncRead + AsyncWrite + Unpin + Send>(
        &self,
        stream: S,
    ) -> Result<(TlsStream<S>, DeviceId), DeviceError> {
        let stream = match SslStreamBuilder::new(Ssl::new(&self.0)?, stream)
            .accept()
            .await
        {
            Ok(stream) => TlsStream(stream),
            Err(error) => {
                if error.to_string().contains("CERTIFICATE_VERIFY_FAILED") {
                    if let Some(stream) = error.into_source_stream() {
                        let_go(stream).await;
                    }
                    return Err(DeviceError::Identity);
                }
                return Err(failure(error));
            }
        };
        let id = peer(stream.0.ssl()).ok_or(DeviceError::Identity)?;
        Ok((stream, id))
    }
}
