//! REALITY client authentication, from the specification in specs/reality.md.
use crate::{Error, crypto::Aes256Gcm, verify_chain};
use boring::{
    ex_data::Index,
    hash::hmac_sha512,
    memcmp,
    pkey::Id,
    ssl::{Ssl, SslRef},
    x509::{X509Ref, X509StoreContext, X509StoreContextRef, X509VerifyError},
};
use boring_sys as ffi;
use foreign_types::ForeignTypeRef;
use std::{
    ffi::{c_int, c_void},
    fmt, ptr, slice,
    sync::{Arc, Mutex, OnceLock},
    time::{SystemTime, UNIX_EPOCH},
};
use zeroize::Zeroizing;

const CLIENT_VERSION: [u8; 3] = [26, 11, 9];
const RANDOM_OFFSET: usize = 6;
const SESSION_ID_OFFSET: usize = 39;
const HELLO_RETRY_RANDOM: [u8; 32] = [
    0xcf, 0x21, 0xad, 0x74, 0xe5, 0x9a, 0x61, 0x11, 0xbe, 0x1d, 0x8c, 0x02, 0x1e, 0x65, 0xb8, 0x91,
    0xc2, 0xa2, 0x11, 0x16, 0x7a, 0xbb, 0x8c, 0x5e, 0x07, 0x9e, 0x09, 0xe2, 0xc8, 0xa8, 0x33, 0x9c,
];

/// Authentication keys for a REALITY client.
pub struct RealityConfig {
    public_key: [u8; 32],
    short_id: [u8; 8],
    mldsa: Option<Box<ffi::MLDSA65_public_key>>,
}

impl fmt::Debug for RealityConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RealityConfig").finish_non_exhaustive()
    }
}

impl RealityConfig {
    /// The byte length of an encoded ML-DSA-65 verification key.
    pub const MLDSA_PUBLIC_KEY_LEN: usize = ffi::MLDSA65_PUBLIC_KEY_BYTES as usize;

    /// Configures the REALITY server's X25519 key, zero-padded short ID,
    /// and optional ML-DSA-65 verification key.
    pub fn new(
        public_key: [u8; 32],
        short_id: [u8; 8],
        mldsa65_verify: Option<&[u8]>,
    ) -> Result<Self, Error> {
        let mldsa = mldsa65_verify.map(parse_mldsa_key).transpose()?;
        Ok(Self {
            public_key,
            short_id,
            mldsa,
        })
    }
}

fn parse_mldsa_key(encoded: &[u8]) -> Result<Box<ffi::MLDSA65_public_key>, Error> {
    let mut key = Box::<ffi::MLDSA65_public_key>::new_uninit();
    let mut input = ffi::cbs_init(encoded);
    // SAFETY: input borrows encoded for the duration of the parse. On
    // success the parser initializes the complete key.
    unsafe {
        if encoded.len() == RealityConfig::MLDSA_PUBLIC_KEY_LEN
            && ffi::MLDSA65_parse_public_key(key.as_mut_ptr(), &mut input) == 1
        {
            return Ok(key.assume_init());
        }
    }
    Err(Error::Configuration(
        "invalid REALITY ML-DSA-65 verification key".into(),
    ))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    Initial,
    Authenticated,
    Genuine,
    Invalid(&'static str),
    Retry,
    Failed(&'static str),
}

pub(super) struct Handshake {
    config: Arc<RealityConfig>,
    status: Status,
    key: Option<Zeroizing<[u8; 32]>>,
    client_hello: Vec<u8>,
    server_hello: Vec<u8>,
}

type Slot = Arc<Mutex<Handshake>>;

fn index() -> Index<Ssl, Slot> {
    static INDEX: OnceLock<Index<Ssl, Slot>> = OnceLock::new();
    *INDEX.get_or_init(|| Ssl::new_ex_index().expect("REALITY ex_data index"))
}

pub(super) fn install(ssl: &mut Ssl, config: Arc<RealityConfig>) -> Result<Slot, Error> {
    let slot = Arc::new(Mutex::new(Handshake {
        config,
        status: Status::Initial,
        key: None,
        client_hello: Vec::new(),
        server_hello: Vec::new(),
    }));
    ssl.set_ex_data(index(), slot.clone());
    let ed25519 = [ffi::SSL_SIGN_ED25519 as u16];
    // SAFETY: ssl is an exclusively configured live handle. The algorithm
    // array is copied. The callbacks use the ex_data installed above.
    unsafe {
        let ptr = ssl.as_ptr();
        if ffi::SSL_set1_extra_verify_algorithms(ptr, ed25519.as_ptr(), ed25519.len()) != 1 {
            return Err(Error::Configuration(
                "failed to enable the REALITY signature algorithm".into(),
            ));
        }
        ffi::SSL_set_client_hello_session_id_cb(ptr, Some(session_id_callback));
        ffi::SSL_set_msg_callback(ptr, Some(message_callback));
    }
    Ok(slot)
}

pub(super) fn finish(slot: &Slot, connected: bool) -> Option<Error> {
    let mut state = match slot.lock() {
        Ok(state) => state,
        Err(_) => {
            return Some(Error::Handshake(
                "failed to read REALITY handshake status".into(),
            ));
        }
    };
    state.key = None;
    state.client_hello = Vec::new();
    state.server_hello = Vec::new();
    match state.status {
        Status::Genuine => Some(Error::RealityAuthentication),
        Status::Invalid(reason) => Some(Error::InvalidCertificate(reason.into())),
        Status::Retry => Some(Error::Handshake(
            "REALITY received HelloRetryRequest; choose another target site (server_name)".into(),
        )),
        Status::Failed(reason) => Some(Error::Handshake(reason.into())),
        Status::Initial if connected => Some(Error::InvalidCertificate(
            "REALITY handshake completed without an authenticated certificate".into(),
        )),
        Status::Initial | Status::Authenticated => None,
    }
}

fn unix_seconds() -> Option<u32> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_secs()
        .try_into()
        .ok()
}

fn plaintext(seconds: u32, short_id: [u8; 8]) -> [u8; 16] {
    let mut plain = [0; 16];
    plain[..3].copy_from_slice(&CLIENT_VERSION);
    plain[4..8].copy_from_slice(&seconds.to_be_bytes());
    plain[8..].copy_from_slice(&short_id);
    plain
}

fn session_id(
    hello: &[u8],
    shared: &[u8; 32],
    seconds: u32,
    short_id: [u8; 8],
    out: &mut [u8; 32],
) -> Option<Zeroizing<[u8; 32]>> {
    let random: &[u8; 32] = hello
        .get(RANDOM_OFFSET..RANDOM_OFFSET + 32)?
        .try_into()
        .ok()?;
    let (salt, nonce) = random.split_at(20);
    let mut key = Zeroizing::new([0_u8; 32]);
    let info = b"REALITY";
    // SAFETY: all pointers refer to initialized input slices or the
    // 32-byte output. The digest is a static BoringSSL descriptor.
    let ok = unsafe {
        ffi::HKDF(
            key.as_mut_ptr(),
            key.len(),
            ffi::EVP_sha256(),
            shared.as_ptr(),
            shared.len(),
            salt.as_ptr(),
            salt.len(),
            info.as_ptr(),
            info.len(),
        )
    };
    if ok != 1 {
        return None;
    }
    Aes256Gcm::new(key.as_slice())
        .ok()?
        .seal_to(
            nonce.try_into().ok()?,
            &plaintext(seconds, short_id),
            hello,
            out,
        )
        .ok()?;
    Some(key)
}

unsafe extern "C" fn session_id_callback(
    ssl: *mut ffi::SSL,
    hello: *const u8,
    hello_len: usize,
    output: *mut u8,
    output_len: usize,
) -> c_int {
    if output_len != 32 || hello_len < SESSION_ID_OFFSET + 32 {
        return 0;
    }
    // SAFETY: BoringSSL gives this callback its live SSL and two disjoint
    // buffers with these lengths. All references stay within the call.
    let (ssl, hello, output) = unsafe {
        (
            SslRef::from_ptr(ssl),
            slice::from_raw_parts(hello, hello_len),
            &mut *output.cast::<[u8; 32]>(),
        )
    };
    let Some(mut state) = ssl.ex_data(index()).and_then(|slot| slot.lock().ok()) else {
        return 0;
    };
    if state.status != Status::Initial || state.key.is_some() {
        return 0;
    }
    let Some(seconds) = unix_seconds() else {
        state.status = Status::Failed("REALITY requires a valid current Unix time");
        return 0;
    };
    let mut shared = Zeroizing::new([0; 32]);
    // SAFETY: this hook is permitted to call the key-share function. Both
    // supplied buffers have 32 bytes and the output is exclusively borrowed.
    let ok = unsafe {
        ffi::SSL_client_hello_x25519_shared_secret(
            ssl.as_ptr(),
            shared.as_mut_ptr(),
            state.config.public_key.as_ptr(),
        )
    };
    if ok != 1 {
        state.status = Status::Failed("REALITY X25519 key agreement failed; check the public key");
        return 0;
    }
    let Some(key) = session_id(hello, &shared, seconds, state.config.short_id, output) else {
        state.status = Status::Failed("REALITY could not seal the ClientHello session ID");
        return 0;
    };
    state.key = Some(key);
    if state.config.mldsa.is_some() {
        state.client_hello = hello.to_vec();
        state.client_hello[SESSION_ID_OFFSET..SESSION_ID_OFFSET + 32].copy_from_slice(output);
    }
    1
}

unsafe extern "C" fn message_callback(
    write: c_int,
    _: c_int,
    content_type: c_int,
    data: *const c_void,
    len: usize,
    ssl: *mut ffi::SSL,
    _: *mut c_void,
) {
    if write != 0 || content_type != ffi::SSL3_RT_HANDSHAKE || len < RANDOM_OFFSET + 32 {
        return;
    }
    // SAFETY: the incoming message buffer and SSL handle are valid for this call.
    let (ssl, message) = unsafe {
        (
            SslRef::from_ptr(ssl),
            slice::from_raw_parts(data.cast::<u8>(), len),
        )
    };
    if message[0] != ffi::SSL3_MT_SERVER_HELLO as u8 {
        return;
    }
    if let Some(mut state) = ssl.ex_data(index()).and_then(|slot| slot.lock().ok()) {
        if message[RANDOM_OFFSET..RANDOM_OFFSET + 32] == HELLO_RETRY_RANDOM {
            state.status = Status::Retry;
        } else if state.config.mldsa.is_some() && state.status == Status::Initial {
            state.server_hello = message.to_vec();
        }
    }
}

fn extension_value(leaf: &X509Ref) -> Option<&[u8]> {
    // SAFETY: both results borrow from leaf, which stays live and immutable.
    // A missing extension or missing value is represented by a null pointer.
    unsafe {
        let extension = ffi::X509_get_ext(leaf.as_ptr(), 0);
        if extension.is_null() {
            return None;
        }
        let value = ffi::X509_EXTENSION_get_data(extension);
        if value.is_null() {
            return None;
        }
        let len = usize::try_from(ffi::ASN1_STRING_length(value)).ok()?;
        let data = ffi::ASN1_STRING_get0_data(value);
        (!data.is_null()).then(|| slice::from_raw_parts(data, len))
    }
}

fn verify_temporary(state: &Handshake, leaf: &X509Ref) -> Status {
    let Some(auth_key) = &state.key else {
        return Status::Invalid("REALITY authentication key unavailable");
    };
    let Ok(public_key) = leaf.public_key() else {
        return Status::Invalid("invalid REALITY certificate public key");
    };
    if public_key.id() != Id::ED25519 {
        return Status::Initial;
    }
    let mut ed25519 = [0; 32];
    let Ok(ed25519) = public_key.raw_public_key(&mut ed25519) else {
        return Status::Invalid("invalid REALITY Ed25519 certificate public key");
    };
    let Ok(mac) = hmac_sha512(auth_key.as_slice(), ed25519) else {
        return Status::Invalid("could not check REALITY certificate authentication");
    };
    let actual = leaf.signature().as_slice();
    if actual.len() != mac.len() || !memcmp::eq(actual, &mac) {
        return Status::Initial;
    }
    let Some(mldsa) = &state.config.mldsa else {
        return Status::Authenticated;
    };
    if !verify_mldsa(state, leaf, mldsa, auth_key, ed25519) {
        return Status::Invalid("REALITY ML-DSA-65 certificate signature is missing or invalid");
    }
    Status::Authenticated
}

fn verify_mldsa(
    state: &Handshake,
    leaf: &X509Ref,
    mldsa: &ffi::MLDSA65_public_key,
    key: &[u8; 32],
    ed25519: &[u8],
) -> bool {
    let Some(signature) = extension_value(leaf) else {
        return false;
    };
    if state.client_hello.is_empty() || state.server_hello.is_empty() {
        return false;
    }
    let transcript = [ed25519, &state.client_hello, &state.server_hello].concat();
    let Ok(message) = hmac_sha512(key, &transcript) else {
        return false;
    };
    // SAFETY: mldsa is fully initialized. Slices are valid for their
    // lengths. A null pointer with length zero specifies an empty context.
    unsafe {
        ffi::MLDSA65_verify(
            mldsa,
            signature.as_ptr(),
            signature.len(),
            message.as_ptr(),
            message.len(),
            ptr::null(),
            0,
        ) == 1
    }
}

pub(super) fn verify(store: &mut X509StoreContextRef, blocked: &[[u8; 32]]) -> bool {
    let slot = X509StoreContext::ssl_idx()
        .ok()
        .and_then(|idx| store.ex_data(idx))
        .and_then(|ssl| ssl.ex_data(index()))
        .cloned();
    if let Some(slot) = slot
        && let Ok(mut state) = slot.lock()
    {
        if state.status == Status::Initial {
            state.status = match store.cert() {
                Some(leaf) => verify_temporary(&state, leaf),
                None => Status::Invalid("REALITY peer sent no leaf certificate"),
            };
        }
        if state.status == Status::Authenticated {
            store.set_error(Ok(()));
            return true;
        }
        if state.status == Status::Initial {
            if verify_chain(store, blocked) {
                state.status = Status::Genuine;
            } else {
                state.status = Status::Invalid("REALITY peer certificate failed validation");
                return false;
            }
        }
    }
    store.set_error(Err(X509VerifyError::APPLICATION_VERIFICATION));
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use boring::{
        asn1::Asn1Time,
        pkey::PKey,
        x509::{X509, X509NameBuilder},
    };

    #[test]
    fn seals_the_complete_client_hello_with_a_zero_session_id() {
        let mut hello = vec![1, 0, 0, 75, 3, 3];
        hello.extend(0..32);
        hello.push(32);
        hello.extend([0; 32]);
        hello.extend([0, 2, 0x13, 1, 1, 0, 0, 0]);
        let short_id = [0x12, 0x34, 0x56, 0x78, 0, 0, 0, 0];
        assert_eq!(
            plaintext(0x0102_0304, short_id),
            [
                0x1a, 0x0b, 0x09, 0x00, 0x01, 0x02, 0x03, 0x04, 0x12, 0x34, 0x56, 0x78, 0x00, 0x00,
                0x00, 0x00
            ]
        );
        let mut sealed = [0; 32];
        let key = session_id(&hello, &[0xa5; 32], 0x0102_0304, short_id, &mut sealed).unwrap();
        // Independent HKDF and AES-GCM reference vector.
        assert_eq!(
            *key,
            [
                0x3f, 0x10, 0x87, 0x57, 0x4e, 0x3b, 0xc9, 0x3b, 0x11, 0x5a, 0x42, 0xe0, 0xb3, 0xd7,
                0x36, 0x44, 0xfb, 0x43, 0xce, 0x98, 0x68, 0x38, 0xba, 0x20, 0x72, 0x3b, 0xe0, 0x3d,
                0x18, 0xe7, 0xf8, 0xc4
            ]
        );
        assert_eq!(
            sealed,
            [
                0x24, 0x64, 0x52, 0x2a, 0x1c, 0x17, 0x96, 0x01, 0x85, 0x71, 0xc6, 0x40, 0x55, 0x96,
                0xac, 0x42, 0x57, 0x8d, 0xe9, 0x49, 0xc3, 0xd2, 0x47, 0x54, 0xf6, 0xab, 0x2c, 0x9e,
                0x4f, 0xca, 0x2b, 0xe7
            ]
        );
    }

    fn ed25519_cert() -> (X509, [u8; 32]) {
        let key = PKey::generate(Id::ED25519).unwrap();
        let mut public = [0; 32];
        key.raw_public_key(&mut public).unwrap();
        let mut cert = X509::builder().unwrap();
        let name = X509NameBuilder::new().unwrap().build();
        cert.set_version(2).unwrap();
        cert.set_subject_name(&name).unwrap();
        cert.set_issuer_name(&name).unwrap();
        cert.set_not_before(&Asn1Time::days_from_now(0).unwrap())
            .unwrap();
        cert.set_not_after(&Asn1Time::days_from_now(1).unwrap())
            .unwrap();
        cert.set_pubkey(&key).unwrap();
        let cert = cert.build();
        // SAFETY: both objects are owned for the call. Ed25519 signs
        // without a separate digest, as indicated by the null pointer.
        assert!(unsafe { ffi::X509_sign(cert.as_ptr(), key.as_ptr(), ptr::null()) } > 0);
        (cert, public)
    }

    #[test]
    fn temporary_certificate_requires_the_hmac_and_configured_mldsa() {
        let mut state = Handshake {
            config: Arc::new(RealityConfig::new([0; 32], [0; 8], None).unwrap()),
            status: Status::Initial,
            key: None,
            client_hello: Vec::new(),
            server_hello: Vec::new(),
        };
        let (leaf, public) = ed25519_cert();
        assert_eq!(
            verify_temporary(&state, &leaf),
            Status::Invalid("REALITY authentication key unavailable")
        );
        let key = [0x60; 32];
        state.key = Some(Zeroizing::new(key));
        assert_eq!(verify_temporary(&state, &leaf), Status::Initial);
        let mac = hmac_sha512(&key, &public).unwrap();
        let mut der = leaf.to_der().unwrap();
        let offset = der.len() - mac.len();
        der[offset..].copy_from_slice(&mac);
        let leaf = X509::from_der(&der).unwrap();
        assert_eq!(verify_temporary(&state, &leaf), Status::Authenticated);
        state.config = Arc::new(
            RealityConfig::new(
                [0; 32],
                [0; 8],
                Some(&[0; RealityConfig::MLDSA_PUBLIC_KEY_LEN]),
            )
            .unwrap(),
        );
        assert_eq!(
            verify_temporary(&state, &leaf),
            Status::Invalid("REALITY ML-DSA-65 certificate signature is missing or invalid"),
        );
    }
}
