//! Mixed inbound: SOCKS5 and HTTP proxying on one listening port.
//!
//! Each accepted connection is dispatched by its first byte: `0x05` (the
//! SOCKS version) goes to the SOCKS5 handshake, anything else to the HTTP
//! proxy. Both protocols share the configured users and the handshake
//! deadline, which covers waiting for the first byte. Behavior after dispatch
//! is that of [`rivulet_proto_socks`] and [`rivulet_proto_http`].
//!
//! As a composite inbound it may depend on those single-protocol crates; they
//! never depend on it.
#![deny(missing_docs)]

use rivulet_core::{
    cancel::CancellationToken,
    component::{
        BoxFuture, BuildContext, BuildError, Capabilities, ComponentRef, FlowSink, Handoff,
        Inbound, InboundFactory, SettingsError, SettingsFactory, UdpSupport, ValidatedSettings,
    },
    error::FlowError,
    tag::Tag,
};
use rivulet_proto_http as http;
use rivulet_proto_socks as socks;
use rivulet_transport::Listener;
use std::{io::Error, net::SocketAddr, sync::Arc, time::Duration};
use tokio::{net::TcpStream, time::Instant};

/// Configuration `type` of this inbound.
pub const TYPE_NAME: &str = "mixed";

/// First byte of every SOCKS5 greeting.
const SOCKS_VERSION: u8 = 5;

/// Validated mixed inbound settings: the fields of
/// [`socks::Settings`] and [`http::Settings`], which are the same
/// (`listen`, `listen_port`, `users`, `handshake_timeout_ms`), and a value
/// must satisfy both. For example, usernames must be valid for RFC 1929
/// (1 to 255 bytes) and for Basic authentication (no `:`).
#[derive(Clone, Debug)]
pub struct Settings {
    /// The fields as the SOCKS5 handshake uses them.
    pub socks: socks::Settings,
    /// The fields as the HTTP proxy uses them.
    pub http: http::Settings,
}

impl Settings {
    /// Parses and validates the protocol fields of an inbound object (without
    /// `type` and `tag`), reporting every problem found once.
    pub fn from_json(value: &serde_json::Value) -> Result<Self, Vec<SettingsError>> {
        match (
            socks::Settings::from_json(value),
            http::Settings::from_json(value),
        ) {
            (Ok(socks), Ok(http)) => Ok(Self { socks, http }),
            (socks, http) => {
                let mut errors: Vec<SettingsError> = Vec::new();
                for error in socks.err().into_iter().chain(http.err()).flatten() {
                    if !errors
                        .iter()
                        .any(|e| e.path == error.path && e.message == error.message)
                    {
                        errors.push(error);
                    }
                }
                Err(errors)
            }
        }
    }
}

/// Validates settings and builds [`MixedInbound`] instances.
#[derive(Clone, Copy, Debug, Default)]
pub struct MixedFactory;

impl SettingsFactory for MixedFactory {
    fn type_name(&self) -> &'static str {
        TYPE_NAME
    }

    fn validate(
        &self,
        settings: &serde_json::Value,
    ) -> Result<ValidatedSettings, Vec<SettingsError>> {
        Ok(Box::new(Settings::from_json(settings)?))
    }

    fn capabilities(&self, settings: &ValidatedSettings) -> Capabilities {
        let port = settings
            .downcast_ref::<Settings>()
            .map_or(0, |s| s.socks.listen.port());
        Capabilities {
            tcp: true,
            udp: UdpSupport::Native,
            multiplexed: false,
            requires_privilege: (1..1024).contains(&port),
        }
    }

    fn effective_fields(
        &self,
        settings: &ValidatedSettings,
    ) -> Vec<(&'static str, rivulet_core::component::FactValue)> {
        use rivulet_core::component::FactValue;
        let Some(s) = settings.downcast_ref::<Settings>() else {
            return Vec::new();
        };
        vec![(
            "handshake_timeout_ms",
            FactValue::Number(s.socks.handshake_timeout.as_millis() as u64),
        )]
    }
    fn references(&self, _: &ValidatedSettings) -> Vec<ComponentRef> {
        Vec::new()
    }
}

impl InboundFactory for MixedFactory {
    fn build(
        &self,
        settings: &ValidatedSettings,
        ctx: BuildContext,
    ) -> Result<Arc<dyn Inbound>, BuildError> {
        let settings = settings
            .downcast_ref::<Settings>()
            .ok_or("settings were not validated by the mixed factory")?;
        Ok(Arc::new(MixedInbound::new(settings, &ctx)?))
    }
}

/// A listener serving SOCKS5 and HTTP proxy clients on one port.
#[derive(Debug)]
pub struct MixedInbound {
    listener: Arc<Listener>,
    socks: Arc<socks::Server>,
    http: Arc<http::Server>,
    timeout: Duration,
    cancel: CancellationToken,
}

impl MixedInbound {
    /// Binds the listener, or takes over the one in
    /// [`BuildContext::inherited`] when it serves the same address.
    pub fn new(settings: &Settings, ctx: &BuildContext) -> Result<Self, Error> {
        let listener = Listener::bind_or_inherit(settings.socks.listen, ctx.inherited.as_ref())?;
        let tag = ctx
            .tag
            .clone()
            .unwrap_or_else(|| Tag::new(TYPE_NAME).expect("type name is a valid tag"));
        Ok(Self {
            listener,
            socks: Arc::new(
                socks::Server::new(
                    tag.clone(),
                    settings.socks.users.clone(),
                    ctx.pool.clone(),
                    ctx.cancel.clone(),
                )
                .with_protection(ctx.direct_udp.clone()),
            ),
            http: Arc::new(http::Server::new(
                tag,
                settings.http.users.clone(),
                ctx.pool.clone(),
            )),
            timeout: settings.socks.handshake_timeout,
            cancel: ctx.cancel.clone(),
        })
    }

    /// The bound listening address, with any port 0 resolved.
    pub fn local_addr(&self) -> SocketAddr {
        self.listener.local_addr()
    }
}

/// Waits for the first byte without consuming it and hands the connection to
/// the protocol it announces.
async fn dispatch(
    socks: &socks::Server,
    http: &http::Server,
    stream: TcpStream,
    peer: SocketAddr,
    deadline: Instant,
    sink: &dyn FlowSink,
) {
    let mut first = [0; 1];
    match tokio::time::timeout_at(deadline, stream.peek(&mut first)).await {
        Ok(Ok(1)) if first[0] == SOCKS_VERSION => socks.serve(stream, peer, deadline, sink).await,
        Ok(Ok(1)) => http.serve(stream, peer, deadline, sink).await,
        _ => {}
    }
}

impl Inbound for MixedInbound {
    fn run(&self, sink: Arc<dyn FlowSink>) -> BoxFuture<'_, Result<(), FlowError>> {
        let reporter = sink.clone();
        Box::pin(self.listener.accept_loop_observed(
            &self.cancel,
            move || reporter.socket_failed("mixed.tcp"),
            move |stream, peer| {
                let deadline = Instant::now() + self.timeout;
                let (socks, http, sink) = (self.socks.clone(), self.http.clone(), sink.clone());
                tokio::spawn(self.cancel.clone().run_until_cancelled_owned(async move {
                    dispatch(&socks, &http, stream, peer, deadline, &*sink).await;
                }));
            },
        ))
    }

    fn handoff(&self) -> Option<Handoff> {
        Some(self.listener.clone())
    }

    fn local_addrs(&self) -> Vec<SocketAddr> {
        vec![self.listener.local_addr()]
    }

    fn stop_listening(&self) {
        self.listener.close();
    }
}
