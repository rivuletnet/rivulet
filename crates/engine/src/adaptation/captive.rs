//! A captive portal in front of the network: a login page every connection
//! meets first, as in hotels and airports. Only the direct path has one; it
//! is the network's state.
//!
//! Any one of these concludes it:
//!
//! - the platform says so (Android, [`PathState::system_captive`]); where it
//!   does, the kernel's own evidence below is not used;
//! - two direct plain HTTP connections to different hosts were redirected
//!   to the same other host ([`PathState::http_answered`]);
//! - two node servers failed with no node reached meanwhile
//!   ([`PathState::node_failed`]), and the network's DNS answered three
//!   registrable domains with the same address, or the network had a
//!   portal before, or a plain HTTP request to a failed node's address was
//!   redirected to another host ([`PathState::verified`]).
//!
//! Failing nodes alone conclude nothing: a blocked or broken node, or no
//! network at all, look the same.
//!
//! While it holds, connections to the portal's host go direct, and the
//! network stays unverified. A node reached, a plain HTTP answer that is
//! not a redirect to another host, the platform, or clearing it ends it. The
//! portal's host is kept per network and goes direct from the moment the
//! device is on the network again.
use super::*;
use crate::conclusions::CaptivePortal;
use std::collections::HashSet;

/// Distinct hosts redirected to the same other host that conclude a portal.
const REDIRECTS: usize = 2;
/// Distinct node servers failing that ask for more evidence.
const NODES: usize = 2;
/// Registrable domains the network's DNS answered with one address that
/// show it answers every name with its login page.
const HIJACKED_NAMES: usize = 3;
/// Network DNS answers kept, by address.
const DNS_ADDRESSES: usize = 256;
/// How much of a plain HTTP answer is read for a redirect.
pub(crate) const HTTP_HEAD: usize = 4096;
/// How long the plain HTTP request to a failed node may take.
pub(crate) const VERIFY_TIMEOUT: Duration = Duration::from_secs(4);

/// A captive portal concluded on the network.
#[derive(Debug)]
pub(super) struct Captive {
    pub id: u64,
    started_ms: u64,
    last_evidence_ms: u64,
    evidence: u64,
    /// The login page, when known.
    pub portal: Option<String>,
    /// Its host, when known.
    pub host: Option<String>,
}

impl Captive {
    fn new(evidence: u64, portal: Option<String>) -> Self {
        let now_ms = crate::layers::now_ms();
        Self {
            id: next_id(),
            started_ms: now_ms,
            last_evidence_ms: now_ms,
            evidence,
            host: portal.as_deref().and_then(url_host),
            portal,
        }
    }

    pub(super) fn wire(&self, path: &ObservationPath, remembered: bool) -> PathObservation {
        PathObservation {
            id: self.id,
            path: path.clone(),
            fact: PathFact::CaptivePortal {
                portal: self.portal.clone(),
            },
            evidence: self.evidence,
            started_ms: self.started_ms,
            expires_ms: None,
            remembered,
            last_evidence_ms: Some(self.last_evidence_ms),
            next_shadow_ms: None,
            network_id: None,
            recheck: false,
            continued: false,
            ended: None,
        }
    }
}

#[derive(Debug)]
struct Redirect {
    requested: String,
    host: String,
    at: Instant,
}

/// Evidence of a captive portal on the direct path.
#[derive(Debug, Default)]
pub(super) struct CaptiveEvidence {
    /// Distinct hosts whose plain HTTP was redirected to another host.
    redirects: Vec<Redirect>,
    /// Distinct node servers that failed since a node was last reached.
    nodes: Vec<(String, Instant)>,
    /// The network DNS's answers: the registrable domains answered with
    /// each address.
    dns: HashMap<IpAddr, (Vec<String>, Instant)>,
    /// The platform reports captive portals: the evidence above is not
    /// used.
    system: bool,
    /// Node servers asked with a plain HTTP request.
    asked: HashSet<String>,
    /// The portal the network had before.
    remembered: Option<CaptivePortal>,
    pub conclusion: Option<Captive>,
}

/// The beginning of a plain HTTP answer.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum HttpAnswer {
    /// A redirect to another host: the absolute target and its host.
    Elsewhere { location: String, host: String },
    /// Anything else: a page, or a redirect on the same host (to HTTPS).
    Ordinary,
}

/// Reads the status line and headers at the start of a plain HTTP answer
/// to a request for `host`; `None` when they are not complete within
/// [`HTTP_HEAD`] bytes or it is not HTTP.
pub(crate) fn http_answer(host: &str, bytes: &[u8]) -> Option<HttpAnswer> {
    let bytes = &bytes[..bytes.len().min(HTTP_HEAD)];
    let end = bytes.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&bytes[..end]).ok()?;
    let mut lines = head.split("\r\n");
    let mut status = lines.next()?.split(' ');
    if !status.next()?.starts_with("HTTP/1.") {
        return None;
    }
    let code: u16 = status.next()?.parse().ok()?;
    if !matches!(code, 301 | 302 | 303 | 307 | 308) {
        return Some(HttpAnswer::Ordinary);
    }
    let location = lines.find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.trim()
            .eq_ignore_ascii_case("location")
            .then(|| value.trim())
    })?;
    let location = if location.starts_with("http://") || location.starts_with("https://") {
        location.to_owned()
    } else if let Some(rest) = location.strip_prefix("//") {
        format!("http://{rest}")
    } else {
        // Relative: on the same host.
        return Some(HttpAnswer::Ordinary);
    };
    let target = url_host(&location)?;
    if target.eq_ignore_ascii_case(host_only(host)) {
        return Some(HttpAnswer::Ordinary);
    }
    Some(HttpAnswer::Elsewhere {
        location,
        host: target,
    })
}

/// Reads how a plain HTTP request is answered, as evidence of a captive
/// portal: a server may write its head in pieces, so what came is kept
/// until the head is complete, too long or not HTTP.
pub(crate) struct HttpWatch {
    path: Arc<PathState>,
    /// What the client connected to.
    target: String,
    /// The head so far; empty when no more is needed.
    head: Mutex<Vec<u8>>,
}

impl HttpWatch {
    pub fn new(path: Arc<PathState>, target: String) -> Self {
        Self {
            path,
            target,
            head: Mutex::default(),
        }
    }

    /// Reads the next chunk of the answer to a request for `name`, or for
    /// the address connected to; whether the head goes on in the next.
    pub fn read(&self, name: Option<&str>, chunk: &[u8]) -> bool {
        let mut head = self.head.lock().unwrap();
        let begun = !head.is_empty();
        // The end may span two chunks.
        let from = head.len().saturating_sub(3);
        if begun {
            let room = HTTP_HEAD - head.len();
            head.extend_from_slice(&chunk[..chunk.len().min(room)]);
        }
        let read = if begun { head.as_slice() } else { chunk };
        if unfinished(read, from) {
            if !begun {
                head.extend_from_slice(chunk);
            }
            return true;
        }
        let host = name.unwrap_or(&self.target);
        if let Some(answer) = http_answer(host, read) {
            self.path.http_answered(host, answer);
        }
        *head = Vec::new();
        false
    }

    /// Whether the head read so far goes on.
    pub fn waiting(&self) -> bool {
        !self.head.lock().unwrap().is_empty()
    }
}

/// Whether `head` begins as an HTTP answer and does not end yet, looking
/// for the end from the byte `from`.
fn unfinished(head: &[u8], from: usize) -> bool {
    const VERSION: &[u8] = b"HTTP/1.";
    let known = head.len().min(VERSION.len());
    !head.is_empty()
        && head.len() < HTTP_HEAD
        && head[..known] == VERSION[..known]
        && !head[from..].windows(4).any(|w| w == b"\r\n\r\n")
}

/// The host of an `http` or `https` URL, lowercase, without a port.
pub(crate) fn url_host(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit('@').next()?;
    let host = host_only(authority);
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// A host without its port: `[2001:db8::1]:80` gives `2001:db8::1`,
/// `example.com:80` gives `example.com`, a bare IPv6 address stays.
pub(crate) fn host_only(server: &str) -> &str {
    if let Some(rest) = server.strip_prefix('[') {
        return rest.split(']').next().unwrap_or(rest);
    }
    match server.split_once(':') {
        Some((host, port)) if !port.contains(':') => host,
        _ => server,
    }
}

/// The request for a failed node's address, without anything that names
/// the device or the node: the address as `Host` and a generic agent.
pub(crate) fn verify_request(host: &str) -> String {
    let host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    format!("GET / HTTP/1.1\r\nHost: {host}\r\nUser-Agent: Mozilla/5.0\r\n\r\n")
}

impl PathState {
    /// Whether the path looks for captive portals: the direct path, not on
    /// cellular data.
    fn watches_captive(&self) -> bool {
        self.lasting() && !self.cellular()
    }

    /// The captive portal's identifier while one holds.
    pub fn captive(&self) -> Option<u64> {
        let e = self.evidence.lock().unwrap();
        e.captive.conclusion.as_ref().map(|c| c.id)
    }

    /// While a captive portal holds: its login page, when known.
    pub fn captive_page(&self) -> Option<Option<String>> {
        let e = self.evidence.lock().unwrap();
        e.captive.conclusion.as_ref().map(|c| c.portal.clone())
    }

    /// Whether a connection to `host` goes direct because it is the
    /// network's login page: `Some` with the portal's identifier while one
    /// holds, `Some(None)` for the host of a portal the network had before.
    pub fn captive_route(&self, host: &str) -> Option<Option<u64>> {
        let e = self.evidence.lock().unwrap();
        let c = &e.captive;
        if let Some(conclusion) = &c.conclusion
            && conclusion
                .host
                .as_deref()
                .is_some_and(|h| h.eq_ignore_ascii_case(host))
        {
            return Some(Some(conclusion.id));
        }
        c.remembered
            .as_ref()
            .filter(|r| r.host.eq_ignore_ascii_case(host))
            .map(|_| None)
    }

    fn kept_captive(&self, conclusion: &Captive) -> Option<Option<CaptivePortal>> {
        self.binding.get()?;
        let host = conclusion.host.clone()?;
        Some(Some(CaptivePortal {
            host,
            portal: conclusion.portal.clone(),
            seen_ms: crate::layers::now_ms(),
        }))
    }

    fn conclude_captive(&self, e: &mut Evidence, evidence: u64, portal: Option<String>) -> After {
        let c = &mut e.captive;
        c.redirects.clear();
        c.nodes.clear();
        if let Some(conclusion) = &mut c.conclusion {
            conclusion.evidence = conclusion.evidence.saturating_add(1);
            conclusion.last_evidence_ms = crate::layers::now_ms();
            if conclusion.portal.is_none() && portal.is_some() {
                conclusion.host = portal.as_deref().and_then(url_host);
                conclusion.portal = portal;
                return After {
                    keep_captive: self.kept_captive(conclusion),
                    ..After::default()
                };
            }
            return After::default();
        }
        let portal = portal.or_else(|| c.remembered.as_ref().and_then(|r| r.portal.clone()));
        let conclusion = Captive::new(evidence, portal);
        let after = After {
            added: Some(conclusion.wire(&self.path, false)),
            keep_captive: self.kept_captive(&conclusion),
            ..After::default()
        };
        c.conclusion = Some(conclusion);
        after
    }

    /// Ends the portal: the network lets things through, or it was cleared
    /// (`forget` then drops the network's kept portal too).
    pub(super) fn overturn_captive(&self, e: &mut Evidence, forget: bool) -> After {
        let c = &mut e.captive;
        c.redirects.clear();
        c.nodes.clear();
        let keep_captive = if forget {
            c.remembered = None;
            Some(None)
        } else {
            None
        };
        After {
            cleared: c
                .conclusion
                .take()
                .map(|conclusion| conclusion.wire(&self.path, false)),
            keep_captive,
            ..After::default()
        }
    }

    /// The platform's view of the network (Android): it has a captive
    /// portal, with its login page when the network announced one, or not.
    /// From then on only the platform says.
    pub fn system_captive(&self, captive: bool, portal: Option<String>) {
        if !self.watches_captive() {
            return;
        }
        let mut e = self.evidence.lock().unwrap();
        e.captive.system = true;
        let known = e
            .captive
            .conclusion
            .as_ref()
            .is_some_and(|c| portal.is_none() || c.portal == portal);
        if captive && known {
            return;
        }
        let after = if captive {
            self.conclude_captive(&mut e, 1, portal)
        } else {
            self.overturn_captive(&mut e, false)
        };
        drop(e);
        self.finish(after);
    }

    /// A direct plain HTTP connection to `requested` got `answer` first.
    pub fn http_answered(&self, requested: &str, answer: HttpAnswer) {
        if !self.watches_captive() {
            return;
        }
        let now = Instant::now();
        let requested = host_only(requested).to_ascii_lowercase();
        let mut e = self.evidence.lock().unwrap();
        if e.captive.system {
            return;
        }
        let after = match answer {
            HttpAnswer::Ordinary => {
                // The portal's own pages do not show the way out.
                let own = e.captive.conclusion.as_ref().is_some_and(|c| {
                    c.host
                        .as_deref()
                        .is_some_and(|h| h.eq_ignore_ascii_case(&requested))
                });
                if own {
                    After::default()
                } else {
                    self.overturn_captive(&mut e, false)
                }
            }
            HttpAnswer::Elsewhere { location, host } => {
                let c = &mut e.captive;
                c.redirects
                    .retain(|r| r.requested != requested && now.duration_since(r.at) <= WINDOW);
                if c.redirects.len() == REDIRECTS {
                    c.redirects.remove(0);
                }
                c.redirects.push(Redirect {
                    requested,
                    host: host.clone(),
                    at: now,
                });
                let same = c.redirects.iter().filter(|r| r.host == host).count();
                if same >= REDIRECTS || c.conclusion.is_some() {
                    let evidence = same as u64;
                    self.conclude_captive(&mut e, evidence, Some(location))
                } else {
                    After::default()
                }
            }
        };
        drop(e);
        self.finish(after);
    }

    /// The network's DNS answered `name` with `addresses`. Only an answer
    /// of one address counts: a portal answers every name with its own,
    /// while names sharing a CDN's addresses get several.
    pub fn network_answer(&self, name: &str, addresses: &[IpAddr]) {
        if !self.lasting() || addresses.len() != 1 {
            return;
        }
        let Some(domain) = rivulet_route::registrable_domain(name) else {
            return;
        };
        let now = Instant::now();
        let mut e = self.evidence.lock().unwrap();
        if e.captive.system {
            return;
        }
        let dns = &mut e.captive.dns;
        dns.retain(|_, (_, at)| now.duration_since(*at) <= WINDOW);
        let ip = addresses[0];
        if dns.contains_key(&ip) || dns.len() < DNS_ADDRESSES {
            let (names, at) = dns.entry(ip).or_insert_with(|| (Vec::new(), now));
            *at = now;
            if names.len() < HIJACKED_NAMES && !names.iter().any(|n| n == domain) {
                names.push(domain.to_owned());
            }
        }
        let after = self.conclude_from_nodes(&mut e, now).0;
        drop(e);
        self.finish(after);
    }

    /// The address the network's DNS answered several registrable domains
    /// with, if it did.
    fn hijacked(e: &Evidence) -> Option<IpAddr> {
        e.captive
            .dns
            .iter()
            .find(|(_, (names, _))| names.len() >= HIJACKED_NAMES)
            .map(|(ip, _)| *ip)
    }

    /// Concludes a portal from failing nodes if other evidence says so;
    /// otherwise, the failed server to ask with a plain HTTP request, if
    /// none was asked yet.
    fn conclude_from_nodes(&self, e: &mut Evidence, now: Instant) -> (After, Option<String>) {
        let c = &e.captive;
        if c.conclusion.is_some()
            || c.nodes.len() < NODES
            || now.duration_since(c.nodes[0].1) > WINDOW
        {
            return (After::default(), None);
        }
        if let Some(ip) = Self::hijacked(e) {
            let portal = format!("http://{}/", url_address(ip));
            return (self.conclude_captive(e, 3, Some(portal)), None);
        }
        if e.captive.remembered.is_some() {
            return (self.conclude_captive(e, 2, None), None);
        }
        let ask = e
            .captive
            .nodes
            .iter()
            .rev()
            .map(|(server, _)| server.clone())
            .find(|server| !e.captive.asked.contains(server));
        if let Some(server) = &ask {
            e.captive.asked.insert(server.clone());
        }
        (After::default(), ask)
    }

    /// A connection to the node at `server` failed while nothing was
    /// reached through a node. Returns the server to ask with a plain HTTP
    /// request ([`verify_request`]) when nothing else tells whether a
    /// portal is the cause.
    pub fn node_failed(&self, server: &str) -> Option<String> {
        if !self.watches_captive() {
            return None;
        }
        let now = Instant::now();
        let server = host_only(server).to_ascii_lowercase();
        let mut e = self.evidence.lock().unwrap();
        if e.captive.system {
            return None;
        }
        let nodes = &mut e.captive.nodes;
        nodes.retain(|(prior, at)| *prior != server && now.duration_since(*at) <= WINDOW);
        if nodes.len() == NODES {
            nodes.remove(0);
        }
        nodes.push((server, now));
        let (after, ask) = self.conclude_from_nodes(&mut e, now);
        drop(e);
        self.finish(after);
        ask
    }

    /// The plain HTTP request to the address of the failed node at
    /// `server` got `answer` (`None`: no answer or not HTTP). The node's
    /// own web site sending it to the node's name is no portal.
    pub fn verified(&self, server: &str, answer: Option<HttpAnswer>) {
        let Some(HttpAnswer::Elsewhere { location, host }) = answer else {
            return;
        };
        let server = host_only(server);
        let domain = |name: &str| rivulet_route::registrable_domain(name).map(str::to_owned);
        if host.eq_ignore_ascii_case(server)
            || domain(&host).is_some_and(|d| Some(d) == domain(server))
        {
            return;
        }
        if !self.watches_captive() {
            return;
        }
        let mut e = self.evidence.lock().unwrap();
        if e.captive.system || e.captive.conclusion.is_some() {
            return;
        }
        let after = self.conclude_captive(&mut e, 3, Some(location));
        drop(e);
        self.finish(after);
    }

    /// A connection through a node succeeded: the network lets things
    /// through.
    pub fn node_reached(&self) {
        let mut e = self.evidence.lock().unwrap();
        if e.captive.system {
            return;
        }
        e.captive.nodes.clear();
        if e.captive.conclusion.is_none() {
            return;
        }
        let after = self.overturn_captive(&mut e, false);
        drop(e);
        self.finish(after);
    }

    pub(super) fn bind_captive(&self, stored: Option<CaptivePortal>) -> After {
        let mut e = self.evidence.lock().unwrap();
        let after = match &e.captive.conclusion {
            Some(conclusion) => After {
                keep_captive: self.kept_captive(conclusion),
                ..After::default()
            },
            None => After::default(),
        };
        if e.captive.remembered.is_none() {
            e.captive.remembered = stored;
        }
        after
    }

    pub(super) fn list_captive(
        e: &Evidence,
        path: &ObservationPath,
        out: &mut Vec<PathObservation>,
    ) {
        if let Some(conclusion) = &e.captive.conclusion {
            out.push(conclusion.wire(path, false));
        }
    }

    pub(super) fn clear_captive(&self, e: &mut Evidence, id: u64) -> Option<After> {
        e.captive
            .conclusion
            .as_ref()
            .is_some_and(|c| c.id == id)
            .then(|| self.overturn_captive(e, true))
    }
}

impl Inner {
    /// The platform says whether the network has a captive portal, and
    /// where it logs in: for the current direct path and those after it.
    pub(crate) fn platform_captive(&self, captive: bool, portal: Option<String>) {
        let portal = portal.filter(|p| url_host(p).is_some());
        let network = &self.env.network;
        *network.platform_captive.lock().unwrap() = Some((captive, portal.clone()));
        network.direct_path().system_captive(captive, portal);
    }

    /// A connection through the node `leaf` failed: evidence of a captive
    /// portal, and when nothing else tells, the one plain HTTP request to
    /// the node's address that may ([`verify`]).
    pub(crate) fn captive_node_failed(&self, leaf: &Instance) {
        let Some(server) = leaf.server.as_deref() else {
            return;
        };
        let path = self.env.network.direct_path();
        let Some(server) = path.node_failed(server) else {
            return;
        };
        let snapshot = self.snapshot.load();
        let Some(direct) = rivulet_core::tag::Tag::new("direct")
            .ok()
            .and_then(|tag| snapshot.routable(&tag).cloned())
        else {
            return;
        };
        tokio::spawn(verify(
            path,
            server,
            self.env.resolver.clone(),
            direct,
            self.env.pool.clone(),
        ));
    }
}

/// Asks the node at `server` for `/` over plain HTTP, through `direct`,
/// within [`VERIFY_TIMEOUT`]: a captive portal answers with a redirect to
/// its login page. The request names neither the device nor the node
/// ([`verify_request`]).
async fn verify(
    path: Arc<PathState>,
    server: String,
    resolver: Arc<dyn rivulet_core::component::Resolver>,
    direct: Arc<Instance>,
    pool: rivulet_core::buf::BufPool,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let ask = async {
        let address = match server.parse::<IpAddr>() {
            Ok(ip) => ip,
            Err(_) => {
                let name = DomainName::new(&server).ok()?;
                let ips = resolver
                    .resolve(&name, rivulet_core::component::ResolveStrategy::PreferIpv4)
                    .await
                    .ok()?;
                *ips.first()?
            }
        };
        let target = rivulet_core::addr::Target::Socket(std::net::SocketAddr::new(address, 80));
        let ctx = rivulet_core::flow::FlowContext::new(
            rivulet_core::flow::Network::Tcp,
            direct.component.tag.clone(),
            std::net::SocketAddr::from(([0, 0, 0, 0], 0)),
            target.clone(),
            rivulet_core::generation::Generation(0),
        );
        let stream = direct.dialer()?.connect(&ctx, &target).await.ok()?;
        let mut io = rivulet_core::compat::into_tokio(stream, pool);
        let host = address.to_string();
        io.write_all(verify_request(&host).as_bytes()).await.ok()?;
        io.flush().await.ok()?;
        let mut head = vec![0; HTTP_HEAD];
        let mut read = 0;
        while read < HTTP_HEAD {
            let n = io.read(&mut head[read..]).await.ok()?;
            if n == 0 {
                break;
            }
            read += n;
            if head[..read].windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        http_answer(&host, &head[..read])
    };
    let answer = tokio::time::timeout(VERIFY_TIMEOUT, ask)
        .await
        .ok()
        .flatten();
    path.verified(&server, answer);
}

/// An address as a URL host.
fn url_address(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => format!("[{v6}]"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn direct() -> (PathState, Arc<Mutex<Vec<Event>>>) {
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        let path = PathState::new(
            ObservationPath::Direct { network: 1 },
            Some(Arc::new(move |e| sink.lock().unwrap().push(e))),
        );
        (path, events)
    }

    fn elsewhere(location: &str) -> HttpAnswer {
        HttpAnswer::Elsewhere {
            location: location.into(),
            host: url_host(location).unwrap(),
        }
    }

    fn portal(p: &PathState) -> Option<Option<String>> {
        let mut out = Vec::new();
        p.list(&mut out);
        out.into_iter().find_map(|o| match o.fact {
            PathFact::CaptivePortal { portal } => Some(portal),
            _ => None,
        })
    }

    #[test]
    fn redirects_are_read_from_the_head() {
        let answer = |text: &str| http_answer("example.com", text.as_bytes());
        assert_eq!(
            answer("HTTP/1.1 302 Found\r\nLocation: http://wifi.example/login?mac=1\r\n\r\n"),
            Some(elsewhere("http://wifi.example/login?mac=1"))
        );
        assert_eq!(
            answer("HTTP/1.0 307 X\r\nlocation:  //wifi.example:8080/a\r\n\r\n"),
            Some(elsewhere("http://wifi.example:8080/a"))
        );
        // Relative, the same host, or HTTPS on the same host: not a portal.
        assert_eq!(
            answer("HTTP/1.1 301 Moved\r\nLocation: /login\r\n\r\n"),
            Some(HttpAnswer::Ordinary)
        );
        assert_eq!(
            answer("HTTP/1.1 301 Moved\r\nLocation: https://EXAMPLE.com/\r\n\r\n"),
            Some(HttpAnswer::Ordinary)
        );
        // A page that refreshes to the portal is not read as one.
        assert_eq!(
            answer(
                "HTTP/1.1 200 OK\r\n\r\n<meta http-equiv=\"refresh\" content=\"0;url=http://wifi.example/\">"
            ),
            Some(HttpAnswer::Ordinary)
        );
        // Headers longer than the part read tell nothing.
        let long = format!("HTTP/1.1 302 Found\r\nX: {}\r\n\r\n", "a".repeat(HTTP_HEAD));
        assert_eq!(answer(&long), None);
        assert_eq!(answer("SSH-2.0-x\r\n\r\n"), None);
    }

    #[tokio::test]
    async fn an_answer_is_read_over_the_chunks_its_head_came_in() {
        let redirect = "HTTP/1.1 302 Found\r\nLocation: http://wifi.example/login\r\n\r\n";
        // Cut anywhere, the end of the head included; and byte by byte.
        let (p, _) = direct();
        let p = Arc::new(p);
        for cut in 1..redirect.len() {
            let watch = HttpWatch::new(p.clone(), format!("{cut}.example"));
            let (a, b) = redirect.as_bytes().split_at(cut);
            assert!(!watch.waiting());
            assert!(watch.read(None, a) && watch.waiting(), "{cut}");
            assert!(!watch.read(None, b) && !watch.waiting(), "{cut}");
        }
        assert!(p.captive().is_some());
        let ordinary = b"HTTP/1.1 200 OK\r\nX: 1\r\n\r\n";
        let watch = HttpWatch::new(p.clone(), "a.example".into());
        for (i, byte) in ordinary.iter().enumerate() {
            assert!(p.captive().is_some());
            assert_eq!(watch.read(None, &[*byte]), i + 1 < ordinary.len());
        }
        assert!(p.captive().is_none(), "an ordinary answer ends the portal");
    }

    #[tokio::test]
    async fn an_answer_that_is_no_short_http_head_is_let_go() {
        let watch = || HttpWatch::new(Arc::new(direct().0), "a.example".into());
        // Not HTTP: at the first byte that shows it.
        assert!(!watch().read(None, b"SSH-2.0-x"));
        assert!(!watch().read(None, b""));
        let turned = watch();
        assert!(turned.read(None, b"HTT"));
        assert!(!turned.read(None, b"S") && !turned.waiting());
        // Too long, in one chunk or many.
        let long = format!("HTTP/1.1 200 OK\r\nX: {}", "a".repeat(HTTP_HEAD));
        assert!(!watch().read(None, long.as_bytes()));
        let grown = watch();
        let shown = long
            .as_bytes()
            .chunks(1000)
            .take_while(|chunk| grown.read(None, chunk))
            .count();
        assert_eq!(shown, HTTP_HEAD / 1000);
        assert!(!grown.waiting());
    }

    #[test]
    fn hosts_are_read_without_ports() {
        assert_eq!(host_only("[2001:db8::1]:80"), "2001:db8::1");
        assert_eq!(host_only("2001:db8::1"), "2001:db8::1");
        assert_eq!(host_only("node.example:443"), "node.example");
        assert_eq!(
            url_host("http://u@Wifi.Example:80/x"),
            Some("wifi.example".into())
        );
        assert_eq!(
            verify_request("2001:db8::1"),
            "GET / HTTP/1.1\r\nHost: [2001:db8::1]\r\nUser-Agent: Mozilla/5.0\r\n\r\n"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn two_hosts_redirected_to_one_conclude_a_portal() {
        let (p, events) = direct();
        p.http_answered("a.example", elsewhere("http://wifi.example/login"));
        // The same host again counts once.
        p.http_answered("a.example:80", elsewhere("http://wifi.example/login"));
        assert!(p.captive().is_none());
        p.http_answered("b.example", elsewhere("http://wifi.example/login?2"));
        let id = p.captive().unwrap();
        assert_eq!(portal(&p), Some(Some("http://wifi.example/login?2".into())));
        assert_eq!(p.captive_route("WIFI.example"), Some(Some(id)));
        assert_eq!(p.captive_route("a.example"), None);
        // The portal's own pages do not end it; another host's do.
        p.http_answered("wifi.example", HttpAnswer::Ordinary);
        assert!(p.captive().is_some());
        p.http_answered("c.example", HttpAnswer::Ordinary);
        assert!(p.captive().is_none());
        let kinds: Vec<_> = events
            .lock()
            .unwrap()
            .iter()
            .map(|e| match e {
                Event::ObservationAdded(_) => "added",
                Event::ObservationCleared(_) => "cleared",
                _ => "other",
            })
            .collect();
        assert_eq!(kinds, ["added", "cleared"]);
    }

    #[tokio::test(start_paused = true)]
    async fn redirects_to_different_hosts_or_apart_conclude_nothing() {
        let (p, _) = direct();
        p.http_answered("a.example", elsewhere("http://one.example/"));
        p.http_answered("b.example", elsewhere("http://two.example/"));
        assert!(p.captive().is_none());
        tokio::time::advance(WINDOW + Duration::from_secs(1)).await;
        p.http_answered("c.example", elsewhere("http://two.example/"));
        assert!(p.captive().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn failing_nodes_need_a_second_fact() {
        let (p, _) = direct();
        assert_eq!(p.node_failed("one.example:443"), None);
        // One server failing twice is one server.
        assert_eq!(p.node_failed("one.example:8443"), None);
        // Two servers and nothing else: ask the latest, once.
        assert_eq!(
            p.node_failed("[2001:db8::2]:443").as_deref(),
            Some("2001:db8::2")
        );
        assert_eq!(p.node_failed("one.example").as_deref(), Some("one.example"));
        assert_eq!(p.node_failed("2001:db8::2"), None);
        assert!(p.captive().is_none());
        // An answer that is not a redirect elsewhere concludes nothing.
        p.verified("one.example", Some(HttpAnswer::Ordinary));
        p.verified("one.example", None);
        // The node's own site sending the address to its name.
        p.verified("one.example", Some(elsewhere("https://www.one.example/")));
        assert!(p.captive().is_none());
        p.verified("one.example", Some(elsewhere("http://wifi.example/")));
        assert_eq!(p.captive_route("wifi.example"), Some(p.captive()));
        // A node reached ends it.
        p.node_reached();
        assert!(p.captive().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn a_hijacking_dns_with_failing_nodes_concludes_a_portal() {
        let (p, _) = direct();
        let portal_ip: IpAddr = "10.1.0.1".parse().unwrap();
        // Names of one registrable domain count once.
        p.network_answer("a.example.com", &[portal_ip]);
        p.network_answer("b.example.com", &[portal_ip]);
        p.network_answer("example.org", &[portal_ip]);
        // Names sharing several addresses are a CDN's.
        let other: IpAddr = "10.1.0.2".parse().unwrap();
        p.network_answer("cdn.example", &[portal_ip, other]);
        p.node_failed("one.example");
        p.node_failed("two.example");
        assert!(p.captive().is_none());
        p.network_answer("example.net", &[portal_ip]);
        assert_eq!(portal(&p), Some(Some("http://10.1.0.1/".into())));
        assert!(p.captive_route("10.1.0.1").is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn a_network_keeps_its_portal_host() {
        let conclusions = Arc::new(Conclusions::in_memory());
        let (p, _) = direct();
        p.bind("hotel".into(), Ipv6Facts::default(), conclusions.clone());
        p.http_answered("a.example", elsewhere("http://wifi.example/login"));
        p.http_answered("b.example", elsewhere("http://wifi.example/login"));
        assert_eq!(conclusions.captive("hotel").unwrap().host, "wifi.example");
        p.node_reached();
        // Logged in: kept for the next visit.
        assert!(conclusions.captive("hotel").is_some());
        let (again, _) = direct();
        again.bind("hotel".into(), Ipv6Facts::default(), conclusions.clone());
        assert!(again.captive().is_none());
        assert_eq!(again.captive_route("wifi.example"), Some(None));
        // With a portal kept, failing nodes are enough.
        again.node_failed("one.example");
        again.node_failed("two.example");
        let id = again.captive().unwrap();
        assert_eq!(
            portal(&again),
            Some(Some("http://wifi.example/login".into()))
        );
        // Clearing forgets the network's portal.
        assert!(again.clear(id));
        assert!(conclusions.captive("hotel").is_none());
        assert_eq!(again.captive_route("wifi.example"), None);
    }

    #[tokio::test(start_paused = true)]
    async fn the_platform_says_alone() {
        let (p, _) = direct();
        p.system_captive(true, Some("http://wifi.example/".into()));
        assert!(p.captive().is_some());
        // Its view is not overturned by the kernel's evidence.
        p.node_reached();
        p.http_answered("c.example", HttpAnswer::Ordinary);
        assert!(p.captive().is_some());
        p.system_captive(false, None);
        assert!(p.captive().is_none());
        p.http_answered("a.example", elsewhere("http://wifi.example/"));
        p.http_answered("b.example", elsewhere("http://wifi.example/"));
        assert!(p.captive().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn node_paths_have_no_portal() {
        let p = PathState::new(
            ObservationPath::Node {
                tag: "n".into(),
                instance: 1,
            },
            None,
        );
        p.http_answered("a.example", elsewhere("http://wifi.example/"));
        p.http_answered("b.example", elsewhere("http://wifi.example/"));
        p.system_captive(true, None);
        assert!(p.captive().is_none());
    }
}
