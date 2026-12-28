//! The `snell` outbound and its factory.
use crate::{
    conn::Conn,
    pool::{IDLE_TIMEOUT, MAX_IDLE, Pool},
    profile::Profile,
    record::Wire,
    request,
    settings::{Mode, Server, Settings, Version},
    tunnel, udp,
};
use rivulet_core::{
    addr::{DomainName, Target},
    buf::BufPool,
    cancel::CancellationToken,
    component::{
        BoxFuture, BuildContext, BuildError, Capabilities, ComponentRef, Dialer, OutboundFactory,
        SettingsError, SettingsFactory, UdpSupport, ValidatedSettings,
    },
    datagram::DatagramSession,
    error::{FlowError, FlowErrorKind},
    flow::FlowContext,
    stream::Duplex,
};
use std::{fmt, net::SocketAddr, sync::Arc, time::Duration};

/// Time allowed for the server's answer to a UDP request.
pub const UDP_ANSWER_TIMEOUT: Duration = Duration::from_secs(10);

fn capabilities(settings: &Settings) -> Capabilities {
    Capabilities {
        tcp: true,
        udp: UdpSupport::OverStream,
        multiplexed: settings.reuse,
        requires_privilege: false,
    }
}

/// Registers the `snell` outbound type.
#[derive(Debug, Default)]
pub struct SnellFactory;

impl SettingsFactory for SnellFactory {
    fn type_name(&self) -> &'static str {
        "snell"
    }
    fn validate(
        &self,
        settings: &serde_json::Value,
    ) -> Result<ValidatedSettings, Vec<SettingsError>> {
        Ok(Box::new(Settings::from_json(settings)?))
    }
    fn capabilities(&self, settings: &ValidatedSettings) -> Capabilities {
        settings
            .downcast_ref::<Settings>()
            .map(capabilities)
            .unwrap_or(Capabilities {
                tcp: true,
                udp: UdpSupport::OverStream,
                multiplexed: false,
                requires_privilege: false,
            })
    }
    fn references(&self, _: &ValidatedSettings) -> Vec<ComponentRef> {
        Vec::new()
    }
    fn server_name(&self, settings: &ValidatedSettings) -> Option<DomainName> {
        match &settings.downcast_ref::<Settings>()?.server {
            Server::Domain(name) => Some(name.clone()),
            Server::Ip(_) => None,
        }
    }
}

impl OutboundFactory for SnellFactory {
    fn build(
        &self,
        settings: &ValidatedSettings,
        ctx: BuildContext,
    ) -> Result<Arc<dyn Dialer>, BuildError> {
        let settings = settings
            .downcast_ref::<Settings>()
            .ok_or("settings were not validated by the snell factory")?
            .clone();
        Ok(Arc::new(SnellOutbound::new(settings, ctx)))
    }
}

/// The `snell` outbound dialer.
pub struct SnellOutbound {
    server: Target,
    wire: Wire,
    psk: Arc<[u8]>,
    dialer: Arc<dyn Dialer>,
    pool: BufPool,
    pub(crate) reuse: Option<Arc<Pool>>,
    cancel: CancellationToken,
    caps: Capabilities,
}

impl fmt::Debug for SnellOutbound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SnellOutbound")
            .field("server", &self.server)
            .field("wire", &self.wire)
            .field("reuse", &self.reuse)
            .finish_non_exhaustive()
    }
}

impl SnellOutbound {
    /// Builds an outbound from validated settings, connecting through
    /// [`BuildContext::dialer`].
    pub fn new(settings: Settings, ctx: BuildContext) -> Self {
        Self::with_pool(settings, ctx, MAX_IDLE, IDLE_TIMEOUT)
    }

    /// Like [`SnellOutbound::new`] with explicit reuse pool limits.
    pub fn with_pool(
        settings: Settings,
        ctx: BuildContext,
        max_idle: usize,
        idle_timeout: Duration,
    ) -> Self {
        let wire = match settings.version {
            Version::V4 => Wire::Legacy,
            Version::V6(Mode::Default) => {
                Wire::Default(Arc::new(Profile::derive(settings.psk.as_bytes())))
            }
            Version::V6(Mode::Unshaped) => Wire::Unshaped,
            Version::V6(Mode::UnsafeRaw) => Wire::UnsafeRaw,
        };
        let server = match &settings.server {
            Server::Ip(ip) => Target::Socket(SocketAddr::new(*ip, settings.server_port)),
            Server::Domain(name) => Target::Domain(name.clone(), settings.server_port),
        };
        Self {
            server,
            wire,
            psk: Arc::from(settings.psk.as_bytes()),
            dialer: ctx.dialer.clone(),
            pool: ctx.pool.clone(),
            reuse: settings
                .reuse
                .then(|| Pool::new(&ctx.cancel, max_idle, idle_timeout)),
            cancel: ctx.cancel.clone(),
            caps: capabilities(&settings),
        }
    }

    async fn dial(&self, ctx: &FlowContext) -> Result<Conn, FlowError> {
        // The connection's path still goes to the flow; its address stays
        // with the connection for the flows that reuse it.
        let (dial_ctx, dial) = ctx.capturing_path();
        let stream = tokio::select! {
            biased;
            _ = self.cancel.cancelled() => {
                return Err(FlowError::new(FlowErrorKind::Cancelled, "component closed"));
            }
            // A path that was down costs a fraction of a second.
            stream = rivulet_transport::carrier::connect_persistently(
                &self.dialer,
                &dial_ctx,
                std::slice::from_ref(&self.server),
            ) => stream?,
        };
        let path = dial.path.get();
        if let Some(path) = &path {
            ctx.path(path.clone(), false);
        }
        Ok(Conn::new(
            stream,
            self.wire.clone(),
            self.psk.clone(),
            self.pool.clone(),
            path,
        ))
    }

    async fn open_tunnel(&self, ctx: &FlowContext, target: &Target) -> Result<Duplex, FlowError> {
        // The engine's retry after a failed connect never reuses.
        let reuse = self.reuse.as_ref().filter(|_| !ctx.retry);
        let conn = match reuse.and_then(|pool| pool.checkout()) {
            Some(conn) => {
                // The connection carries one flow at a time, so its socket's
                // round trip and counts are this flow's.
                let path = conn.writer.origin.path();
                ctx.reused(path.and_then(|path| path.rtt()));
                if let Some(path) = path {
                    ctx.path(path.clone(), false);
                }
                conn
            }
            None => self.dial(ctx).await?,
        };
        if self.reuse.is_some() {
            ctx.session(conn.writer.origin.facts());
        }
        Ok(tunnel::open(
            conn,
            request::connect(target),
            self.reuse.clone(),
        ))
    }

    async fn open_udp(&self, ctx: &FlowContext) -> Result<DatagramSession, FlowError> {
        let conn = self.dial(ctx).await?;
        tokio::time::timeout(UDP_ANSWER_TIMEOUT, udp::open(conn))
            .await
            .map_err(|e| FlowError::new(FlowErrorKind::Timeout, e))?
    }
}

impl Drop for SnellOutbound {
    fn drop(&mut self) {
        if let Some(pool) = &self.reuse {
            pool.close();
        }
    }
}

impl Dialer for SnellOutbound {
    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }
    fn connect<'a>(
        &'a self,
        ctx: &'a FlowContext,
        target: &'a Target,
    ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        Box::pin(self.open_tunnel(ctx, target))
    }
    fn open_datagrams<'a>(
        &'a self,
        ctx: &'a FlowContext,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        Box::pin(self.open_udp(ctx))
    }
    fn network_changed(&self) {
        if let Some(pool) = &self.reuse {
            pool.clear();
        }
    }
}
