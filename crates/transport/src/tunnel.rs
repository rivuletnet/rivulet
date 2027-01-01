//! Certificate-verified CONNECT sessions over HTTP/2 or HTTP/3.
//! Protocols own the authorization headers, response policy and pool leases.
use crate::{
    cancelled,
    carrier::{self, Assembly, CarrierConnector, Server},
    http2, http3,
    pool::SessionState,
    quic,
    settings::Tls,
};
use base64ct::{Base64, Encoding};
use bytes::{Bytes, BytesMut};
use h3::proto::varint::VarInt;
use http::{HeaderMap, HeaderValue, Response, uri::Authority};
use rivulet_core::{
    buf::BufPool,
    cancel::CancellationToken,
    component::{BuildContext, BuildError, ResolveStrategy, Resolver},
    error::{FlowError, FlowErrorKind},
    flow::FlowContext,
    path::PathSource,
    stream::Duplex,
    tag::Tag,
};
use rivulet_tls::ServerName;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::watch;
use zeroize::Zeroizing;

pub(crate) fn protocol(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> FlowError {
    FlowError::new(FlowErrorKind::Protocol, error)
}

/// Builds a sensitive Basic value from validated credentials. The protocol
/// selects Authorization or Proxy-Authorization.
pub fn basic(username: &str, password: &str) -> HeaderValue {
    let raw = Zeroizing::new(format!("{username}:{password}"));
    let encoded = Zeroizing::new(Base64::encode_string(raw.as_bytes()));
    let mut value = Zeroizing::new(String::from("Basic "));
    value.push_str(&encoded);
    let mut header = HeaderValue::from_bytes(value.as_bytes()).expect("base64 is HTTP-safe");
    header.set_sensitive(true);
    header
}

/// The endpoint, certificate policy and lifetime shared by a node's sessions.
pub struct Connector {
    dial: Dial,
    ip: bool,
    buffers: BufPool,
    cancel: CancellationToken,
}
enum Dial {
    H2 {
        carrier: Arc<dyn CarrierConnector>,
        flow: Box<FlowContext>,
    },
    H3 {
        client: Box<quic::Client>,
        server: Server,
        name: ServerName,
        resolver: Arc<dyn Resolver>,
        strategy: ResolveStrategy,
    },
}

impl std::fmt::Debug for Connector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TunnelConnector")
            .field("ip", &self.ip)
            .finish_non_exhaustive()
    }
}

impl Connector {
    /// Creates a multiplexed authority-form CONNECT client.
    pub fn new(
        server: &Server,
        tls: &Tls,
        quic: bool,
        ctx: &BuildContext,
    ) -> Result<Self, BuildError> {
        Self::build(server, tls, quic, ctx, false)
    }

    /// Creates a dedicated CONNECT-IP client requiring extended CONNECT
    /// and, on HTTP/3, RFC 9297 datagrams.
    pub fn for_ip(
        server: &Server,
        tls: &Tls,
        quic: bool,
        ctx: &BuildContext,
    ) -> Result<Self, BuildError> {
        Self::build(server, tls, quic, ctx, true)
    }

    fn build(
        server: &Server,
        tls: &Tls,
        quic: bool,
        ctx: &BuildContext,
        ip: bool,
    ) -> Result<Self, BuildError> {
        let pem = tls.certificates(ctx.base_dir.as_deref(), "tls.certificate_path")?;
        if tls.reality.is_some() {
            return Err("HTTP tunnels require ordinary TLS".into());
        }
        let dial = if quic {
            if ctx.detoured {
                return Err("HTTP/3 does not support detour".into());
            }
            let egress = ctx
                .direct_udp
                .clone()
                .ok_or("HTTP/3 needs direct UDP sockets")?;
            let config = tls.quic_config(ctx.base_dir.as_deref())?;
            let mut transport = if ip && !ctx.compact {
                // CONNECT-IP sends packets as datagrams.
                quic::TransportConfig::default()
            } else {
                quic::stream_transport(ctx.compact)
            };
            transport.max_concurrent_bidi_streams(0u32.into());
            if ctx.compact {
                transport.send_window(2 << 20);
            } else if !ip {
                // Leave room for four full stream windows. With larger
                // grants the peer can spend the connection credit on a
                // subset of the active downloads and starve the rest.
                transport
                    .stream_receive_window((2u32 << 20).into())
                    .receive_window((8u32 << 20).into());
            }
            if ip {
                // Leave room for a minimum-size IPv6 packet and both
                // DATAGRAM prefixes in the first path estimate. Leave pacing
                // to QUIC. A second frame budget delays the inner TCP clock.
                transport
                    .initial_mtu(1350)
                    .datagram_send_buffer_size(256 << 10)
                    .datagram_receive_buffer_size(Some(256 << 10));
            } else {
                transport.datagram_receive_buffer_size(None);
            }
            Dial::H3 {
                client: Box::new(
                    quic::Client::new(egress, config.build()?, transport).with_combined_driver(),
                ),
                server: server.clone(),
                name: tls.server_name(&server.host_text()),
                resolver: ctx.node_resolver.clone(),
                strategy: ctx.strategy,
            }
        } else {
            let carrier = carrier::assemble(
                Assembly {
                    server: server.clone(),
                    tls: Some(tls),
                    extra_ca: pem.as_deref(),
                    alpn: &[b"h2"],
                    transport: None,
                },
                ctx,
            )?;
            let tag = ctx
                .tag
                .clone()
                .unwrap_or_else(|| Tag::new("tunnel").expect("valid tag"));
            Dial::H2 {
                carrier,
                flow: Box::new(server.flow(tag)),
            }
        };
        Ok(Self {
            dial,
            ip,
            buffers: ctx.pool.clone(),
            cancel: ctx.cancel.clone(),
        })
    }

    /// Establishes a fresh session. A failed negotiation never downgrades
    /// to another HTTP version or a less restrictive TLS policy.
    pub async fn connect(&self) -> Result<Session, FlowError> {
        tokio::select! {
            biased;
            _=self.cancel.cancelled()=>Err(cancelled()),
            result=tokio::time::timeout(Duration::from_secs(15),self.establish())=>{
                result.map_err(|_|FlowError::new(FlowErrorKind::Timeout,"HTTP tunnel negotiation timed out"))?
            }
        }
    }

    async fn establish(&self) -> Result<Session, FlowError> {
        let client = match &self.dial {
            Dial::H2 { carrier, flow } => {
                let (flow, dial) = flow.capturing_path();
                let carrier = carrier.connect(&flow).await?;
                if carrier.alpn.as_deref() != Some(b"h2") {
                    return Err(protocol("TLS peer did not negotiate HTTP/2"));
                }
                Client::H2(
                    http2::connect::Client::new(
                        carrier.stream,
                        self.buffers.clone(),
                        self.ip,
                        self.cancel.clone(),
                    )
                    .await?,
                    dial.path.get(),
                )
            }
            Dial::H3 {
                client,
                server,
                name,
                resolver,
                strategy,
            } => {
                let conn = client
                    .connect_server(server, name, resolver.as_ref(), *strategy)
                    .await?;
                let http =
                    http3::Client::establish(&conn, self.ip, Some(self.cancel.clone())).await?;
                Client::H3(Box::new(http), conn.path())
            }
        };
        Ok(Session {
            client,
            ip: self.ip,
            claimed: AtomicBool::new(false),
            buffers: self.buffers.clone(),
        })
    }
}

enum Client {
    H2(http2::connect::Client, Option<Arc<dyn PathSource>>),
    H3(Box<http3::Client>, Arc<dyn PathSource>),
}

/// One connection. Keep its owner alive while using its streams.
pub struct Session {
    client: Client,
    ip: bool,
    claimed: AtomicBool,
    buffers: BufPool,
}
impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TunnelSession")
            .field("ip", &self.ip)
            .finish_non_exhaustive()
    }
}

impl Session {
    /// Observes session retirement and closure.
    pub fn state(&self) -> watch::Receiver<SessionState> {
        match &self.client {
            Client::H2(h2, _) => h2.state(),
            Client::H3(h3, _) => h3.state(),
        }
    }
    /// Immediately retires the underlying transport, including pending requests.
    pub fn close(&self) {
        match &self.client {
            Client::H2(h2, _) => h2.close(),
            Client::H3(h3, _) => h3.connection().quinn().close(0x100u32.into(), b"closed"),
        }
    }
    /// Returns the peer's HTTP/2 GOAWAY or HTTP/3 application close code.
    /// Only the caller can interpret protocol-specific application errors.
    pub fn peer_error(&self, error: &FlowError) -> Option<u64> {
        use std::error::Error;
        match &self.client {
            Client::H2(..) => {
                let err = error
                    .source()?
                    .downcast_ref::<std::io::Error>()?
                    .get_ref()?
                    .downcast_ref::<h2::Error>()?;
                if err.is_remote() && err.is_go_away() {
                    err.reason().map(|r| u64::from(u32::from(r)))
                } else {
                    None
                }
            }
            Client::H3(h3, _) => match h3.connection().quinn().close_reason()? {
                quinn::ConnectionError::ApplicationClosed(close) => {
                    Some(close.error_code.into_inner())
                }
                _ => None,
            },
        }
    }

    /// The path of the connection underneath, when available.
    pub fn path(&self) -> Option<Arc<dyn PathSource>> {
        match &self.client {
            Client::H2(_, path) => path.clone(),
            Client::H3(_, path) => Some(path.clone()),
        }
    }
    /// Current round trip of the connection underneath, when available.
    pub fn rtt(&self) -> Option<Duration> {
        match &self.client {
            Client::H2(_, path) => path.as_ref()?.rtt(),
            Client::H3(h3, _) => Some(h3.connection().quinn().rtt()),
        }
    }
    /// Opens an authority-form CONNECT stream. The caller must check the status.
    pub async fn connect_tunnel(
        &self,
        authority: &Authority,
        headers: &HeaderMap,
    ) -> Result<(Response<()>, Duplex), FlowError> {
        if self.ip {
            return Err(protocol("expected CONNECT-IP"));
        }
        match &self.client {
            Client::H2(h2, _) => {
                h2.connect(authority, None, headers, self.buffers.clone())
                    .await
            }
            Client::H3(h3, _) => {
                // TrustTunnel Endpoint 1.3.1 can ignore a standalone FIN.
                let (response, stream, _) = h3
                    .connect_request(authority, None, headers, self.buffers.clone(), true)
                    .await?;
                Ok((response, stream))
            }
        }
    }
    /// Opens the one CONNECT-IP request on this connection. The third value
    /// carries HTTP datagrams on H3. H2 carries them as capsules on the body.
    pub async fn connect_ip(
        &self,
        authority: &Authority,
        path: &str,
        headers: &HeaderMap,
    ) -> Result<(Response<()>, Duplex, Option<Datagrams>), FlowError> {
        if !self.ip || self.claimed.swap(true, Ordering::AcqRel) {
            return Err(protocol("CONNECT-IP requires a fresh dedicated session"));
        }
        match &self.client {
            Client::H2(h2, _) => {
                let (response, stream) = h2
                    .connect(authority, Some(path), headers, self.buffers.clone())
                    .await?;
                Ok((response, stream, None))
            }
            Client::H3(h3, _) => {
                let (response, stream, id) = h3
                    .connect_request(authority, Some(path), headers, self.buffers.clone(), false)
                    .await?;
                let session = Datagrams {
                    connection: h3.connection().clone(),
                    id: VarInt::from_u64(id).expect("QUIC stream index"),
                };
                Ok((response, stream, Some(session)))
            }
        }
    }
}

/// HTTP datagrams scoped to a single request. The caller owns the context ID.
#[derive(Clone, Debug)]
pub struct Datagrams {
    connection: quic::Connection,
    id: VarInt,
}
impl Datagrams {
    /// Largest payload including context, after subtracting the quarter stream ID.
    pub fn max_size(&self) -> Option<usize> {
        self.connection
            .max_datagram_size()
            .map(|s| s.saturating_sub(self.id.size()))
    }
    /// Gathers the context prefix and segmented IP packet into a single
    /// QUIC buffer. Waits for queue capacity before submitting it.
    pub async fn send_packet(
        &self,
        prefix: &[u8],
        packet: &rivulet_core::packet::Packet,
    ) -> Result<(), FlowError> {
        let size = prefix.len().saturating_add(packet.len());
        if self.max_size().is_none_or(|limit| size > limit) {
            return Err(protocol("HTTP datagram exceeds path limit"));
        }
        let mut bytes = BytesMut::with_capacity(self.id.size() + size);
        self.id.encode(&mut bytes);
        bytes.extend_from_slice(prefix);
        for part in packet.parts() {
            bytes.extend_from_slice(part);
        }
        self.connection
            .send_datagram(bytes.freeze())
            .await
            .map_err(protocol)
    }
    fn bad_id(&self) -> FlowError {
        self.connection
            .quinn()
            .close(0x33u32.into(), b"invalid HTTP datagram ID");
        protocol("invalid HTTP datagram stream ID")
    }

    /// Returns the next datagram for this request. Use one reader per session.
    pub async fn receive(&self) -> Result<Bytes, FlowError> {
        loop {
            let mut bytes = self.connection.read_datagram().await.map_err(protocol)?;
            let Ok(id) = VarInt::decode(&mut bytes) else {
                return Err(self.bad_id());
            };
            // RFC 9297 section 2.1. The stream ID is four times this value.
            if id.into_inner() >= 1 << 60 {
                return Err(self.bad_id());
            }
            if id == self.id {
                return Ok(bytes);
            }
        }
    }
}
