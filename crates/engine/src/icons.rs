//! Domain icons. Live observations authorize reads as well as downloads.
//! Neither a historical row nor a cached image grants network access.
mod cache;
mod discover;
mod names;
mod site_name;

use crate::{
    EngineError,
    download::{Client, USER_AGENT},
    engine::Inner,
    flows::TrafficRole,
};
use cache::Entry;
use rivulet_control::types::{Flow, InsightIcon};
use rivulet_core::{
    addr::{DomainName, Target},
    error::{FlowError, FlowErrorKind},
    tag::Tag,
};
use std::{
    collections::VecDeque,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{Mutex as AsyncMutex, Semaphore};

const MAX_BYTES: usize = 128 << 10;
const MAX_DOMAINS: usize = 32;

fn public_domain(name: &str) -> bool {
    name.len() <= 253
        && !name.contains('_')
        && DomainName::new(name).is_ok_and(|d| d.as_str() == name)
        && name.rsplit_once('.').is_some_and(|(_, tld)| {
            !matches!(tld, "arpa" | "onion") && rivulet_route::listed_tld(tld)
        })
        && rivulet_route::registrable_domain(name) == Some(name)
}

pub(super) fn observed(flow: &Flow) -> Option<&str> {
    if flow.service.is_some() || flow.route.kernel.is_some()
        || flow.rejection.is_some()
        || flow.downloaded_bytes == 0
        // TUN keeps the synthetic address as the original destination.
        // The icon connection chooses its own target (`request_target`).
        || (flow.domain_source != Some(rivulet_control::types::DomainSource::FakeIp) && flow
            .destination
            .parse::<SocketAddr>()
            .is_ok_and(|a| !public_ip(a.ip())))
    {
        return None;
    }
    let domain = flow.registrable_domain.as_deref()?;
    (public_domain(domain)
        && rivulet_route::registrable_domain(flow.domain.as_deref()?) == Some(domain))
    .then_some(domain)
}

fn public_ip(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => {
            !ip.is_private()
                && !ip.is_loopback()
                && !ip.is_link_local()
                && !ip.is_documentation()
                && !matches!(
                    ip.octets(),
                    [0 | 224..=255, ..]
                        | [100, 64..=127, ..]
                        | [192, 0, 0, _]
                        | [192, 88, 99, _]
                        | [198, 18..=19, ..]
                )
        }
        // Global unicast only. Exclude special allocations, documentation
        // and transition addresses, including mapped IPv4 and 6to4.
        IpAddr::V6(ip) => {
            matches!(ip.segments()[0], 0x2000..=0x3fff)
                && !matches!(
                    ip.segments(),
                    [0x2001, 0..=0x1ff | 0xdb8, ..] | [0x2002 | 0x3fff, ..]
                )
        }
    }
}

/// The target an icon request hands the outbound routing chose for its
/// real hostname, in the form application flows on that outbound take.
/// A proxy receives the name and resolves it at the node, so a local
/// resolver answering wrongly for a site blocked here cannot misdirect it.
/// The system's network and mesh endpoints connect to what the kernel
/// resolves: pin a public address so a second lookup cannot change it.
pub(super) async fn request_target(
    engine: &Inner,
    target: &Target,
    role: TrafficRole,
) -> Result<Target, FlowError> {
    let denied = || FlowError::new(FlowErrorKind::Refused, "no public icon address");
    let Target::Domain(name, 443) = target else {
        return Err(denied());
    };
    let domain = rivulet_route::registrable_domain(name.as_str()).ok_or_else(denied)?;
    let path = engine.probe_path();
    let target = match role {
        TrafficRole::Proxy => target.clone(),
        TrafficRole::Direct | TrafficRole::Mesh => {
            Target::Socket(SocketAddr::new(public_address(engine, name).await?, 443))
        }
    };
    // Routing and resolution can both suspend across a network change.
    if engine.probe_path() != path
        || !engine
            .flows
            .network_arc()
            .is_some_and(|net| engine.recent.saw_icon_source(domain, &net, engine.now_ms()))
    {
        return Err(denied());
    }
    Ok(target)
}

async fn public_address(engine: &Inner, name: &DomainName) -> Result<IpAddr, FlowError> {
    let denied = || FlowError::new(FlowErrorKind::Refused, "no public icon address");
    let snapshot = engine.snapshot.load_full();
    let env = &engine.env;
    let addresses = env.resolver.resolve(name, snapshot.strategy).await?;
    let local = env
        .current_tun_prefixes(&snapshot)
        .map_err(|_| denied())?
        .unwrap_or_default();
    addresses
        .into_iter()
        .find(|&ip| {
            public_ip(ip)
                && !local.iter().any(|net| net.contains(&ip))
                && !env.network.fakeip.contains(ip)
                && !env.network.destination_pool.contains(ip)
        })
        .ok_or_else(denied)
}

type Slot = Arc<AsyncMutex<Option<Entry>>>;

#[derive(Debug)]
pub(super) struct Icons {
    slots: Mutex<VecDeque<(String, Slot)>>,
    permits: Semaphore,
    writes: Arc<Mutex<()>>,
    retired: Arc<std::sync::Once>,
    names: Arc<names::Names>,
}

impl Icons {
    pub fn new(state_dir: &std::path::Path) -> Self {
        Self {
            slots: Mutex::default(),
            permits: Semaphore::new(2),
            writes: Arc::default(),
            retired: Arc::default(),
            names: Arc::new(names::Names::load(state_dir)),
        }
    }

    // Waiters share the same slot. Never evict a waiter or an in-flight
    // download, including when a control request is cancelled.
    fn slot(&self, domain: &str) -> Option<Slot> {
        let mut slots = self.slots.lock().unwrap();
        let pair = if let Some(i) = slots.iter().position(|(key, _)| key == domain) {
            slots.remove(i).unwrap()
        } else {
            if slots.len() == MAX_DOMAINS {
                let oldest = slots
                    .iter()
                    .position(|(_, slot)| Arc::strong_count(slot) == 1)?;
                slots.remove(oldest);
            }
            (domain.to_owned(), Slot::default())
        };
        let slot = pair.1.clone();
        slots.push_back(pair);
        Some(slot)
    }
}

impl Inner {
    /// What the site `domain` is shown as, when its home page gave a name.
    /// Every place that tells of a site asks here. For display only: it is
    /// what the page says, never an alias or authorization.
    pub(crate) fn site_name(&self, domain: &str) -> Option<String> {
        self.icons.names.get(domain, self.now_ms())
    }

    pub(crate) async fn service_icon(&self, domain: &str) -> Result<InsightIcon, EngineError> {
        let denied = || EngineError::InvalidRequest("no recent domain observation".into());
        let origin = self.probe_path();
        let allowed = || {
            self.probe_path() == origin
                && self
                    .flows
                    .network_arc()
                    .is_some_and(|net| self.recent.saw_icon_source(domain, &net, self.now_ms()))
        };
        if !public_domain(domain) || !allowed() {
            return Err(denied());
        }
        let slot = self
            .icons
            .slot(domain)
            .ok_or_else(|| EngineError::InvalidRequest("icon queue full".into()))?;
        let mut guard = slot.lock().await;
        if !allowed() {
            return Err(denied());
        }
        if let Some(entry) = guard.as_ref().filter(|e| e.fresh(self.now_ms())) {
            return Ok(entry.reply(domain, self.now_ms()));
        }
        let _permit = self
            .icons
            .permits
            .acquire()
            .await
            .expect("icon queue remains open");
        if !allowed() {
            return Err(denied());
        }
        let dir = self.env.options.cache_dir.join(cache::DIR);
        if guard.is_none() {
            let path = cache::path(&dir, domain);
            let key = domain.to_owned();
            let cache_dir = self.env.options.cache_dir.clone();
            let retired = self.icons.retired.clone();
            let cached = tokio::task::spawn_blocking(move || {
                retired.call_once(|| cache::retire(&cache_dir));
                cache::read(&path, &key)
            })
            .await
            .ok()
            .flatten();
            if !allowed() {
                return Err(denied());
            }
            *guard = cached;
        }
        let entry = guard.get_or_insert_default();
        if !entry.fresh(self.now_ms()) {
            let tag = Tag::new("service-icon").expect("static tag");
            let dialer =
                self.env
                    .request_dialer("service_icon", &tag, "download_route", None, None);
            let client = Client {
                dialer: dialer.as_ref(),
                tls: &self.http_tls,
                pool: &self.env.pool,
                tag: &tag,
                limit: MAX_BYTES,
                user_agent: USER_AGENT,
            };
            let until = tokio::time::Instant::now() + Duration::from_secs(8);
            let (result, name) =
                discover::fetch(domain, &client, entry.asset.as_ref(), &allowed, until).await;
            if !allowed() {
                return Err(denied());
            }
            entry.update(result, self.now_ms());
            // A page that did not answer, or gave none this time, does not
            // take the name away.
            let names = name.map(|name| {
                self.icons.names.read(domain, name, self.now_ms());
                self.icons.names.clone()
            });
            let copy = entry.clone();
            let key = domain.to_owned();
            let writes = self.icons.writes.clone();
            // Cache persistence is best effort, including on read-only volumes.
            let _ = tokio::task::spawn_blocking(move || {
                if let Some(names) = names {
                    let _ = names.save();
                }
                let _guard = writes.lock().unwrap();
                cache::save(&dir, &key, &copy)
            })
            .await;
        }
        if !allowed() {
            return Err(denied());
        }
        Ok(entry.reply(domain, self.now_ms()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observation() -> crate::flows::RecentFlow {
        crate::flows::RecentFlow {
            flow: serde_json::from_value(serde_json::json!({
                "id": 1, "generation": 1, "inbound": "in", "source": "127.0.0.1:1",
                "destination": "8.8.4.4:443", "network": "tcp", "network_id":"wifi",
                "domain": "media.example.org", "registrable_domain":"example.org",
                "target": {"kind": "domain", "key": "example.org"},
                "route": {"outbound":"direct","reason":"", "selectors":[]},
                "state": "closed", "started_ms": 1, "ended_ms": 10,
                "end": {"reason": "completed"}, "downloaded_bytes": 32,
            }))
            .unwrap(),
            tags: vec![],
            facts: None,
        }
    }

    /// The names are there as soon as the kernel is, and every list and
    /// event has the same.
    #[tokio::test]
    async fn a_site_goes_by_its_name_everywhere_from_the_start() {
        use crate::{Engine, EngineOptions, Registry};
        use rivulet_control::{
            Event, EventSource,
            methods::{Reply, Request},
        };
        let dir = tempfile::tempdir().unwrap();
        let options = EngineOptions::new(dir.path().join("state"), dir.path().join("cache"));
        let key = "example.org";
        let kept = names::Names::load(&options.state_dir);
        kept.read(key, "Example".into(), crate::layers::now_ms());
        kept.save().unwrap();
        let engine = Engine::start(
            Registry::new(),
            options,
            r#"{"nodes":[{"type":"block","name":"no"}],"final":"no"}"#,
        )
        .await
        .unwrap();
        let inner = &engine.inner;
        inner.flows.set_network(Some(Arc::new("wifi".into())));
        // Nothing here was opened yet: a name is no permission to download.
        assert!(inner.service_icon(key).await.is_err());
        let mut seen = observation();
        seen.flow.ended_ms = Some(inner.now_ms());
        inner.recent.closed(seen);
        let ask = async |request| {
            let reply = rivulet_control::Handler::handle(&engine, request).await;
            reply.unwrap_or_else(|e| panic!("{e:?}"))
        };
        let shown = |site: Option<&rivulet_control::types::SiteKey>| {
            let site = site.unwrap();
            assert_eq!(site.key, key);
            assert_eq!(site.name.as_deref(), Some("Example"));
        };
        let page = serde_json::from_value(serde_json::json!({"scope": "closed"})).unwrap();
        let Reply::FlowsList(list) = ask(Request::FlowsList(page)).await else {
            panic!("no list")
        };
        shown(list.flows[0].target.as_ref().unwrap().site.as_ref());

        // An alert keeps the domain for its links and carries the name.
        let mut events = engine.events().subscribe(&[]);
        let item: rivulet_control::types::AttentionItem =
            serde_json::from_value(serde_json::json!({
                "key": "service_down:example.org", "level": "diagnosis",
                "conclusion_level": "tells_why", "since_ms": 1, "updated_ms": 1,
                "text": "conclusion.service_down", "kind": "service_down",
                "data": {"network": "wifi", "service": key, "outbounds": ["no"], "failure_rate": 0.5},
            }))
            .unwrap();
        inner.publish(Event::AttentionRaised(item));
        let sent = tokio::time::timeout(Duration::from_secs(5), events.recv()).await;
        let Ok(rivulet_control::Update::Event(notice)) = sent else {
            panic!("{sent:?}")
        };
        let sent = serde_json::to_value(&notice.event).unwrap();
        assert_eq!(sent["data"]["data"]["site_name"], "Example", "{sent}");
        assert_eq!(sent["data"]["data"]["service"], key);
        engine.shutdown();
    }

    #[test]
    fn only_live_application_downloads_authorize_icons() {
        let recent = crate::flows::RecentFlows::new(8);
        let mut record = observation();
        let allowed = || recent.saw_icon_source("example.org", "wifi", 10);
        recent.restored(record.clone());
        assert!(!allowed());
        record.flow.route.kernel = Some(Box::new(rivulet_control::types::KernelRoute {
            key: "service_icon.download_route".into(),
            class: "download".into(),
            decision: None,
        }));
        recent.closed(record.clone());
        assert!(!allowed());
        record.flow.route.kernel = None;
        record.flow.service = Some("atlas:example".into());
        recent.closed(record.clone());
        assert!(!allowed());
        record.flow.service = None;
        recent.closed(record);
        assert!(allowed());
        assert!(!recent.saw_icon_source("example.org", "cellular", 10));
    }

    #[test]
    fn only_canonical_public_domains_and_global_addresses() {
        for host in [
            "local",
            "a.local",
            "home.arpa",
            "router.lan",
            "a.internal",
            "x.localhost",
            "x.test",
            "x.onion",
            "x.invalid",
            "127.0.0.1",
            "0x7f.1",
            "co.uk",
            "github.io",
            "example.org.",
            "EXAMPLE.ORG",
            "a_b.org",
            "a.example.org",
            "https://example.org",
        ] {
            assert!(!public_domain(host), "{host}");
        }
        for host in [
            "example.org",
            "tenant.github.io",
            "example.co.uk",
            "xn--85x722f.com.cn",
        ] {
            assert!(public_domain(host), "{host}");
        }
        for ip in [
            "::ffff:127.0.0.1",
            "::1",
            "fe80::1",
            "fd00::1",
            "2002:7f00:1::",
            "2001:db8::1",
            "64:ff9b::a00:1",
            "0.1.2.3",
            "127.0.0.1",
            "10.0.0.1",
            "172.31.1.2",
            "169.254.169.254",
            "192.168.1.1",
            "198.18.0.1",
            "100.100.100.100",
            "192.0.2.1",
            "224.0.0.1",
            "255.255.255.255",
        ] {
            assert!(!public_ip(ip.parse().unwrap()), "{ip}");
        }
        assert!(public_ip("2606:4700:4700::1111".parse().unwrap()));
    }
}
