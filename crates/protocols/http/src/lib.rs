//! HTTP proxy inbound and outbound. The outbound, [`HttpOutbound`], opens
//! `CONNECT` tunnels through a proxy, optionally over TLS; the rest of this
//! page describes the inbound.
//!
//! The inbound serves `CONNECT` tunnels and plain forward proxying of
//! absolute-form requests, over HTTP/1.1 and HTTP/1.0 (no HTTP/2).
//!
//! The first request on each accepted connection is read and authenticated
//! under a handshake deadline, then handed to the engine's [`FlowSink`] as a
//! pending [`StreamOffer`](rivulet_core::offer::StreamOffer):
//!
//! - `CONNECT host:port`: accepting replies `200 Connection established`;
//!   rejecting replies the status mapped from the error kind (for example
//!   502, 504 or 403).
//! - `GET http://host/path` and other absolute-form requests: accepting
//!   forwards the request rewritten to origin-form, without hop-by-hop
//!   fields, and proxies the exchange. Request and response bodies are passed
//!   through unchanged; their framing (`Content-Length`, `chunked`) is
//!   tracked to find where each message ends.
//!
//! # Several requests on one plain connection
//!
//! One accepted flow owns one outbound connection, so a client connection
//! carries several plain requests only while they go to the same place:
//!
//! - One request is in flight at a time. After a request body ends, nothing
//!   more is read from the client until the response has ended; pipelined
//!   requests wait in the socket buffer.
//! - A later request for the **same target** (and, with authentication, the
//!   same user; credentials may be omitted) is rewritten and forwarded on the
//!   same outbound connection.
//! - A later request for a **different target** closes the client connection
//!   once the current response has ended, without forwarding it, so the
//!   client reconnects and the request is routed afresh. This is a deliberate
//!   simplification: a reconnect instead of one connection serving several
//!   outbound flows.
//! - The connection also ends after an exchange whose request or response
//!   asked for `close`, after any HTTP/1.0 request (HTTP/1.0 keep-alive is not
//!   supported), and after a response delimited by the server closing.
//! - A `101 Switching Protocols` answer to an upgrade request (for example
//!   WebSocket) turns the connection into a tunnel in both directions.
//!
//! With users configured, a request without valid
//! `Proxy-Authorization: Basic` credentials is answered with 407.
#![deny(missing_docs)]

mod basic;
mod body;
mod client;
mod forward;
mod head;
mod outbound;
mod outbound_settings;
mod server;
mod settings;

pub use outbound::{HttpOutbound, HttpOutboundFactory};
pub use outbound_settings::OutboundSettings;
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
pub const TYPE_NAME: &str = "http";

/// Validates settings and builds [`HttpInbound`] instances.
#[derive(Clone, Copy, Debug, Default)]
pub struct HttpFactory;

impl SettingsFactory for HttpFactory {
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
            udp: UdpSupport::None,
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

impl InboundFactory for HttpFactory {
    fn build(
        &self,
        settings: &ValidatedSettings,
        ctx: BuildContext,
    ) -> Result<Arc<dyn Inbound>, BuildError> {
        let settings = settings
            .downcast_ref::<Settings>()
            .ok_or("settings were not validated by the http factory")?;
        Ok(Arc::new(HttpInbound::new(settings, &ctx)?))
    }
}

/// An HTTP proxy listener admitting flows into a [`FlowSink`].
#[derive(Debug)]
pub struct HttpInbound {
    listener: Arc<Listener>,
    server: Arc<Server>,
    timeout: Duration,
    cancel: CancellationToken,
}

impl HttpInbound {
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
            server: Arc::new(Server::new(tag, settings.users.clone(), ctx.pool.clone())),
            timeout: settings.handshake_timeout,
            cancel: ctx.cancel.clone(),
        })
    }

    /// The bound listening address, with any port 0 resolved.
    pub fn local_addr(&self) -> SocketAddr {
        self.listener.local_addr()
    }
}

impl Inbound for HttpInbound {
    fn run(&self, sink: Arc<dyn FlowSink>) -> BoxFuture<'_, Result<(), FlowError>> {
        let reporter = sink.clone();
        Box::pin(self.listener.accept_loop_observed(
            &self.cancel,
            move || reporter.socket_failed("http.tcp"),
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
