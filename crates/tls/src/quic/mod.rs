//! BoringSSL TLS 1.3 client state and packet protection for QUIC v1.
//! The transport supplies CRYPTO frames and transports TLS output at their given levels.
mod packet;

pub use packet::{
    HeaderKey, PacketKey, SAMPLE_LEN, TAG_LEN, TrafficSecret, initial_secrets, valid_retry,
};

use crate::{
    ChromeProfile, ClientContext, Error, RootStore, ServerName, blocked_certificate, blocked_index,
    blocklist, certificates, configure_peer_name, encode_alpn, verify_chain,
};
use boring::{
    error::ErrorStack,
    ex_data::Index,
    ssl::{Ssl, SslRef, SslSession, SslSessionCacheMode, SslVerifyMode},
};
use boring_sys as ffi;
use foreign_types::ForeignTypeRef;
use std::{
    collections::VecDeque,
    ffi::c_int,
    fmt, ptr,
    sync::{Arc, Mutex, OnceLock},
};

/// The TLS encryption levels used to carry QUIC CRYPTO data and secrets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub enum Level {
    /// Initial packets, with secrets derived from the connection ID.
    Initial = 0,
    /// Client early data.
    Early = 1,
    /// Handshake packets.
    Handshake = 2,
    /// 1-RTT application packets (including post-handshake TLS messages).
    Application = 3,
}

#[derive(Default)]
struct Secrets {
    read: [Option<TrafficSecret>; 4],
    write: [Option<TrafficSecret>; 4],
}

struct State {
    origin: Origin,
    output: VecDeque<(usize, Vec<u8>)>,
    secrets: Secrets,
    alert: Option<u8>,
}

fn state_index() -> Index<Ssl, Mutex<State>> {
    static INDEX: OnceLock<Index<Ssl, Mutex<State>>> = OnceLock::new();
    *INDEX.get_or_init(|| Ssl::new_ex_index().expect("QUIC TLS ex_data index"))
}

fn state(ssl: &SslRef) -> Option<&Mutex<State>> {
    ssl.ex_data(state_index())
}

fn set_secret(
    state: Option<&Mutex<State>>,
    level: ffi::ssl_encryption_level_t,
    secret: Option<TrafficSecret>,
    write: bool,
) -> c_int {
    let Some(mut state) = state.and_then(|state| state.lock().ok()) else {
        return 0;
    };
    let directions = if write {
        &mut state.secrets.write
    } else {
        &mut state.secrets.read
    };
    let Some((slot, secret)) = directions.get_mut(level.0 as usize).zip(secret) else {
        return 0;
    };
    *slot = Some(secret);
    1
}

unsafe extern "C" fn set_read_secret(
    ssl: *mut ffi::SSL,
    level: ffi::ssl_encryption_level_t,
    cipher: *const ffi::SSL_CIPHER,
    data: *const u8,
    len: usize,
) -> c_int {
    // SAFETY: BoringSSL supplies the live handle, cipher and secret slice for this callback.
    unsafe {
        let secret = TrafficSecret::new(
            ffi::SSL_CIPHER_get_protocol_id(cipher),
            std::slice::from_raw_parts(data, len),
        );
        set_secret(state(SslRef::from_ptr(ssl)), level, secret, false)
    }
}

unsafe extern "C" fn set_write_secret(
    ssl: *mut ffi::SSL,
    level: ffi::ssl_encryption_level_t,
    cipher: *const ffi::SSL_CIPHER,
    data: *const u8,
    len: usize,
) -> c_int {
    // SAFETY: BoringSSL supplies the live handle, cipher and secret slice for this callback.
    unsafe {
        let secret = TrafficSecret::new(
            ffi::SSL_CIPHER_get_protocol_id(cipher),
            std::slice::from_raw_parts(data, len),
        );
        set_secret(state(SslRef::from_ptr(ssl)), level, secret, true)
    }
}

unsafe extern "C" fn add_handshake_data(
    ssl: *mut ffi::SSL,
    level: ffi::ssl_encryption_level_t,
    data: *const u8,
    len: usize,
) -> c_int {
    // SAFETY: the handle and message bytes are valid for the callback.
    let (state, data) = unsafe {
        (
            state(SslRef::from_ptr(ssl)),
            std::slice::from_raw_parts(data, len),
        )
    };
    let Some(mut state) = state.and_then(|state| state.lock().ok()) else {
        return 0;
    };
    let level = level.0 as usize;
    match state.output.back_mut() {
        Some((previous, bytes)) if *previous == level => bytes.extend_from_slice(data),
        _ => state.output.push_back((level, data.to_vec())),
    }
    1
}

unsafe extern "C" fn flush_flight(_: *mut ffi::SSL) -> c_int {
    // The transport drains the output on return from the library.
    1
}

unsafe extern "C" fn send_alert(
    ssl: *mut ffi::SSL,
    _: ffi::ssl_encryption_level_t,
    alert: u8,
) -> c_int {
    // SAFETY: BoringSSL calls this with its live handle and configured ex_data.
    let slot = unsafe { state(SslRef::from_ptr(ssl)) };
    if let Some(mut state) = slot.and_then(|state| state.lock().ok()) {
        state.alert = Some(alert);
    }
    1
}

static METHOD: ffi::SSL_QUIC_METHOD = ffi::SSL_QUIC_METHOD {
    set_read_secret: Some(set_read_secret),
    set_write_secret: Some(set_write_secret),
    add_handshake_data: Some(add_handshake_data),
    flush_flight: Some(flush_flight),
    send_alert: Some(send_alert),
};

#[derive(Debug, Clone, PartialEq, Eq)]
struct Origin {
    name: String,
    port: u16,
}

impl Origin {
    fn new(name: &ServerName, port: u16) -> Self {
        let name = match name {
            ServerName::Dns(name) => name.trim_end_matches('.').to_ascii_lowercase(),
            ServerName::Ip(ip) => ip.to_string(),
        };
        Self { name, port }
    }
}

struct Ticket {
    session: SslSession,
    peer_parameters: Vec<u8>,
}

type Tickets = Mutex<VecDeque<(Origin, Ticket)>>;
const MAX_CACHED_ORIGINS: usize = 32;

/// Configures QUIC TLS trust, ALPN and optional early data.
#[derive(Debug)]
pub struct ClientBuilder {
    profile: &'static ChromeProfile,
    roots: RootStore,
    extra: Vec<boring::x509::X509>,
    alpn: Vec<Vec<u8>>,
    early_data: bool,
    verify_peer: bool,
}

impl ClientBuilder {
    /// Replaces the Chrome roots.
    pub fn root_store(mut self, roots: RootStore) -> Self {
        self.roots = roots;
        self
    }

    /// Adds trusted PEM certificates on top of the configured roots.
    pub fn add_ca_pem(mut self, pem: &[u8]) -> Result<Self, Error> {
        self.extra.extend(certificates(pem)?);
        Ok(self)
    }

    /// Replaces the default `h3` ALPN list.
    pub fn alpn(mut self, protocols: &[&[u8]]) -> Self {
        self.alpn = protocols.iter().map(|p| p.to_vec()).collect();
        self
    }

    /// Permits callers to explicitly use replayable early data. Disabled by default.
    /// Ordinary connections still resume without sending early application data.
    pub fn enable_early_data(mut self, enabled: bool) -> Self {
        self.early_data = enabled;
        self
    }

    /// Disables certificate verification for a protocol's explicit insecure option.
    pub fn danger_accept_invalid_certs(mut self) -> Self {
        self.verify_peer = false;
        self
    }

    /// Builds a reusable client configuration and ticket cache.
    pub fn build(self) -> Result<ClientConfig, Error> {
        if self.alpn.is_empty() {
            return Err(Error::Configuration("QUIC requires ALPN".into()));
        }
        let alpn = encode_alpn(&self.alpn)?;
        let tickets = Arc::<Tickets>::default();
        let cache = tickets.clone();
        let trust = self.verify_peer.then_some((self.roots, self.extra));
        let context = ClientContext::new(trust, move |ctx| {
            self.profile.configure_quic(ctx)?;
            ctx.set_alpn_protos(&alpn)?;
            if self.verify_peer {
                ctx.set_verify(SslVerifyMode::PEER);
                ctx.set_cert_verify_callback(|store| verify_chain(store, blocklist::SPKIS));
            } else {
                ctx.set_verify(SslVerifyMode::NONE);
            }
            ctx.set_session_cache_mode(
                SslSessionCacheMode::CLIENT | SslSessionCacheMode::NO_INTERNAL,
            );
            ctx.set_new_session_callback(move |ssl, session| {
                let origin = ssl
                    .ex_data(state_index())
                    .and_then(|state| state.lock().ok())
                    .map(|state| state.origin.clone());
                if let Some((origin, parameters)) = origin.zip(peer_parameters(ssl))
                    && let Ok(mut tickets) = cache.lock()
                {
                    tickets.retain(|(key, _)| *key != origin);
                    if tickets.len() == MAX_CACHED_ORIGINS {
                        tickets.pop_front();
                    }
                    tickets.push_back((
                        origin,
                        Ticket {
                            session,
                            peer_parameters: parameters.to_vec(),
                        },
                    ));
                }
            });
            Ok(())
        })?;
        Ok(ClientConfig {
            context,
            profile: self.profile,
            tickets,
            early_data: self.early_data,
            offer_h3: self.alpn.iter().any(|p| p == b"h3"),
        })
    }
}

/// A TLS 1.3 configuration for QUIC with private, origin-scoped tickets.
#[derive(Clone)]
pub struct ClientConfig {
    context: ClientContext,
    profile: &'static ChromeProfile,
    tickets: Arc<Tickets>,
    offer_h3: bool,
    early_data: bool,
}

impl fmt::Debug for ClientConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QuicClientConfig")
            .field("profile", &self.profile.upstream_tag())
            .field("early_data", &self.early_data)
            .finish_non_exhaustive()
    }
}

impl ClientConfig {
    /// Starts a verified QUIC client with the Chrome profile and `h3` ALPN.
    pub fn builder(profile: &'static ChromeProfile) -> ClientBuilder {
        ClientBuilder {
            profile,
            roots: RootStore::chrome(profile),
            extra: Vec::new(),
            alpn: vec![b"h3".to_vec()],
            early_data: false,
            verify_peer: true,
        }
    }

    /// Creates a TLS session and generates its initial ClientHello. The
    /// server name and port scope session tickets. QUIC encodes its own parameters.
    pub fn start(
        &self,
        name: &ServerName,
        port: u16,
        parameters: &[u8],
    ) -> Result<ClientSession, Error> {
        let mut ssl = Ssl::new(self.context.get()?)?;
        configure_peer_name(&mut ssl, name)?;
        ssl.set_ex_data(blocked_index(), Mutex::new(None));
        let origin = Origin::new(name, port);
        let ticket = self.tickets.lock().ok().and_then(|mut cache| {
            let index = cache.iter().position(|(key, _)| *key == origin)?;
            cache.remove(index).map(|(_, ticket)| ticket)
        });
        ssl.set_ex_data(
            state_index(),
            Mutex::new(State {
                origin,
                output: VecDeque::new(),
                secrets: Secrets::default(),
                alert: None,
            }),
        );
        self.profile
            .configure_hello(&mut ssl, self.offer_h3.then_some(b"h3"))?;
        let ptr = ssl.as_ptr();
        // SAFETY: `ssl` is live and exclusively configured. METHOD is static.
        // BoringSSL copies the transport parameters and retains a reference
        // to a ticket from the same context, identity and port.
        unsafe {
            ffi::SSL_set_connect_state(ptr);
            if ffi::SSL_set_quic_method(ptr, &METHOD) != 1
                || ffi::SSL_set_quic_transport_params(ptr, parameters.as_ptr(), parameters.len())
                    != 1
            {
                return Err(ErrorStack::get().into());
            }
            if let Some(ticket) = &ticket {
                ssl.set_session(&ticket.session)?;
                ffi::SSL_set_early_data_enabled(ptr, c_int::from(self.early_data));
            }
        }
        let mut session = ClientSession {
            ssl,
            remembered: ticket.map(|t| t.peer_parameters),
        };
        session.drive().map_err(|e| Error::Handshake(e.reason))?;
        Ok(session)
    }
}

fn peer_parameters(ssl: &SslRef) -> Option<&[u8]> {
    let mut params = ptr::null();
    let mut len = 0;
    // SAFETY: BoringSSL returns a borrowed buffer tied to the SSL lifetime.
    unsafe {
        ffi::SSL_get_peer_quic_transport_params(ssl.as_ptr(), &mut params, &mut len);
        (len != 0).then(|| std::slice::from_raw_parts(params, len))
    }
}

/// A QUIC TLS failure with its TLS alert and diagnostics.
#[derive(Debug, thiserror::Error)]
#[error("QUIC TLS alert {alert}: {reason}")]
pub struct HandshakeError {
    /// TLS alert to translate into a QUIC CRYPTO_ERROR.
    pub alert: u8,
    /// A certificate or TLS diagnostic without traffic secrets.
    pub reason: String,
}

/// TLS state for one QUIC client connection.
pub struct ClientSession {
    ssl: Ssl,
    remembered: Option<Vec<u8>>,
}

impl fmt::Debug for ClientSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QuicClientSession").finish_non_exhaustive()
    }
}

impl ClientSession {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.ssl
            .ex_data(state_index())
            .expect("QUIC state")
            .lock()
            .expect("QUIC callback state")
    }

    /// The current peer parameters from EncryptedExtensions, if received.
    pub fn peer_parameters(&self) -> Option<&[u8]> {
        peer_parameters(&self.ssl)
    }

    /// The previous connection's parameters paired with its early data ticket.
    pub fn remembered_parameters(&self) -> Option<&[u8]> {
        self.remembered.as_deref()
    }

    /// Selected ALPN, after receiving EncryptedExtensions.
    pub fn alpn(&self) -> Option<&[u8]> {
        self.ssl.selected_alpn_protocol()
    }

    /// Whether the peer resumed the TLS session.
    pub fn resumed(&self) -> bool {
        self.ssl.session_reused()
    }

    /// Whether the TLS handshake is still running, including during 0-RTT.
    pub fn is_handshaking(&self) -> bool {
        // SAFETY: the SSL lives at least as long as the shared borrow.
        unsafe { ffi::SSL_in_init(self.ssl.as_ptr()) != 0 }
    }

    /// Whether the server accepted early data.
    pub fn early_data_accepted(&self) -> bool {
        // SAFETY: the SSL lives at least as long as the shared borrow.
        unsafe { ffi::SSL_early_data_accepted(self.ssl.as_ptr()) != 0 }
    }

    /// Verified peer certificate chain in DER.
    pub fn peer_identity(&self) -> Option<Vec<Vec<u8>>> {
        self.ssl
            .peer_cert_chain()?
            .iter()
            .map(|cert| cert.to_der().ok())
            .collect()
    }

    /// Derives the early packet and header keys when a ticket and parameters exist.
    pub fn early_keys(&self) -> Option<(PacketKey, HeaderKey)> {
        self.remembered.as_ref()?;
        self.state().secrets.write[Level::Early as usize]
            .as_ref()
            .map(TrafficSecret::keys)
    }

    /// Takes the local (write) and remote (read) secrets, when both are installed.
    pub fn take_secrets(&mut self, level: Level) -> Option<(TrafficSecret, TrafficSecret)> {
        let mut state = self.state();
        let i = level as usize;
        if state.secrets.read[i].is_some() && state.secrets.write[i].is_some() {
            Some((
                state.secrets.write[i].take()?,
                state.secrets.read[i].take()?,
            ))
        } else {
            None
        }
    }

    /// Appends TLS handshake output for this encryption level.
    pub fn write_handshake(&mut self, level: Level, output: &mut Vec<u8>) {
        let mut state = self.state();
        while state
            .output
            .front()
            .is_some_and(|(level_index, _)| *level_index == level as usize)
        {
            let (_, bytes) = state.output.pop_front().expect("front was present");
            output.extend(bytes);
        }
    }

    /// Feeds ordered CRYPTO bytes at the TLS library's currently expected level.
    pub fn read_handshake(&mut self, input: &[u8]) -> Result<(), HandshakeError> {
        let ptr = self.ssl.as_ptr();
        // SAFETY: the SSL is live and uniquely used here. This input slice is
        // valid for the call, which copies it.
        let accepted = unsafe {
            ffi::SSL_provide_quic_data(
                ptr,
                ffi::SSL_quic_read_level(ptr),
                input.as_ptr(),
                input.len(),
            )
        };
        if accepted != 1 {
            return Err(self.error(ErrorStack::get()));
        }
        self.drive()
    }

    fn drive(&mut self) -> Result<(), HandshakeError> {
        let ptr = self.ssl.as_ptr();
        loop {
            // SAFETY: the live SSL is uniquely driven here. The callbacks
            // take their own short ex_data borrows.
            let result = unsafe {
                if ffi::SSL_in_init(ptr) != 0 {
                    ffi::SSL_do_handshake(ptr)
                } else {
                    ffi::SSL_process_quic_post_handshake(ptr)
                }
            };
            if result == 1 {
                return Ok(());
            }
            // SAFETY: this is the immediate result of the operation above on the same SSL.
            let code = unsafe { ffi::SSL_get_error(ptr, result) };
            match code {
                ffi::SSL_ERROR_WANT_READ => return Ok(()),
                ffi::SSL_ERROR_EARLY_DATA_REJECTED => {
                    // SAFETY: BoringSSL permits reset only in this state;
                    // Quinn then sees rejection and discards its 0-RTT data.
                    unsafe { ffi::SSL_reset_early_data_reject(ptr) };
                }
                _ => return Err(self.error(ErrorStack::get())),
            }
        }
    }

    fn error(&self, stack: ErrorStack) -> HandshakeError {
        let alert = self.state().alert.unwrap_or(80);
        let reason = blocked_certificate(&self.ssl).unwrap_or_else(|| stack.to_string());
        HandshakeError { alert, reason }
    }

    /// Exports TLS keying material with an explicit exporter context.
    pub fn export(
        &self,
        output: &mut [u8],
        label: &[u8],
        context: &[u8],
    ) -> Result<(), ErrorStack> {
        // SAFETY: the SSL and all input slices remain live for the call.
        // The exclusive output buffer is valid for its full length.
        let ok = unsafe {
            ffi::SSL_export_keying_material(
                self.ssl.as_ptr(),
                output.as_mut_ptr(),
                output.len(),
                label.as_ptr().cast(),
                label.len(),
                context.as_ptr(),
                context.len(),
                1,
            )
        };
        if ok == 1 {
            Ok(())
        } else {
            Err(ErrorStack::get())
        }
    }
}
