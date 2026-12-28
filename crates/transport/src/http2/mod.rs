//! HTTP/2 sessions below the proxy handshake. One pool per configured carrier.
//! A flow takes one lease, even when its upload and download use different
//! requests. No requests are replayed after bytes have been handed to h2.
pub(crate) mod body;
pub(crate) mod connect;
mod empty_data;
mod grpc;
mod xhttp;

use crate::settings::transport::XhttpMode;
use crate::{
    carrier::{Assembly, Base, Carrier, CarrierConnector, CarrierInfo},
    http1, io_error,
    pool::{PoolOptions, Session, SessionConnector, SessionPool, SessionState, Strategy},
    settings::transport::{Grpc, Http, Transport, Xhttp},
};
use body::{Activity, Chunk, Incoming, Outgoing, h2_io};
use h2::client;
use http::{Request, request::Builder};
use rivulet_core::{
    addr::Target,
    buf::BufPool,
    compat,
    component::{BoxFuture, BuildContext, DirectUdp},
    error::{FlowError, FlowErrorKind},
    flow::FlowContext,
    stream::Duplex,
    tag::Tag,
};
use std::{
    io,
    num::NonZeroUsize,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::watch,
    time::{sleep, timeout},
};

pub(crate) struct Connector {
    pool: SessionPool,
    network: Option<Arc<dyn DirectUdp>>,
    generation: AtomicU64,
    secure: bool,
    half_close: bool,
}

struct Dial {
    base: Arc<Base>,
    flow: FlowContext,
    request: Arc<Endpoint>,
    buffers: BufPool,
}

struct Endpoint {
    scheme: &'static str,
    authority: String,
    kind: Kind,
}

enum Kind {
    Grpc(Grpc),
    Http(Http),
    Xhttp(Xhttp),
}

impl Connector {
    pub(crate) fn new(
        base: Arc<Base>,
        assembly: &Assembly<'_>,
        name: &str,
        ctx: &BuildContext,
    ) -> Self {
        let secure = assembly.tls.is_some();
        let kind = match assembly.transport {
            Some(Transport::Xhttp(settings)) => Kind::Xhttp(xhttp::resolve(
                settings,
                secure,
                assembly.tls.is_some_and(|t| t.reality.is_some()),
            )),
            Some(Transport::Grpc(settings)) => Kind::Grpc(settings.clone()),
            Some(Transport::Http(settings)) => Kind::Http(settings.clone()),
            _ => unreachable!("only HTTP/2 transports"),
        };
        let half_close = !matches!(&kind, Kind::Xhttp(s) if s.mode == XhttpMode::PacketUp);
        let streams = if matches!(kind, Kind::Xhttp(_)) {
            16
        } else {
            64
        };
        let authority = http1::host(None, name, assembly.server.port, secure);
        let endpoint = Endpoint {
            scheme: if secure { "https" } else { "http" },
            authority,
            kind,
        };
        let dial = Dial {
            base,
            flow: assembly.server.flow(
                ctx.tag
                    .clone()
                    .unwrap_or_else(|| Tag::new("http2").expect("valid")),
            ),
            request: Arc::new(endpoint),
            buffers: ctx.pool.clone(),
        };
        let pool = SessionPool::new(
            Arc::new(dial),
            PoolOptions {
                max_sessions: NonZeroUsize::new(16).unwrap(),
                max_streams: NonZeroUsize::new(streams).unwrap(),
                idle_timeout: Duration::from_secs(90),
                strategy: Strategy::Fill,
            },
            &ctx.cancel,
        );
        Self {
            pool,
            network: ctx.direct_udp.clone(),
            generation: AtomicU64::new(ctx.direct_udp.as_ref().map_or(0, |n| n.generation())),
            secure,
            half_close,
        }
    }
}

impl CarrierConnector for Connector {
    fn network_changed(&self) {
        if let Some(net) = &self.network {
            self.generation.store(net.generation(), Ordering::Release);
        }
        self.pool.network_changed();
    }
    fn info(&self) -> CarrierInfo {
        CarrierInfo {
            multiplexed: true,
            half_close: self.half_close,
        }
    }
    fn connect<'a>(&'a self, flow: &'a FlowContext) -> BoxFuture<'a, Result<Carrier, FlowError>> {
        Box::pin(async move {
            if let Some(net) = &self.network {
                let now = net.generation();
                if self.generation.swap(now, Ordering::AcqRel) != now {
                    self.pool.network_changed();
                }
            }
            let target = flow.original_target();
            let stream = if flow.retry {
                self.pool
                    .open_stream_on_new_session(Some(flow), target)
                    .await?
            } else {
                self.pool.open_stream(Some(flow), target).await?
            };
            Ok(Carrier {
                alpn: self.secure.then(|| b"h2".to_vec()),
                local_addr: None,
                headroom: stream.send.headroom(),
                info: self.info(),
                stream,
            })
        })
    }
}

struct Connection {
    tx: client::SendRequest<Chunk>,
    state: watch::Sender<SessionState>,
    endpoint: Arc<Endpoint>,
    buffers: BufPool,
    activity: Arc<Activity>,
}

fn client_builder(window: u32) -> client::Builder {
    let mut builder = client::Builder::new();
    builder
        .enable_push(false)
        .initial_window_size(window)
        .initial_connection_window_size(16 << 20)
        .max_header_list_size(64 << 10);
    builder
}

impl SessionConnector for Dial {
    fn connect(&self) -> BoxFuture<'_, Result<Arc<dyn Session>, FlowError>> {
        Box::pin(async move {
            let carrier = self.base.connect(&self.flow).await?;
            if self.request.scheme == "https" && carrier.alpn.as_deref() != Some(b"h2") {
                return Err(FlowError::new(
                    FlowErrorKind::Protocol,
                    "server did not negotiate HTTP/2",
                ));
            }
            let io = compat::into_tokio(carrier.stream, self.buffers.clone());
            let (tx, mut driver) = client_builder(4 << 20)
                .handshake::<_, Chunk>(io)
                .await
                .map_err(|e| io_error(h2_io(e)))?;
            let (state, _) = watch::channel(SessionState::Ready);
            let end = state.clone();
            let activity = Arc::new(Activity::default());
            let heartbeat = match &self.request.kind {
                Kind::Grpc(g) => g
                    .idle_timeout
                    .map(|idle| (idle, g.ping_timeout, g.permit_without_stream)),
                Kind::Http(h) => h.idle_timeout.map(|idle| (idle, h.ping_timeout, false)),
                _ => None,
            };
            let observed = activity.clone();
            tokio::spawn(async move {
                if let Some((idle, limit, permit)) = heartbeat.filter(|(t, _, _)| !t.is_zero()) {
                    let mut ping = driver.ping_pong().expect("single ping owner");
                    let mut last = observed.reads();
                    let probes = async move {
                        loop {
                            sleep(idle).await;
                            let now = observed.reads();
                            let active = permit || observed.in_use();
                            let quiet = now == last;
                            last = now;
                            if active
                                && quiet
                                && !matches!(
                                    timeout(
                                        limit.unwrap_or(Duration::from_secs(15)),
                                        ping.ping(h2::Ping::opaque())
                                    )
                                    .await,
                                    Ok(Ok(_))
                                )
                            {
                                break;
                            }
                        }
                    };
                    tokio::select! {_ = driver => (), _ = probes => ()}
                } else {
                    let _ = driver.await;
                }
                end.send_replace(SessionState::Closed);
            });
            Ok(Arc::new(Connection {
                tx,
                state,
                endpoint: self.request.clone(),
                buffers: self.buffers.clone(),
                activity,
            }) as Arc<dyn Session>)
        })
    }
}

impl Session for Connection {
    fn state(&self) -> watch::Receiver<SessionState> {
        self.state.subscribe()
    }
    fn open_stream<'a>(&'a self, _: &'a Target) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        Box::pin(async move { self.open().await.map_err(io_error) })
    }
}

impl Endpoint {
    fn request(&self, method: &str, host: &str, path: &str) -> Builder {
        let authority = if host.is_empty() {
            &self.authority
        } else {
            host
        };
        Request::builder()
            .version(http::Version::HTTP_2)
            .method(method)
            .uri(format!("{}://{authority}{path}", self.scheme))
    }
}

fn extra_headers(mut builder: Builder, headers: &crate::settings::transport::Headers) -> Builder {
    for (name, values) in headers {
        for value in values {
            builder = builder.header(name, value);
        }
    }
    if builder
        .headers_ref()
        .is_some_and(|h| !h.contains_key(http::header::USER_AGENT))
    {
        builder = builder.header(
            http::header::USER_AGENT,
            rivulet_tls::ChromeProfile::v154().user_agent(),
        );
    }
    builder
}

async fn start_request(
    sender: &client::SendRequest<Chunk>,
    state: &watch::Sender<SessionState>,
    request: Builder,
    end: bool,
) -> io::Result<(client::ResponseFuture, h2::SendStream<Chunk>)> {
    let request = request.body(()).map_err(io::Error::other)?;
    let result = async {
        let mut tx = sender.clone().ready().await?;
        tx.send_request(request, end)
    }
    .await;
    if let Err(e) = &result
        && (e.is_go_away() || e.is_io())
    {
        state.send_if_modified(|state| {
            if *state == SessionState::Ready {
                *state = SessionState::Draining;
                true
            } else {
                false
            }
        });
    }
    result.map_err(h2_io)
}

impl Connection {
    async fn start(
        &self,
        request: Builder,
        end: bool,
    ) -> io::Result<(client::ResponseFuture, h2::SendStream<Chunk>)> {
        start_request(&self.tx, &self.state, request, end).await
    }
    async fn open(&self) -> io::Result<Duplex> {
        let ep = &self.endpoint;
        let builder = match &ep.kind {
            Kind::Xhttp(x) => return self.xhttp(x).await,
            Kind::Grpc(g) => grpc::request(ep, g),
            Kind::Http(h) => {
                let host = if h.host.is_empty() {
                    ""
                } else {
                    &h.host[rivulet_tls::crypto::random_u64() as usize % h.host.len()]
                };
                extra_headers(ep.request(&h.method, host, &h.path), &h.headers)
            }
        };
        let (response, send) = self.start(builder, false).await?;
        let grpc = matches!(ep.kind, Kind::Grpc(_));
        let stream = Duplex {
            recv: Box::pin(Incoming::new(self, response, grpc, None)),
            send: Box::pin(Outgoing::new(self, send, grpc)),
        };
        Ok(if grpc {
            grpc::decode(stream, &self.buffers)
        } else {
            stream
        })
    }
}
