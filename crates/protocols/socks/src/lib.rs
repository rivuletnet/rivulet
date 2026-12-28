//! SOCKS5 (RFC 1928) inbound and outbound, both with optional
//! username/password authentication (RFC 1929). The outbound is
//! [`SocksOutbound`]; the rest of this page describes the inbound.
//!
//! Each accepted connection is authenticated and its request read under a
//! handshake deadline; the request is then handed to the engine's
//! [`FlowSink`] as a pending offer, and the SOCKS5 reply is sent only when the
//! engine answers it:
//!
//! - `CONNECT` becomes a [`StreamOffer`](rivulet_core::offer::StreamOffer).
//!   Accepting replies success with [`AcceptReply::bound`] as `BND.ADDR`;
//!   rejecting replies the code mapped from the error kind.
//! - `UDP ASSOCIATE` becomes a
//!   [`DatagramOffer`](rivulet_core::offer::DatagramOffer). Accepting binds a
//!   relay socket owned by the inbound and replies its address. The session
//!   ends when the control connection closes; fragmented datagrams are dropped.
//! - `BIND` is answered with "command not supported".
//!
//! [`AcceptReply::bound`]: rivulet_core::offer::AcceptReply::bound
#![deny(missing_docs)]

mod association;
mod client;
mod codec;
mod outbound;
mod outbound_settings;
mod server;
mod settings;
mod udp;

pub use outbound::{SocksOutbound, SocksOutboundFactory};
pub use outbound_settings::{DEFAULT_PORT, OutboundSettings};
pub use server::Server;
pub use settings::{DEFAULT_HANDSHAKE_TIMEOUT, Settings, User};

use rivulet_core::{
    cancel::CancellationToken,
    component::{
        BoxFuture, BuildContext, BuildError, Capabilities, ComponentRef, FlowSink, Handoff,
        Inbound, InboundFactory, SettingsError, SettingsFactory, UdpSupport, ValidatedSettings,
    },
    error::FlowError,
    tag::Tag,
};
use rivulet_transport::Listener;
use std::{io::Error, net::SocketAddr, sync::Arc, time::Duration};

/// Configuration `type` of the inbound and the outbound.
pub const TYPE_NAME: &str = "socks";

/// Validates settings and builds [`SocksInbound`] instances.
#[derive(Clone, Copy, Debug, Default)]
pub struct SocksFactory;

impl SettingsFactory for SocksFactory {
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
            .map_or(0, |s| s.listen.port());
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
            FactValue::Number(s.handshake_timeout.as_millis() as u64),
        )]
    }
    fn references(&self, _: &ValidatedSettings) -> Vec<ComponentRef> {
        Vec::new()
    }
}

impl InboundFactory for SocksFactory {
    fn build(
        &self,
        settings: &ValidatedSettings,
        ctx: BuildContext,
    ) -> Result<Arc<dyn Inbound>, BuildError> {
        let settings = settings
            .downcast_ref::<Settings>()
            .ok_or("settings were not validated by the socks factory")?;
        Ok(Arc::new(SocksInbound::new(settings, &ctx)?))
    }
}

/// A SOCKS5 listener admitting flows into a [`FlowSink`].
#[derive(Debug)]
pub struct SocksInbound {
    listener: Arc<Listener>,
    server: Arc<Server>,
    timeout: Duration,
    cancel: CancellationToken,
}

impl SocksInbound {
    /// Binds the listener, or takes over the one in
    /// [`BuildContext::inherited`] when it serves the same address.
    pub fn new(settings: &Settings, ctx: &BuildContext) -> Result<Self, Error> {
        let listener = Listener::bind_or_inherit(settings.listen, ctx.inherited.as_ref())?;
        let tag = ctx
            .tag
            .clone()
            .unwrap_or_else(|| Tag::new(TYPE_NAME).expect("type name is a valid tag"));
        Ok(Self {
            listener,
            server: Arc::new(
                Server::new(
                    tag,
                    settings.users.clone(),
                    ctx.pool.clone(),
                    ctx.cancel.clone(),
                )
                .with_protection(ctx.direct_udp.clone()),
            ),
            timeout: settings.handshake_timeout,
            cancel: ctx.cancel.clone(),
        })
    }

    /// The bound listening address, with any port 0 resolved.
    pub fn local_addr(&self) -> SocketAddr {
        self.listener.local_addr()
    }
}

impl Inbound for SocksInbound {
    fn run(&self, sink: Arc<dyn FlowSink>) -> BoxFuture<'_, Result<(), FlowError>> {
        let reporter = sink.clone();
        Box::pin(self.listener.accept_loop_observed(
            &self.cancel,
            move || reporter.socket_failed("socks.tcp"),
            move |stream, peer| {
                let deadline = tokio::time::Instant::now() + self.timeout;
                let (server, sink) = (self.server.clone(), sink.clone());
                tokio::spawn(self.cancel.clone().run_until_cancelled_owned(async move {
                    server.serve(stream, peer, deadline, &*sink).await;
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
