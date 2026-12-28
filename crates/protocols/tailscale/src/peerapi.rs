//! The peerAPI: an HTTP server on this node's tailnet addresses that peers
//! call, as Tailscale's own nodes do.
//!
//! The port comes from each address (Go's choice, so IPv4 and IPv6 usually
//! share it) and is reported in `Hostinfo.Services` as `peerapi4` and
//! `peerapi6`. Connections to it bypass the ACL, like in Go's `tstun`: the
//! server checks who may do what. Peers are known by their source address.
//! It serves Taildrop (`/v0/put/`) and, for this user's own devices, DNS
//! over HTTP (`/dns-query`), which Tailscale clients use when this node is
//! their exit node.
//!
//! The request rules (no `Referer` or `Origin`, the `Host` check, who may
//! put files and query DNS, the status codes) follow Tailscale's
//! `ipn/ipnlocal/peerapi.go` and `feature/taildrop/peerapi.go`, Copyright (c)
//! Tailscale Inc & contributors, BSD-3-Clause.
use crate::{
    filter::Filter,
    node::Status,
    tailcfg::Node,
    taildrop::{CAP_FILE_SEND, CAP_FILE_SHARING, Taildrop},
};
use base64ct::Encoding;
use bytes::Bytes;
use futures_util::TryStreamExt;
use http::{Method, Request, Response, StatusCode, header};
use http_body_util::{BodyExt, Full, StreamBody, combinators::BoxBody};
use hyper::body::{Frame, Incoming};
use rivulet_core::{
    addr::DomainName,
    buf::BufPool,
    component::{ResolveStrategy, Resolver},
    offer::{AcceptReply, StreamOffer},
};
use std::{
    convert::Infallible,
    io,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};
use tokio::sync::watch;

/// The body of peerAPI answers.
pub(crate) type Body = BoxBody<Bytes, io::Error>;
/// How long a client may take to send a request's headers.
const HEADER_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a closed connection still reads what the client sends, as Go's
/// `rstAvoidanceDelay`.
const LINGER: Duration = Duration::from_millis(500);
/// How long a DNS query may take.
const DNS_TIMEOUT: Duration = Duration::from_secs(5);
/// The largest DNS query accepted.
const DNS_QUERY_LIMIT: usize = 64 << 10;

/// The peerAPI port for `ip` (Go's first choice in `peerAPIServer.listen`):
/// 32768 plus a CRC-32 of the address's last three bytes.
pub(crate) fn port(ip: IpAddr) -> u16 {
    let bytes: Vec<u8> = match ip {
        IpAddr::V4(v4) => v4.octets().to_vec(),
        IpAddr::V6(v6) => v6.octets().to_vec(),
    };
    (32 << 10) | (crate::stun::crc32(&bytes[bytes.len() - 3..]) as u16)
}

/// The ports for this node's addresses: the first IPv4 one and the first
/// IPv6 one (0 for a family it lacks).
pub(crate) fn ports(addresses: &[IpAddr]) -> (u16, u16) {
    let first = |v6: bool| {
        addresses
            .iter()
            .find(|a| a.is_ipv6() == v6)
            .map_or(0, |a| port(*a))
    };
    (first(false), first(true))
}

/// The `Hostinfo.Services` entries for `ports`.
pub(crate) fn services(ports: (u16, u16)) -> Vec<crate::tailcfg::Service> {
    [("peerapi4", ports.0), ("peerapi6", ports.1)]
        .into_iter()
        .filter(|(_, p)| *p != 0)
        .map(|(proto, port)| crate::tailcfg::Service {
            proto: proto.into(),
            port,
            description: String::new(),
        })
        .collect()
}

/// Whether `peer` (connecting to `local`) is this node's user's own
/// device, neither of them tagged (Go's `IsSelfUntagged`).
pub(crate) fn is_self_untagged(me: &Node, peer: &Node) -> bool {
    me.tags.is_empty() && peer.tags.is_empty() && me.user == peer.user
}

/// The peer with tailnet address `ip`.
pub(crate) fn peer_at(map: &crate::netmap::Netmap, ip: IpAddr) -> Option<&Node> {
    map.peers
        .values()
        .find(|p| p.addresses.iter().any(|a| a.addr() == ip))
}

/// The peerAPI server of one endpoint.
pub(crate) struct PeerApi {
    status: watch::Receiver<Status>,
    filter: Arc<Mutex<Filter>>,
    taildrop: Arc<Taildrop>,
    resolver: RwLock<Arc<dyn Resolver>>,
    ports: Mutex<(u16, u16)>,
    /// This node advertises itself as an exit node (`advertise_exit_node`).
    offering_exit: std::sync::atomic::AtomicBool,
    pool: BufPool,
}

impl std::fmt::Debug for PeerApi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PeerApi")
            .field(
                "ports",
                &*self.ports.lock().unwrap_or_else(|e| e.into_inner()),
            )
            .finish_non_exhaustive()
    }
}

/// Who is calling, fixed for the connection.
#[derive(Clone)]
struct Caller {
    /// The address the peer connected to.
    local: SocketAddr,
    peer_ip: IpAddr,
    peer: Arc<Node>,
    me: Arc<Node>,
}

impl PeerApi {
    pub(crate) fn new(
        status: watch::Receiver<Status>,
        filter: Arc<Mutex<Filter>>,
        taildrop: Arc<Taildrop>,
        resolver: Arc<dyn Resolver>,
        pool: BufPool,
    ) -> Arc<Self> {
        Arc::new(Self {
            status,
            filter,
            taildrop,
            resolver: RwLock::new(resolver),
            ports: Mutex::default(),
            offering_exit: std::sync::atomic::AtomicBool::new(false),
            pool,
        })
    }

    /// The ports in use.
    pub(crate) fn ports(&self) -> (u16, u16) {
        *self.ports.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn set_ports(&self, ports: (u16, u16)) {
        *self.ports.lock().unwrap_or_else(|e| e.into_inner()) = ports;
    }

    /// Whether this node advertises itself as an exit node.
    pub(crate) fn set_offering_exit(&self, offering: bool) {
        self.offering_exit
            .store(offering, std::sync::atomic::Ordering::Relaxed);
    }

    pub(crate) fn set_resolver(&self, resolver: Arc<dyn Resolver>) {
        *self.resolver.write().unwrap_or_else(|e| e.into_inner()) = resolver;
    }

    /// Whether a connection to `destination` (one of this node's addresses)
    /// is for the peerAPI.
    pub(crate) fn serves(&self, destination: SocketAddr) -> bool {
        let (v4, v6) = self.ports();
        let port = if destination.is_ipv4() { v4 } else { v6 };
        port != 0 && destination.port() == port
    }

    /// Serves one connection from the tailnet until it ends.
    pub(crate) async fn serve(
        self: Arc<Self>,
        offer: Box<dyn StreamOffer>,
        source: SocketAddr,
        local: SocketAddr,
    ) {
        let caller = {
            let status = self.status.borrow();
            status.netmap.as_ref().and_then(|map| {
                let me = map.node.clone()?;
                let peer = peer_at(map, source.ip())?.clone();
                Some(Caller {
                    local,
                    peer_ip: source.ip(),
                    peer: Arc::new(peer),
                    me: Arc::new(me),
                })
            })
        };
        let Some(caller) = caller else {
            tracing::debug!(%source, "peerapi: unknown peer");
            offer
                .reject(rivulet_core::error::FlowError::new(
                    rivulet_core::error::FlowErrorKind::Refused,
                    "unknown peer",
                ))
                .await;
            return;
        };
        let Ok(stream) = offer.accept(AcceptReply::new()).await else {
            return;
        };
        let io = hyper_util::rt::TokioIo::new(rivulet_core::compat::into_tokio_coalescing(
            stream,
            self.pool.clone(),
        ));
        let service = hyper::service::service_fn(move |request| {
            let (api, caller) = (self.clone(), caller.clone());
            async move { Ok::<_, Infallible>(api.handle(&caller, request).await) }
        });
        let result = hyper::server::conn::http1::Builder::new()
            .timer(hyper_util::rt::TokioTimer::new())
            .header_read_timeout(HEADER_TIMEOUT)
            .serve_connection(io, service)
            .without_shutdown()
            .await;
        match result {
            Ok(parts) => linger(parts.io.into_inner()).await,
            Err(error) => tracing::debug!(%source, %error, "peerapi: connection ended"),
        }
    }

    async fn handle(&self, caller: &Caller, request: Request<Incoming>) -> Response<Body> {
        if request.headers().contains_key(header::REFERER)
            || request.headers().contains_key(header::ORIGIN)
            || !valid_host(caller, &request)
        {
            tracing::debug!(peer = %caller.peer_ip, "peerapi: invalid request");
            return text(StatusCode::FORBIDDEN, "invalid peerapi request");
        }
        let path = request.uri().path().to_owned();
        if let Some(name) = path.strip_prefix("/v0/put/") {
            let name = name.to_owned();
            return self.put(caller, request, &name).await;
        }
        if path.starts_with("/dns-query") {
            return self.dns(caller, request).await;
        }
        if path == "/" {
            return text(
                StatusCode::OK,
                &format!(
                    "This is my Tailscale device ({}). Your device is {}.",
                    caller.local.ip(),
                    caller.peer.name.trim_end_matches('.')
                ),
            );
        }
        text(StatusCode::NOT_FOUND, "unsupported peerapi path")
    }

    /// Taildrop: Go's `handlePeerPut`.
    async fn put(
        &self,
        caller: &Caller,
        request: Request<Incoming>,
        escaped: &str,
    ) -> Response<Body> {
        let allowed = is_self_untagged(&caller.me, &caller.peer)
            || self
                .filter
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .acl()
                .grants_cap(caller.peer_ip, caller.local.ip(), CAP_FILE_SEND);
        if !allowed || !caller.me.has_cap(CAP_FILE_SHARING) {
            return text(
                StatusCode::FORBIDDEN,
                "Taildrop disabled; no storage directory",
            );
        }
        let Some(name) = unescape(escaped) else {
            return text(StatusCode::BAD_REQUEST, "invalid filename");
        };
        let id = crate::taildrop::client_id(&caller.peer.stable_id);
        match *request.method() {
            Method::GET if escaped.is_empty() => match self.taildrop.partial_files(&id) {
                Ok(list) => json(&list),
                Err(e) => text(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
            },
            Method::GET if !crate::taildrop::valid_name(&name) => {
                text(StatusCode::BAD_REQUEST, "invalid filename")
            }
            Method::GET => {
                let stream = self.taildrop.hashes(&id, &name).map_ok(Frame::data);
                Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(BodyExt::boxed(StreamBody::new(stream)))
                    .expect("valid response")
            }
            Method::PUT => {
                let offset = match request.headers().get(header::RANGE) {
                    None => 0,
                    Some(range) => match range.to_str().ok().and_then(range_start) {
                        Some(offset) => offset,
                        None => return text(StatusCode::BAD_REQUEST, "invalid Range header"),
                    },
                };
                let length = request
                    .headers()
                    .get(header::CONTENT_LENGTH)
                    .and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
                let from = caller.peer.name.trim_end_matches('.').to_owned();
                let from = if from.is_empty() {
                    caller.peer.hostinfo.hostname.clone()
                } else {
                    from
                };
                let body = request
                    .into_body()
                    .into_data_stream()
                    .map_err(io::Error::other);
                match self
                    .taildrop
                    .put(&id, &name, &from, body, offset, length)
                    .await
                {
                    Ok(_) => text(StatusCode::OK, "{}"),
                    Err(e) => {
                        let (status, message) = e.answer();
                        tracing::info!(%name, from, error = message, "taildrop: a file did not arrive");
                        text(
                            StatusCode::from_u16(status)
                                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                            &message,
                        )
                    }
                }
            }
            _ => text(StatusCode::METHOD_NOT_ALLOWED, "expected method GET or PUT"),
        }
    }

    /// Whether `caller` may query DNS here (Go's `isPeerAPIDNSAllowed` with
    /// its default hook): this user's own untagged devices; when this node
    /// offers itself as an exit node, also every peer the ACL would let
    /// reach the internet (TCP to `0.0.0.0:53`, or `2000::` from an IPv6
    /// address: `autogroup:internet`).
    fn dns_allowed(&self, caller: &Caller) -> bool {
        if is_self_untagged(&caller.me, &caller.peer) {
            return true;
        }
        if !self
            .offering_exit
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            return false;
        }
        let internet: IpAddr = if caller.peer_ip.is_ipv6() {
            "2000::".parse().expect("valid address")
        } else {
            std::net::Ipv4Addr::UNSPECIFIED.into()
        };
        self.filter
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .acl()
            .allows(&crate::filter::Header::tcp(caller.peer_ip, internet, 53))
    }

    /// Names the exit node must not answer for (the network map's
    /// `DNSConfig.ExitNodeFilteredSet`): `.suffix` entries match the suffix,
    /// others the whole name.
    fn filtered_names(&self) -> Vec<String> {
        let status = self.status.borrow();
        status
            .netmap
            .as_ref()
            .and_then(|m| m.dns_config.as_ref())
            .and_then(|d| d.get("ExitNodeFilteredSet"))
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase)
            .collect()
    }

    /// DNS over HTTP (Go's `handleDNSQuery`), for the peers
    /// [`PeerApi::dns_allowed`] lets in: A and AAAA queries answered through
    /// the engine's resolver, other types with no records, filtered names
    /// refused.
    async fn dns(&self, caller: &Caller, request: Request<Incoming>) -> Response<Body> {
        if !self.dns_allowed(caller) {
            return text(StatusCode::FORBIDDEN, "DNS access denied");
        }
        let query = match *request.method() {
            Method::GET => {
                let q = request.uri().query().unwrap_or_default();
                let Some(encoded) = q.split('&').find_map(|kv| kv.strip_prefix("dns=")) else {
                    return text(StatusCode::BAD_REQUEST, "missing ‘dns’ parameter");
                };
                match base64ct::Base64UrlUnpadded::decode_vec(encoded) {
                    Ok(q) => q,
                    Err(_) => {
                        return text(StatusCode::BAD_REQUEST, "invalid 'dns' base64 encoding");
                    }
                }
            }
            Method::POST => {
                if request
                    .headers()
                    .get(header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    != Some("application/dns-message")
                {
                    return text(StatusCode::BAD_REQUEST, "unexpected Content-Type");
                }
                let limited = http_body_util::Limited::new(request.into_body(), DNS_QUERY_LIMIT);
                match limited.collect().await {
                    Ok(body) => body.to_bytes().to_vec(),
                    Err(_) => return text(StatusCode::BAD_REQUEST, "query too large"),
                }
            }
            _ => return text(StatusCode::BAD_REQUEST, "bad HTTP method"),
        };
        let resolver = self
            .resolver
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let filtered = self.filtered_names();
        match tokio::time::timeout(DNS_TIMEOUT, answer_dns(&query, &*resolver, &filtered)).await {
            Ok(Some(reply)) => Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "application/dns-message")
                .body(full(reply))
                .expect("valid response"),
            Ok(None) => text(StatusCode::BAD_REQUEST, "invalid DNS query"),
            Err(_) => text(
                StatusCode::INTERNAL_SERVER_ERROR,
                "context deadline exceeded",
            ),
        }
    }
}

/// Whether the `Host` header is `peer` or one of this node's addresses
/// (Go's `validateHost`).
fn valid_host(caller: &Caller, request: &Request<Incoming>) -> bool {
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .or_else(|| request.uri().authority().map(|a| a.as_str()));
    let Some(host) = host else { return false };
    if host == "peer" {
        return true;
    }
    host.parse::<SocketAddr>().is_ok_and(|addr| {
        caller
            .me
            .addresses
            .iter()
            .any(|a| a.addr() == addr.ip() && a.prefix_len() == a.max_prefix_len())
    })
}

/// The start of a `Range: bytes=<start>-` header, the only form accepted.
fn range_start(range: &str) -> Option<u64> {
    let spec = range.trim().strip_prefix("bytes=")?;
    if spec.contains(',') {
        return None;
    }
    let start = spec.strip_suffix('-')?;
    start.trim().parse().ok()
}

/// Decodes a percent-escaped path segment like Go's `url.PathUnescape`:
/// `None` for a malformed escape or a result that is not UTF-8.
pub(crate) fn unescape(escaped: &str) -> Option<String> {
    let bytes = escaped.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Escapes a file name for a peerAPI path, like Go's `url.PathEscape`:
/// everything but unreserved characters.
pub(crate) fn escape(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn full(bytes: impl Into<Bytes>) -> Body {
    BodyExt::boxed(Full::new(bytes.into()).map_err(|never: Infallible| match never {}))
}

/// A plain-text answer ending in a newline, like Go's `http.Error`.
fn text(status: StatusCode, message: &str) -> Response<Body> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header("X-Content-Type-Options", "nosniff")
        .body(full(format!("{message}\n")))
        .expect("valid response")
}

fn json(value: &impl serde::Serialize) -> Response<Body> {
    let mut body = serde_json::to_vec(value).expect("serializable");
    body.push(b'\n');
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .body(full(body))
        .expect("valid response")
}

/// Whether `name` is in `filtered` (Go's
/// `allowExitNodeDNSProxyToServeName`, inverted).
fn is_filtered(name: &str, filtered: &[String]) -> bool {
    let name = name.trim_end_matches('.').to_ascii_lowercase();
    filtered.iter().any(|bad| match bad.strip_prefix('.') {
        Some(suffix) => {
            let suffix = suffix.trim_end_matches('.');
            name == suffix || name.ends_with(&format!(".{suffix}"))
        }
        None => name == bad.trim_end_matches('.'),
    })
}

/// Answers a DNS query with one question; `None` when it is not one. Names
/// in `filtered` are refused.
async fn answer_dns(query: &[u8], resolver: &dyn Resolver, filtered: &[String]) -> Option<Vec<u8>> {
    if query.len() < 12 || query[2] & 0x80 != 0 || u16::from_be_bytes([query[4], query[5]]) != 1 {
        return None;
    }
    // The question: labels, then type and class.
    let mut at = 12;
    let mut labels = Vec::new();
    loop {
        let len = usize::from(*query.get(at)?);
        at += 1;
        if len == 0 {
            break;
        }
        if len > 63 {
            return None;
        }
        labels.push(
            std::str::from_utf8(query.get(at..at + len)?)
                .ok()?
                .to_owned(),
        );
        at += len;
    }
    let qtype = u16::from_be_bytes([*query.get(at)?, *query.get(at + 1)?]);
    let question_end = at + 4;
    query.get(at + 2..question_end)?;
    let name = labels.join(".");
    let strategy = match qtype {
        1 => Some(ResolveStrategy::Ipv4Only),
        28 => Some(ResolveStrategy::Ipv6Only),
        _ => None,
    };
    let (rcode, addresses) = match strategy {
        _ if is_filtered(&name, filtered) => (5, Vec::new()),
        None => (0, Vec::new()),
        Some(strategy) => match DomainName::new(&name) {
            Err(_) => (3, Vec::new()),
            Ok(domain) => match resolver.resolve(&domain, strategy).await {
                Ok(addresses) => (0, addresses),
                Err(_) => (2, Vec::new()),
            },
        },
    };
    let mut reply = Vec::with_capacity(question_end + 16 * addresses.len());
    reply.extend_from_slice(&query[..2]);
    // QR, the opcode and RD from the query, RA; the rcode.
    reply.push(0x80 | (query[2] & 0x79));
    reply.push(0x80 | rcode);
    let answers: Vec<&IpAddr> = addresses
        .iter()
        .filter(|a| (qtype == 1) == a.is_ipv4())
        .collect();
    reply.extend_from_slice(&[0, 1]);
    reply.extend_from_slice(&(answers.len() as u16).to_be_bytes());
    reply.extend_from_slice(&[0, 0, 0, 0]);
    reply.extend_from_slice(&query[12..question_end]);
    for address in answers {
        reply.extend_from_slice(&[0xc0, 12]);
        reply.extend_from_slice(&qtype.to_be_bytes());
        reply.extend_from_slice(&[0, 1, 0, 0, 0, 60]);
        match address {
            IpAddr::V4(v4) => {
                reply.extend_from_slice(&[0, 4]);
                reply.extend_from_slice(&v4.octets());
            }
            IpAddr::V6(v6) => {
                reply.extend_from_slice(&[0, 16]);
                reply.extend_from_slice(&v6.octets());
            }
        }
    }
    Some(reply)
}

/// Closes a connection the way Go's server does (`closeWriteAndWait`): a
/// response sent before the request body was read (a 507 for a file too
/// large, say) is followed by a FIN, then what the client still sends is
/// read and dropped for a moment. Closing at once with unread data resets
/// the connection, and the client may see the reset instead of the answer.
async fn linger(mut io: rivulet_core::compat::TokioStream) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    if io.shutdown().await.is_err() {
        return;
    }
    let mut buf = vec![0; 16 << 10];
    let _ = tokio::time::timeout(LINGER, async {
        while io.read(&mut buf).await.is_ok_and(|n| n > 0) {}
    })
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_core::{component::BoxFuture, error::FlowError};

    #[test]
    fn ports_follow_go() {
        // 32768 | crc32(last three bytes): the same on both families when
        // the addresses end alike, as Tailscale's usually do.
        let v4: IpAddr = "100.101.102.103".parse().unwrap();
        let v6: IpAddr = "fd7a:115c:a1e0::65:6667".parse().unwrap();
        assert_eq!(port(v4), port(v6));
        assert_eq!(
            port(v4),
            (32 << 10) | (crate::stun::crc32(&[101, 102, 103]) as u16)
        );
        assert!(port(v4) >= 32768);
        assert_eq!(ports(&[v6, v4]), (port(v4), port(v6)));
        assert_eq!(ports(&[v4]).1, 0);
        let s = services((40000, 0));
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].proto, "peerapi4");
    }

    #[test]
    fn escapes_and_ranges() {
        for name in ["a b.txt", "日本.png", "100%", "a+b=c?.txt"] {
            assert_eq!(unescape(&escape(name)).as_deref(), Some(name));
        }
        assert_eq!(escape("a b/c"), "a%20b%2Fc");
        assert_eq!(unescape("..%2Fetc").as_deref(), Some("../etc"));
        assert_eq!(unescape("%zz"), None);
        assert_eq!(unescape("%4"), None);
        assert_eq!(unescape("%ff"), None, "not UTF-8");
        assert_eq!(range_start("bytes=100-"), Some(100));
        assert_eq!(range_start("bytes=0-10"), None);
        assert_eq!(range_start("bytes=1-,5-"), None);
        assert_eq!(range_start("items=1-"), None);
    }

    struct Fixed;
    impl Resolver for Fixed {
        fn resolve<'a>(
            &'a self,
            name: &'a DomainName,
            strategy: ResolveStrategy,
        ) -> BoxFuture<'a, Result<Vec<IpAddr>, FlowError>> {
            Box::pin(async move {
                if name.as_str() == "missing.example" {
                    return Err(FlowError::new(
                        rivulet_core::error::FlowErrorKind::Dns,
                        "nx",
                    ));
                }
                Ok(match strategy {
                    ResolveStrategy::Ipv6Only => vec!["2001:db8::1".parse().unwrap()],
                    _ => vec!["192.0.2.1".parse().unwrap(), "192.0.2.2".parse().unwrap()],
                })
            })
        }
    }

    fn query(name: &str, qtype: u16) -> Vec<u8> {
        let mut q = vec![0x12, 0x34, 0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0];
        for label in name.split('.') {
            q.push(label.len() as u8);
            q.extend_from_slice(label.as_bytes());
        }
        q.push(0);
        q.extend_from_slice(&qtype.to_be_bytes());
        q.extend_from_slice(&[0, 1]);
        q
    }

    #[test]
    fn who_may_query_dns() {
        use crate::{filter::Acl, netmap::Netmap, node::Login};
        let status = Status {
            map_connected: true,
            login: Login::LoggedIn,
            machine_key: Default::default(),
            node_key: None,
            netmap: None,
            home_derp: None,
            wake_relay: None,
            last_error: None,
            active_peers: Arc::default(),
            direct_paths: Arc::default(),
        };
        let (_tx, rx) = watch::channel(status);
        let filter = Arc::new(Mutex::new(Filter::default()));
        let dir = tempfile::tempdir().unwrap();
        let api = PeerApi::new(
            rx,
            filter.clone(),
            Taildrop::new(crate::taildrop::Place::Inbox(dir.path().into())),
            Arc::new(Fixed),
            BufPool::new(1 << 16),
        );
        let me = Node {
            user: 1,
            ..Node::default()
        };
        let caller = |user: i64, tags: Vec<String>, ip: &str| Caller {
            local: "100.64.0.1:40000".parse().unwrap(),
            peer_ip: ip.parse().unwrap(),
            peer: Arc::new(Node {
                user,
                tags,
                ..Node::default()
            }),
            me: Arc::new(me.clone()),
        };
        let acl = |rules: serde_json::Value| {
            let mut map = Netmap::default();
            map.packet_filters.insert("base".into(), rules);
            Acl::from_netmap(&map)
        };
        let set_acl = |rules| filter.lock().unwrap().update(acl(rules), Vec::new());
        let own = caller(1, Vec::new(), "100.64.0.2");
        let other = caller(2, Vec::new(), "100.64.0.3");
        let tagged = caller(1, vec!["tag:server".into()], "100.64.0.4");
        let other6 = caller(2, Vec::new(), "fd7a:115c:a1e0::3");
        // The internet for everyone, as Headscale's default policy.
        set_acl(
            serde_json::json!([{"SrcIPs": ["*"], "DstPorts": [{"IP": "*", "Ports": {"First": 0, "Last": 65535}}]}]),
        );
        assert!(api.dns_allowed(&own));
        assert!(!api.dns_allowed(&other), "not an exit node");
        assert!(!api.dns_allowed(&tagged));
        api.set_offering_exit(true);
        assert!(api.dns_allowed(&other) && api.dns_allowed(&tagged) && api.dns_allowed(&other6));
        // Only the tailnet, not the internet: as before, own devices only.
        set_acl(
            serde_json::json!([{"SrcIPs": ["*"], "DstPorts": [{"IP": "100.64.0.0/10", "Ports": {"First": 0, "Last": 65535}}]}]),
        );
        assert!(api.dns_allowed(&own));
        assert!(!api.dns_allowed(&other) && !api.dns_allowed(&tagged));
        // The internet for one source only.
        set_acl(
            serde_json::json!([{"SrcIPs": ["100.64.0.3"], "DstPorts": [{"IP": "0.0.0.0/0", "Ports": {"First": 53, "Last": 53}}]}]),
        );
        assert!(api.dns_allowed(&other));
        assert!(!api.dns_allowed(&tagged));
    }

    #[tokio::test]
    async fn dns_answers() {
        let a = answer_dns(&query("www.example", 1), &Fixed, &[])
            .await
            .unwrap();
        assert_eq!(&a[..2], &[0x12, 0x34]);
        assert_eq!(a[2] & 0x80, 0x80, "a response");
        assert_eq!(a[2] & 0x01, 0x01, "RD kept");
        assert_eq!(a[3] & 0x0f, 0, "NOERROR");
        assert_eq!(u16::from_be_bytes([a[6], a[7]]), 2);
        assert_eq!(&a[a.len() - 4..], &[192, 0, 2, 2]);
        let aaaa = answer_dns(&query("www.example", 28), &Fixed, &[])
            .await
            .unwrap();
        assert_eq!(u16::from_be_bytes([aaaa[6], aaaa[7]]), 1);
        let other = answer_dns(&query("www.example", 65), &Fixed, &[])
            .await
            .unwrap();
        assert_eq!(u16::from_be_bytes([other[6], other[7]]), 0);
        let failed = answer_dns(&query("missing.example", 1), &Fixed, &[])
            .await
            .unwrap();
        assert_eq!(failed[3] & 0x0f, 2, "SERVFAIL");
        assert!(answer_dns(&[0; 5], &Fixed, &[]).await.is_none());
        // Names the network map filters for exit nodes are refused.
        let filtered = vec![".corp.example".to_owned(), "secret.example".to_owned()];
        for name in ["a.corp.example", "corp.example", "Secret.Example"] {
            let refused = answer_dns(&query(name, 1), &Fixed, &filtered)
                .await
                .unwrap();
            assert_eq!(refused[3] & 0x0f, 5, "{name}");
            assert_eq!(u16::from_be_bytes([refused[6], refused[7]]), 0);
        }
        let open = answer_dns(&query("www.example", 1), &Fixed, &filtered)
            .await
            .unwrap();
        assert_eq!(open[3] & 0x0f, 0);
        let mut response = query("x.example", 1);
        response[2] |= 0x80;
        assert!(answer_dns(&response, &Fixed, &[]).await.is_none());
    }
}
