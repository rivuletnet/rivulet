//! The `tailscale` server: answers from the names an endpoint knows
//! (Tailscale's MagicDNS) instead of asking a remote server, and forwards
//! the names the endpoint routes elsewhere (split DNS and, when accepted,
//! everything else) to the servers it names.
use crate::{
    message,
    upstream::{Exchange, Question, ServerContext, ServerInfo, ServerKind, Upstream},
};
use hickory_proto::{
    op::ResponseCode,
    rr::{
        Name, RData, Record, RecordType,
        rdata::{A, AAAA, PTR},
    },
};
use rivulet_core::{
    addr::DomainName,
    component::{BoxFuture, Claims, ForwardServer, NameLookup, NameService},
    error::{FlowError, FlowErrorKind},
};
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
};

/// TTL of the answers. They are not cached (the names follow the network
/// map), so this only tells clients how long to keep them.
pub(crate) const TTL: u32 = 60;

/// Settings of a `tailscale` server.
#[derive(Clone, Debug)]
pub(crate) struct NamesSettings {
    /// The endpoint whose names it answers.
    pub endpoint: rivulet_core::tag::Tag,
    /// Forward names outside the endpoint's zones and routes to its default
    /// servers instead of answering NXDOMAIN.
    pub accept_default_resolvers: bool,
    /// Try single-label names under the search domains.
    pub accept_search_domain: bool,
}

/// What the endpoint's names say about a question.
enum Local {
    /// The answer, found or NXDOMAIN.
    Answer(hickory_proto::op::Message),
    /// Not the endpoint's: ask these servers.
    Forward(Vec<ForwardServer>),
}

/// A server answering from an endpoint's [`NameService`].
pub(crate) struct NamesUpstream {
    endpoint: rivulet_core::tag::Tag,
    info: ServerInfo,
    names: Arc<dyn NameService>,
    search: bool,
    defaults: bool,
    /// What forwarding clients are built with; `None` forwards nothing.
    ctx: Option<ServerContext>,
    /// Clients of the servers asked so far, by address and whether the
    /// endpoint carries the queries.
    clients: Mutex<HashMap<(String, bool), Arc<dyn Upstream>>>,
}

impl NamesUpstream {
    pub(crate) fn new(
        info: ServerInfo,
        names: Arc<dyn NameService>,
        settings: &NamesSettings,
        ctx: Option<ServerContext>,
    ) -> Self {
        Self {
            info,
            names,
            endpoint: settings.endpoint.clone(),
            search: settings.accept_search_domain,
            defaults: settings.accept_default_resolvers,
            ctx,
            clients: Mutex::default(),
        }
    }

    fn local(&self, question: &Question) -> Local {
        let mut answer = message::empty_answer(question);
        let not_found = |mut m: hickory_proto::op::Message| {
            m.metadata.response_code = ResponseCode::NXDomain;
            Local::Answer(m)
        };
        let forward = |name: Option<DomainName>, answer| {
            let servers = name
                .map(|n| self.names.forward(&n, self.defaults))
                .unwrap_or_default();
            if servers.is_empty() {
                not_found(answer)
            } else {
                Local::Forward(servers)
            }
        };
        if question.query_type() == RecordType::PTR {
            let Ok(net) = question.name().parse_arpa_name() else {
                return not_found(answer);
            };
            if let Some(name) = self.names.reverse(net.addr())
                && let Ok(mut target) = Name::from_ascii(name.as_str())
            {
                target.set_fqdn(true);
                answer.add_answer(Record::from_rdata(
                    question.name().clone(),
                    TTL,
                    RData::PTR(PTR(target)),
                ));
                return Local::Answer(answer);
            }
            let name = question.domain();
            if name.as_ref().is_some_and(|n| self.names.owns(n)) {
                return not_found(answer);
            }
            return forward(name, answer);
        }
        let Some(name) = question.domain() else {
            return not_found(answer);
        };
        match self.names.lookup(&name, self.search) {
            NameLookup::NotFound => not_found(answer),
            NameLookup::NotOwned => forward(Some(name), answer),
            NameLookup::Found { addresses, .. } => {
                for ip in addresses {
                    let rdata = match (question.query_type(), ip) {
                        (RecordType::A, IpAddr::V4(v4)) => RData::A(A(v4)),
                        (RecordType::AAAA, IpAddr::V6(v6)) => RData::AAAA(AAAA(v6)),
                        _ => continue,
                    };
                    answer.add_answer(Record::from_rdata(question.name().clone(), TTL, rdata));
                }
                Local::Answer(answer)
            }
        }
    }

    /// The client of `server`, built on first use.
    fn client(&self, server: &ForwardServer) -> Result<Arc<dyn Upstream>, FlowError> {
        let key = (server.address.clone(), server.dialer.is_some());
        let mut clients = self.clients.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(client) = clients.get(&key) {
            return Ok(client.clone());
        }
        let unusable = |why: String| {
            FlowError::new(
                FlowErrorKind::Unsupported,
                format!("tailnet DNS server '{}': {why}", server.address),
            )
        };
        let ctx = self
            .ctx
            .clone()
            .ok_or_else(|| unusable("forwarding is off".into()))?;
        let (kind, settings, plain_path) = forward_settings(server).map_err(unusable)?;
        let settings = crate::settings::parse(kind, &settings).map_err(|errors| {
            unusable(
                errors
                    .into_iter()
                    .map(|e| format!("{}: {}", e.path, e.message))
                    .collect::<Vec<_>>()
                    .join("; "),
            )
        })?;
        let mut ctx = ctx;
        if let Some(dialer) = &server.dialer {
            ctx.build.dialer = dialer.clone();
            ctx.detour = None;
        }
        let info = ServerInfo {
            tag: self.info.tag.clone(),
            kind: if kind == "doh" || plain_path.is_some() {
                ServerKind::Doh
            } else {
                ServerKind::Udp
            },
            address: Some(server.address.clone()),
            detour: ctx.detour.clone(),
            cache: self.info.cache,
            client_subnet: None,
        };
        let client = match plain_path {
            Some(path) => crate::client::plain_doh(info, &settings, &path, &ctx),
            None => crate::client::remote(info, &settings, &ctx),
        }
        .map_err(|e| unusable(e.to_string()))?;
        if clients.len() >= MAX_CLIENTS {
            clients.clear();
        }
        clients.insert(key, client.clone());
        Ok(client)
    }

    /// Asks the servers in order; the first answer wins.
    async fn forward(&self, question: &Question, servers: Vec<ForwardServer>) -> Exchange {
        let mut last = None;
        for server in &servers {
            let client = match self.client(server) {
                Ok(client) => client,
                Err(e) => {
                    last = Some(e);
                    continue;
                }
            };
            match client.exchange(question).await.result {
                Ok(answer) => {
                    let mut exchange = Exchange::single(Ok(answer));
                    exchange.path = Some(Arc::new(crate::AnswerPath {
                        egress: if server.dialer.is_some() {
                            self.endpoint.to_string()
                        } else {
                            client
                                .info()
                                .detour
                                .as_ref()
                                .map_or_else(|| "direct".into(), ToString::to_string)
                        },
                        address: Some(server.address.clone()),
                        encrypted: server.address.starts_with("https://")
                            || server.dialer.is_some(),
                    }));
                    return exchange;
                }
                Err(e) => last = Some(e),
            }
        }
        Exchange::single(Err(last.unwrap_or_else(|| {
            FlowError::new(FlowErrorKind::Dns, "no tailnet DNS server answered")
        })))
    }
}

/// Clients kept at most; the network map rarely names more servers.
const MAX_CLIENTS: usize = 64;

/// The server type and settings that reach `server`: `ip`, `ip:port` and
/// `[ip]:port` are plain DNS over UDP (TCP for truncated answers),
/// `https://` URLs DNS over HTTPS. `http://` URLs are DNS over plain
/// HTTP/1.1, which only a Tailscale exit node's peerAPI serves: the type is
/// `tcp` for the address, and the path comes third.
fn forward_settings(
    server: &ForwardServer,
) -> Result<(&'static str, serde_json::Value, Option<String>), String> {
    let address = server.address.as_str();
    if let Ok(ip) = address.parse::<IpAddr>() {
        return Ok(("udp", serde_json::json!({"server": ip.to_string()}), None));
    }
    if let Ok(socket) = address.parse::<SocketAddr>() {
        return Ok((
            "udp",
            serde_json::json!({"server": socket.ip().to_string(), "port": socket.port()}),
            None,
        ));
    }
    let (plain, rest) = match (
        address.strip_prefix("https://"),
        address.strip_prefix("http://"),
    ) {
        (Some(rest), _) => (false, rest),
        (None, Some(rest)) => (true, rest),
        (None, None) => return Err("expected an IP address, ip:port or an https:// URL".into()),
    };
    let (authority, path) = match rest.find('/') {
        Some(at) => (&rest[..at], &rest[at..]),
        None => (rest, "/dns-query"),
    };
    let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
        let (host, tail) = v6.split_once(']').ok_or("bad IPv6 host")?;
        let port = tail.strip_prefix(':').map(str::parse::<u16>).transpose();
        (host, port.map_err(|_| "bad port")?)
    } else {
        match authority.rsplit_once(':') {
            Some((host, port)) => (host, Some(port.parse::<u16>().map_err(|_| "bad port")?)),
            None => (authority, None),
        }
    };
    if plain {
        let settings = serde_json::json!({"server": host, "port": port.unwrap_or(80)});
        return Ok(("tcp", settings, Some(path.to_owned())));
    }
    let mut settings = serde_json::json!({"server": host, "path": path});
    if let Some(port) = port {
        settings["port"] = port.into();
    }
    if host.parse::<IpAddr>().is_err() && !server.bootstrap.is_empty() {
        settings["bootstrap"] = server
            .bootstrap
            .iter()
            .map(|ip| serde_json::Value::String(ip.to_string()))
            .collect();
    }
    Ok(("doh", settings, None))
}

impl Upstream for NamesUpstream {
    fn info(&self) -> &ServerInfo {
        &self.info
    }
    fn exchange<'a>(&'a self, question: &'a Question) -> BoxFuture<'a, Exchange> {
        Box::pin(async move {
            match self.local(question) {
                Local::Answer(answer) => {
                    let mut exchange = Exchange::single(Ok(answer));
                    exchange.path = Some(Arc::new(crate::AnswerPath {
                        egress: "local".into(),
                        address: None,
                        encrypted: false,
                    }));
                    exchange
                }
                Local::Forward(servers) => self.forward(question, servers).await,
            }
        })
    }
    fn reset(&self) {
        self.clients
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
    fn claims(&self) -> Option<Arc<dyn Claims>> {
        Some(Arc::new(Owned(self.names.clone())))
    }
}

/// What a `tailscale` server claims for `preferred_by` in DNS rules: the
/// names in its zones and the suffixes the tailnet routes to its own
/// servers (not the default servers, which would claim everything).
struct Owned(Arc<dyn NameService>);
impl Claims for Owned {
    fn tailnet_map(&self) -> Option<Arc<rivulet_core::component::TailnetMap>> {
        self.0.tailnet_map()
    }
    fn claims_ip(&self, _: IpAddr) -> bool {
        false
    }
    fn claims_domain(&self, name: &DomainName) -> bool {
        self.0.owns(name)
            || self
                .0
                .tailnet_map()
                .is_some_and(|m| m.dns_names.contains(name.as_str()))
            || !self.0.forward(name, false).is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{settings::CachePolicy, upstream::ServerKind};
    use hickory_proto::rr::RecordType;
    use rivulet_core::tag::Tag;

    struct Fixed;
    impl NameService for Fixed {
        fn lookup(&self, name: &DomainName, search: bool) -> NameLookup {
            let full = match name.as_str() {
                "peer" if search => "peer.tailnet.example",
                other => other,
            };
            match full {
                "peer.tailnet.example" => NameLookup::Found {
                    name: DomainName::new(full).unwrap(),
                    addresses: vec!["100.64.0.2".parse().unwrap(), "fd7a::2".parse().unwrap()],
                },
                n if n.ends_with(".tailnet.example") => NameLookup::NotFound,
                _ => NameLookup::NotOwned,
            }
        }
        fn reverse(&self, ip: IpAddr) -> Option<DomainName> {
            (ip == "100.64.0.2".parse::<IpAddr>().unwrap())
                .then(|| DomainName::new("peer.tailnet.example").unwrap())
        }
        fn owns(&self, name: &DomainName) -> bool {
            name.as_str().ends_with("tailnet.example")
        }
    }

    fn server(search: bool) -> NamesUpstream {
        let info = ServerInfo {
            tag: Tag::new("ts").unwrap(),
            kind: ServerKind::Tailscale,
            address: None,
            detour: None,
            cache: CachePolicy::default(),
            client_subnet: None,
        };
        let settings = NamesSettings {
            endpoint: Tag::new("ts").unwrap(),
            accept_default_resolvers: false,
            accept_search_domain: search,
        };
        NamesUpstream::new(info, Arc::new(Fixed), &settings, None)
    }

    impl NamesUpstream {
        /// The local answer; forwarded names read as NXDOMAIN here.
        fn answer(&self, question: &Question) -> hickory_proto::op::Message {
            match self.local(question) {
                Local::Answer(answer) => answer,
                Local::Forward(_) => panic!("forwarded"),
            }
        }
    }

    fn ask(server: &NamesUpstream, name: &str, kind: RecordType) -> hickory_proto::op::Message {
        let question = Question::for_domain(&DomainName::new(name).unwrap(), kind);
        server.answer(&question)
    }

    #[test]
    fn forward_addresses() {
        let server = |address: &str, bootstrap: &[&str]| ForwardServer {
            address: address.into(),
            bootstrap: bootstrap.iter().map(|ip| ip.parse().unwrap()).collect(),
            dialer: None,
        };
        let settings = |s: ForwardServer| {
            forward_settings(&s).map(|(k, v, plain)| {
                assert!(plain.is_none());
                (k, v.to_string())
            })
        };
        assert_eq!(
            settings(server("10.0.0.53", &[])),
            Ok(("udp", r#"{"server":"10.0.0.53"}"#.into()))
        );
        assert_eq!(
            settings(server("[fd7a::53]:5353", &[])),
            Ok(("udp", r#"{"port":5353,"server":"fd7a::53"}"#.into()))
        );
        assert_eq!(
            settings(server("https://dns.example:8443/q", &["192.0.2.1"])),
            Ok((
                "doh",
                r#"{"bootstrap":["192.0.2.1"],"path":"/q","port":8443,"server":"dns.example"}"#
                    .into()
            ))
        );
        assert_eq!(
            settings(server("https://[2001:db8::1]", &[])),
            Ok((
                "doh",
                r#"{"path":"/dns-query","server":"2001:db8::1"}"#.into()
            ))
        );
        assert!(settings(server("tls://dns.example", &[])).is_err());
        // An exit node's peerAPI: plain HTTP to its tailnet address.
        let (kind, settings, path) =
            forward_settings(&server("http://100.64.0.9:41112/dns-query", &[])).unwrap();
        assert_eq!(kind, "tcp");
        assert_eq!(
            settings.to_string(),
            r#"{"port":41112,"server":"100.64.0.9"}"#
        );
        assert_eq!(path.as_deref(), Some("/dns-query"));
    }

    #[test]
    fn answers_from_the_names() {
        let s = server(false);
        let a = ask(&s, "peer.tailnet.example", RecordType::A);
        assert_eq!(
            message::addresses(&a),
            ["100.64.0.2".parse::<IpAddr>().unwrap()]
        );
        let aaaa = ask(&s, "peer.tailnet.example", RecordType::AAAA);
        assert_eq!(
            message::addresses(&aaaa),
            ["fd7a::2".parse::<IpAddr>().unwrap()]
        );
        let txt = ask(&s, "peer.tailnet.example", RecordType::TXT);
        assert_eq!(
            (txt.metadata.response_code, txt.answers.len()),
            (ResponseCode::NoError, 0)
        );
        for missing in ["gone.tailnet.example", "example.com", "peer"] {
            assert_eq!(
                ask(&s, missing, RecordType::A).metadata.response_code,
                ResponseCode::NXDomain,
                "{missing}"
            );
        }
        let searched = ask(&server(true), "peer", RecordType::A);
        assert_eq!(message::addresses(&searched).len(), 1);
        assert_eq!(searched.answers[0].name.to_ascii(), "peer.");
        let question = Question::new(
            &Name::from_ascii("2.0.64.100.in-addr.arpa.").unwrap(),
            RecordType::PTR,
        );
        let ptr = s.answer(&question);
        assert!(
            matches!(&ptr.answers[0].data, RData::PTR(p) if p.0.to_ascii() == "peer.tailnet.example.")
        );
        let claims = s.claims().unwrap();
        assert!(claims.claims_domain(&DomainName::new("x.tailnet.example").unwrap()));
        assert!(!claims.claims_domain(&DomainName::new("example.com").unwrap()));
    }
}
