//! The `anytls` outbound: carriers from the shared transport layer (dial
//! and TLS with the Chrome profile), the authentication and settings of new
//! sessions, serial reuse of idle sessions and the padding scheme the
//! server hands out.
use crate::{
    padding::Scheme,
    pool::Pool,
    session::{Owner, Session, Start},
    settings::Settings,
};
use rivulet_core::{
    addr::{DomainName, Target},
    buf::BufPool,
    cancel::CancellationToken,
    component::{
        BoxFuture, BuildContext, BuildError, Capabilities, ComponentRef, Dialer, FileRef,
        OutboundFactory, SettingsError, SettingsFactory, UdpSupport, ValidatedSettings,
    },
    datagram::DatagramSession,
    error::{FlowError, FlowErrorKind},
    flow::FlowContext,
    stream::Duplex,
    tag::Tag,
};
use rivulet_tls::crypto;
use rivulet_transport::{
    carrier::{self, Assembly, CarrierConnector, Host},
    settings::tls::valid_pem,
    uot,
};
use std::{
    collections::HashMap,
    fmt,
    sync::{
        Arc, Mutex, Once, Weak,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::time::interval_at;

/// ALPN offered over TLS: Chrome's. AnyTLS itself ignores it.
const ALPN: &[&[u8]] = &[b"h2", b"http/1.1"];

const CAPABILITIES: Capabilities = Capabilities {
    tcp: true,
    udp: UdpSupport::OverStream,
    multiplexed: true,
    requires_privilege: false,
};

/// Padding schemes servers handed out, per server, shared by every
/// instance of one factory so they survive reloads.
type Schemes = Arc<Mutex<HashMap<String, Arc<Scheme>>>>;

/// Registers the `anytls` outbound type.
#[derive(Debug, Clone, Default)]
pub struct AnyTlsFactory {
    schemes: Schemes,
}

impl AnyTlsFactory {
    /// A factory with an empty cache of the padding schemes servers sent.
    pub fn new() -> Self {
        Self::default()
    }
}

impl SettingsFactory for AnyTlsFactory {
    fn type_name(&self) -> &'static str {
        "anytls"
    }
    fn validate(
        &self,
        settings: &serde_json::Value,
    ) -> Result<ValidatedSettings, Vec<SettingsError>> {
        Ok(Box::new(Settings::from_json(settings)?))
    }
    fn capabilities(&self, _: &ValidatedSettings) -> Capabilities {
        CAPABILITIES
    }
    fn references(&self, _: &ValidatedSettings) -> Vec<ComponentRef> {
        Vec::new()
    }
    fn effective_fields(
        &self,
        settings: &ValidatedSettings,
    ) -> Vec<(&'static str, rivulet_core::component::FactValue)> {
        use rivulet_core::component::FactValue;
        let Some(s) = settings.downcast_ref::<Settings>() else {
            return Vec::new();
        };
        let port = s.server.port;
        vec![("server_port", FactValue::Number(port.into()))]
    }
    fn server_name(&self, settings: &ValidatedSettings) -> Option<DomainName> {
        match &settings.downcast_ref::<Settings>()?.server.host {
            Host::Domain(name) => Some(name.clone()),
            Host::Ip(_) => None,
        }
    }
    /// Accepts `tls.certificate_path` only when it holds PEM certificates.
    fn check_file(&self, _: &ValidatedSettings, _: &FileRef, content: &[u8]) -> Result<(), String> {
        if valid_pem(content) {
            Ok(())
        } else {
            Err("invalid PEM certificate".into())
        }
    }
    /// `tls.certificate_path`, as configured.
    fn files(&self, settings: &ValidatedSettings) -> Vec<FileRef> {
        settings
            .downcast_ref::<Settings>()
            .and_then(|s| s.tls.file("/tls"))
            .into_iter()
            .collect()
    }
}

impl OutboundFactory for AnyTlsFactory {
    fn build(
        &self,
        settings: &ValidatedSettings,
        ctx: BuildContext,
    ) -> Result<Arc<dyn Dialer>, BuildError> {
        let settings = settings
            .downcast_ref::<Settings>()
            .ok_or("settings were not validated by the anytls factory")?
            .clone();
        Ok(Arc::new(AnyTlsOutbound::new(
            settings,
            ctx,
            self.schemes.clone(),
        )?))
    }
}

/// Everything sessions need; sessions hold it weakly.
struct Core {
    settings: Settings,
    connector: Arc<dyn CarrierConnector>,
    buf: BufPool,
    tag: Tag,
    password: [u8; crypto::SHA256_LEN],
    /// The `client=` value; `None` sends it empty.
    client: Option<String>,
    schemes: Schemes,
    scheme_key: String,
    next_seq: AtomicU64,
    pool: Pool,
}

impl fmt::Debug for Core {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Core")
            .field("server", &self.settings.server)
            .finish_non_exhaustive()
    }
}

impl Owner for Core {
    fn update_scheme(&self, scheme: Scheme) {
        tracing::debug!(md5 = scheme.md5(), "AnyTLS server sent a padding scheme");
        self.schemes
            .lock()
            .unwrap()
            .insert(self.scheme_key.clone(), Arc::new(scheme));
    }
    fn idle(&self, session: Arc<Session>) {
        self.pool.checkin(session);
    }
}

impl Core {
    fn scheme(&self) -> Arc<Scheme> {
        self.schemes
            .lock()
            .unwrap()
            .get(&self.scheme_key)
            .cloned()
            .unwrap_or_else(|| Arc::new(Scheme::default_scheme()))
    }

    /// Dials, completes TLS and starts a session; the authentication is
    /// queued as the session's first write.
    async fn connect_session(
        self: &Arc<Self>,
        ctx: &FlowContext,
    ) -> Result<Arc<Session>, FlowError> {
        let began = tokio::time::Instant::now();
        let mut flow = self.settings.server.flow(self.tag.clone());
        flow.latency_probe = ctx.latency_probe;
        flow.retain_session = ctx.retain_session;
        let (flow, dial) = flow.capturing_path();
        let tls = self.connector.connect(&flow).await?.stream;
        let path = dial.path.get();
        let scheme = self.scheme();
        let padding = scheme.padding0().min(u16::MAX as usize);
        let mut auth = self.buf.allocate(0, 34 + padding, 0);
        auth.append(&self.password);
        auth.append(&(padding as u16).to_be_bytes());
        auth.append_zeroed(padding);
        // Keys in sorted order and `client=` even when empty, as sing-box
        // sends them.
        let text = format!(
            "client={}\npadding-md5={}\nv=2",
            self.client.as_deref().unwrap_or(""),
            scheme.md5()
        );
        let mut settings = Vec::with_capacity(crate::frame::HEADER_LEN + text.len());
        crate::frame::push(
            &mut settings,
            crate::frame::Cmd::Settings,
            0,
            text.as_bytes(),
        );
        let owner: Weak<dyn Owner> = Arc::downgrade(self) as Weak<dyn Owner>;
        let session = Session::start(Start {
            seq: self.next_seq.fetch_add(1, Ordering::Relaxed),
            path,
            connect_time: began.elapsed(),
            tls,
            auth,
            settings,
            scheme,
            pool: self.buf.clone(),
            owner,
        });
        self.pool.register(&session);
        Ok(session)
    }

    /// Opens a stream on an idle session, or on a new one; `fresh` (the
    /// engine's retry after a failed connect) always takes a new one.
    async fn open(
        self: &Arc<Self>,
        target: &Target,
        ctx: &FlowContext,
    ) -> Result<Duplex, FlowError> {
        // A reused session can turn out to be closed; then take another.
        while !ctx.retry
            && let Some(session) = self.pool.checkout()
        {
            if let Ok(stream) = session.open(target) {
                let path = session.path();
                ctx.reused(path.as_ref().and_then(|path| path.rtt()));
                ctx.session(session.facts());
                if let Some(path) = path {
                    ctx.path(path, true);
                }
                return Ok(stream);
            }
        }
        let session = self.connect_session(ctx).await?;
        if !ctx.retain_session && self.pool.options().min_idle == 0 {
            // Only retire a newly dialed session, never one borrowed from traffic.
            session.retire();
        }
        let stream = session.open(target)?;
        ctx.session(session.facts());
        if let Some(path) = session.path() {
            // The session dialed on its own context, so the flow saw no
            // connect: the socket's round trip stands in for it.
            if let Some(rtt) = path.rtt() {
                ctx.node_rtt(rtt);
            }
            ctx.path(path, true);
        }
        Ok(stream)
    }
}

/// The `anytls` outbound dialer.
pub struct AnyTlsOutbound {
    core: Arc<Core>,
    cancel: CancellationToken,
    checker: Once,
}

impl fmt::Debug for AnyTlsOutbound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AnyTlsOutbound")
            .field("core", &self.core)
            .finish_non_exhaustive()
    }
}

impl AnyTlsOutbound {
    fn new(settings: Settings, ctx: BuildContext, schemes: Schemes) -> Result<Self, BuildError> {
        let extra_ca = settings
            .tls
            .certificates(ctx.base_dir.as_deref(), "tls.certificate_path")?;
        let connector = carrier::assemble(
            Assembly {
                server: settings.server.clone(),
                tls: Some(&settings.tls),
                extra_ca: extra_ca.as_deref(),
                alpn: ALPN,
                transport: None,
            },
            &ctx,
        )?;
        // Empty unless configured, as sing-box and mihomo send it.
        let client = settings.client_metadata.clone().filter(|c| !c.is_empty());
        // The server decides the scheme; keyed by what reaches one server.
        let scheme_key = format!(
            "{}:{} {} {}",
            settings.server.host_text(),
            settings.server.port,
            settings.tls.server_name.as_deref().unwrap_or(""),
            crypto::sha256(&[settings.password.as_bytes()])
                .iter()
                .take(4)
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        );
        let core = Arc::new(Core {
            connector,
            buf: ctx.pool.clone(),
            tag: ctx
                .tag
                .clone()
                .unwrap_or_else(|| Tag::new("anytls").expect("valid tag")),
            password: crypto::sha256(&[settings.password.as_bytes()]),
            client,
            schemes,
            scheme_key,
            next_seq: AtomicU64::new(1),
            pool: Pool::new(settings.idle),
            settings,
        });
        Ok(Self {
            core,
            cancel: ctx.cancel.clone(),
            checker: Once::new(),
        })
    }

    /// Closes the idle sessions and keeps the sessions in use from being
    /// reused, so new streams use new connections (for example after the
    /// network changed). Streams in progress are not interrupted.
    pub fn invalidate(&self) {
        self.core.pool.invalidate();
    }

    // The idle check starts with the first stream because construction may
    // happen outside a runtime.
    fn ensure_checker(&self) {
        self.checker.call_once(|| {
            let core = Arc::downgrade(&self.core);
            let cancel = self.cancel.clone();
            let period = self.core.pool.options().check_interval;
            tokio::spawn(async move {
                let mut ticks = interval_at(tokio::time::Instant::now() + period, period);
                ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                loop {
                    tokio::select! {
                        _ = cancel.cancelled() => {
                            if let Some(core) = core.upgrade() {
                                core.pool.close();
                            }
                            return;
                        }
                        _ = ticks.tick() => {}
                    }
                    let Some(core) = core.upgrade() else { return };
                    core.pool.check();
                }
            });
        });
    }

    async fn open(&self, target: &Target, ctx: &FlowContext) -> Result<Duplex, FlowError> {
        if self.cancel.is_cancelled() {
            return Err(FlowError::new(FlowErrorKind::Cancelled, "component closed"));
        }
        if ctx.retain_session || self.core.pool.options().min_idle > 0 {
            self.ensure_checker();
        }
        tokio::select! {
            biased;
            _ = self.cancel.cancelled() => {
                Err(FlowError::new(FlowErrorKind::Cancelled, "component closed"))
            }
            result = self.core.open(target, ctx) => result,
        }
    }

    #[cfg(test)]
    pub(crate) fn for_tests(
        settings: Settings,
        ctx: BuildContext,
        factory: &AnyTlsFactory,
    ) -> Self {
        Self::new(settings, ctx, factory.schemes.clone()).expect("valid settings")
    }

    #[cfg(test)]
    pub(crate) fn pool(&self) -> &Pool {
        &self.core.pool
    }
}

impl Drop for AnyTlsOutbound {
    fn drop(&mut self) {
        self.core.pool.close();
    }
}

impl Dialer for AnyTlsOutbound {
    fn capabilities(&self) -> &Capabilities {
        &CAPABILITIES
    }
    fn connect<'a>(
        &'a self,
        ctx: &'a FlowContext,
        target: &'a Target,
    ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        Box::pin(self.open(target, ctx))
    }
    fn open_datagrams<'a>(
        &'a self,
        ctx: &'a FlowContext,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        Box::pin(async move {
            // UDP over TCP version 2, the only one AnyTLS servers know.
            let stream = self.open(&uot::target(2), ctx).await?;
            Ok(uot::session(stream, 2, self.core.buf.clone()))
        })
    }
    /// After a network change or a wake, sessions on the old path are not
    /// reused.
    fn network_changed(&self) {
        self.invalidate();
    }
}
