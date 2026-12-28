//! Read-only capture and route observations followed by one outbound probe.
use crate::{
    dispatch::{
        Chain, dns_flow_facts, explain_trace, parse_target, reason, resolve_chain, target_string,
    },
    engine::{EngineError, Inner},
    layers::now_ms,
    network::NetworkChange,
    snapshot::Snapshot,
};
use rivulet_config::rules::{Action, RejectMethod};
use rivulet_control::{
    Event,
    types::{
        CaptureStatus, DiagnoseAssumption, DiagnoseCaptureChange, DiagnoseDns, DiagnoseDnsCache,
        DiagnoseDnsQuery, DiagnoseEvent, DiagnoseEventKind, DiagnoseFailure,
        DiagnoseFailureClass as Class, DiagnoseNetwork, DiagnoseProbe, DiagnoseRequest,
        DiagnoseRoute, DiagnoseStep, Diagnosis, DnsOrigin, InsightLeg, InsightMeasure,
        InsightSegment, Network,
    },
};
use rivulet_core::reason::Reason;
use rivulet_core::{
    addr::{DomainName, Target},
    component::UdpSupport,
    error::FlowErrorKind,
    flow::FlowContext,
    tag::Tag,
};
use rivulet_dns::{AddressExplanation, CacheStatus, Dns, Selection};
use rivulet_route::{Facts, Resolution};
use std::{
    collections::{BTreeSet, VecDeque},
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const DEFAULT_PORT: u16 = 443;
const EVENT_WINDOW: Duration = Duration::from_secs(600);
const EVENT_LIMIT: usize = 512;

impl Inner {
    pub(crate) async fn diagnose(
        self: &Arc<Self>,
        request: DiagnoseRequest,
    ) -> Result<Diagnosis, EngineError> {
        let target = destination(&request.target).ok_or_else(|| {
            EngineError::InvalidRequest(
                "expected a domain or IP address with an optional port".into(),
            )
        })?;
        let network = match request.network {
            DiagnoseNetwork::Tcp => Network::Tcp,
            DiagnoseNetwork::Udp => Network::Udp,
        };

        let start = Instant::now();
        let (capture, snapshot, mut facts) = {
            let _control = self.control.lock().await;
            let snapshot = self.snapshot.load_full();
            let facts = self.destination_facts(
                &snapshot,
                target.clone(),
                network,
                None,
                request.inbound.as_deref(),
            )?;
            let inner = self.clone();
            let status = tokio::task::spawn_blocking(move || inner.read_capture()).await;
            (capture_step(start, status.ok()), snapshot, facts)
        };

        Dns::during_diagnosis(async {
            let start = Instant::now();
            let dns = match &target {
                Target::Domain(name, port) => {
                    let records = snapshot
                        .dns
                        .explain_addresses(
                            name,
                            snapshot.strategy,
                            &dns_flow_facts(&facts, *port),
                            self.env.options.resolve_timeout,
                        )
                        .await;
                    let (step, resolution) = dns_step(start, records, self.env.options.resolve_timeout);
                    facts.resolved = Some(resolution);
                    step
                }
                Target::Socket(addr) => {
                    facts.domain = self.env.reverse.peek(addr.ip());
                    skipped(start, Some(("target is an IP address", Reason::diagnose_ip_target())))
                }
            };

            let (mut route, chain) = preview(&snapshot, &mut facts, network == Network::Udp);
            if dns.failure.is_some() {
                assume(&mut route, "route-origin DNS yielded no usable addresses", Reason::diagnose_route_dns_no_addresses());
            }
            let start = Instant::now();
            let mut probe = match chain.as_ref().filter(|_| route.failure.is_none()) {
                Some(chain) => {
                    self.diagnose_probe(start, &snapshot, &facts, chain, request.network)
                        .await
                }
                None => skipped(start, Some(("routing produced no usable outbound", Reason::diagnose_no_probe_outbound()))),
            };
            // Whoever opens the target waits for its name first.
            if let Some(way) = probe.result.as_mut().and_then(|p| p.way.as_mut())
                && let Some(lookup) = dns.elapsed_us.filter(|us| *us >= 1000 && dns.skipped.is_none())
            {
                let lookup = lookup as f64 / 1000.0;
                let add = |time: &mut InsightMeasure| *time = crate::latency::once(time.now_ms.unwrap_or_default() + lookup);
                add(&mut way.response);
                match way.segments.first_mut().filter(|s| s.leg == InsightLeg::Dns) {
                    Some(dns) => add(&mut dns.time),
                    None => way.segments.insert(0, InsightSegment { leg: InsightLeg::Dns, time: crate::latency::once(lookup) }),
                }
            }
            if probe.skipped.is_none() {
                assume(&mut probe, "uses the outbound selected by the synthetic route preview", Reason::diagnose_synthetic_route());
                if capture.failure.is_some() {
                    assume(&mut probe, "device capture was not confirmed", Reason::diagnose_capture_unconfirmed());
                }
                if dns.failure.is_some() {
                    assume(
                        &mut probe,
                        "route-origin DNS failed; the outbound uses its usual resolution path",
                        Reason::diagnose_outbound_resolution(),
                    );
                }
                if request.network == DiagnoseNetwork::Tcp
                    && probe.result.as_ref().is_some_and(|p| p.tcp_connected && !p.tls_handshake)
                    && probe.failure.is_none()
                    && chain.as_ref().is_some_and(|c| crate::dispatch::is_node(&c.leaf))
                {
                    assume(
                        &mut probe,
                        "the proxy protocol may open a stream before the destination confirms the connection",
                        Reason::diagnose_proxy_stream_unconfirmed(),
                    );
                }
            }

            let start = Instant::now();
            let mut tags = BTreeSet::new();
            if let Some(route) = &route.result {
                tags.extend(route.chain.iter().map(String::as_str));
            }
            if let Some(chain) = &chain {
                tags.extend(chain.instances.iter().filter_map(|instance| {
                    snapshot
                        .config
                        .components()
                        .get(&instance.component)?
                        .detour
                        .as_ref()
                        .map(Tag::as_str)
                }));
            }
            if let Some(result) = &dns.result {
                tags.extend(
                    result
                        .queries
                        .iter()
                        .flat_map(|q| q.servers.iter().map(String::as_str)),
                );
            }
            let name = match &target {
                Target::Domain(name, _) => Some(name.as_str()),
                Target::Socket(_) => None,
            };
            let events = finished(start, self.diagnose_history.related(&tags, name), None);
            Ok(Diagnosis {
                generation: snapshot.generation.0,
                target: target_string(&target),
                network: request.network,
                inbound: request.inbound,
                capture,
                dns,
                route,
                probe,
                events,
            })
        })
        .await
    }

    async fn diagnose_probe(
        &self,
        start: Instant,
        snapshot: &Snapshot,
        facts: &Facts,
        chain: &Chain,
        network: DiagnoseNetwork,
    ) -> DiagnoseStep<DiagnoseProbe> {
        let dialer = chain.leaf.dialer();
        let (result, failure) = match (network, dialer) {
            (DiagnoseNetwork::Udp, dialer) => {
                let supported = dialer.is_some_and(|d| d.capabilities().udp != UdpSupport::None);
                (
                    DiagnoseProbe {
                        udp_supported: Some(supported),
                        ..Default::default()
                    },
                    (!supported).then(|| {
                        failure(
                            Class::Unsupported,
                            "outbound does not support UDP",
                            Reason::route_unsupported("udp".into()),
                        )
                    }),
                )
            }
            (DiagnoseNetwork::Tcp, Some(dialer)) if dialer.capabilities().tcp => {
                let mut ctx = FlowContext::new(
                    rivulet_core::flow::Network::Tcp,
                    facts
                        .inbound
                        .clone()
                        .unwrap_or_else(|| Tag::new("diagnose").expect("valid tag")),
                    SocketAddr::from(([0, 0, 0, 0], 0)),
                    facts.target.clone(),
                    snapshot.generation,
                );
                ctx.latency_probe = true;
                ctx.confirm_connect = true;
                self.diagnose_tcp(snapshot, &chain.leaf, dialer.as_ref(), ctx, &facts.target)
                    .await
            }
            (DiagnoseNetwork::Tcp, _) => (
                DiagnoseProbe::default(),
                Some(failure(
                    Class::Unsupported,
                    "outbound does not support TCP",
                    Reason::route_unsupported("tcp".into()),
                )),
            ),
        };
        finished(start, result, failure)
    }

    pub(crate) fn record_diagnose_event(&self, generation: u64, event: &Event) {
        use DiagnoseEventKind as Kind;

        let (kind, tags, message, details) = match event {
            Event::ComponentError(e) => (
                Kind::ComponentError,
                vec![e.tag.clone()],
                e.category.clone(),
                e.details.clone(),
            ),
            Event::ComponentRebuilt(e) => (
                Kind::ComponentRebuilt,
                vec![e.tag.clone()],
                e.reason.clone(),
                e.details.clone(),
            ),
            Event::SelectorChanged(e) => (
                Kind::SelectorChanged,
                vec![e.group.clone(), e.member.clone()],
                format!("{} selected {}", e.group, e.member),
                None,
            ),
            Event::GroupSwitched(e) => (
                Kind::GroupSwitched,
                std::iter::once(e.group.clone())
                    .chain(e.previous.clone())
                    .chain(e.member.clone())
                    .collect(),
                format!("{:?} selection changed: {:?}", e.network, e.reason),
                e.details.clone(),
            ),
            Event::LatencyTested(e) => (
                Kind::LatencyTested,
                vec![e.outbound.clone()],
                e.error.as_ref().map_or_else(
                    || format!("{} ms", e.cold_ms.unwrap_or_default()),
                    |error| error.message.clone(),
                ),
                e.error.as_ref().and_then(|error| error.details.clone()),
            ),
            Event::CaptureChanged(e) => (
                Kind::CaptureChanged,
                Vec::new(),
                format!(
                    "{}: desired {}, actual {}",
                    if e.external {
                        "external capture change"
                    } else {
                        "capture changed"
                    },
                    crate::capture::ways(
                        Some(e.status.desired.system_proxy),
                        Some(e.status.desired.tun)
                    ),
                    crate::capture::ways(e.status.actual.system_proxy, e.status.actual.tun),
                ),
                e.details.clone(),
            ),
            _ => return,
        };
        let capture = match event {
            Event::CaptureChanged(change) => Some(DiagnoseCaptureChange {
                desired: change.status.desired.clone(),
                actual: change.status.actual.clone(),
                mismatch: change.status.details.clone(),
            }),
            _ => None,
        };
        self.diagnose_history.record(DiagnoseEvent {
            at_ms: now_ms(),
            generation,
            kind,
            tags,
            name: None,
            message,
            details,
            capture,
        });
    }

    pub(crate) fn record_diagnose_dns_failure(
        &self,
        name: &DomainName,
        message: String,
        details: Reason,
    ) {
        self.diagnose_history.record(DiagnoseEvent {
            at_ms: now_ms(),
            generation: self.snapshot.load().generation.0,
            kind: DiagnoseEventKind::DnsFailed,
            tags: Vec::new(),
            name: Some(name.as_str().into()),
            message,
            details: Some(details),
            capture: None,
        });
    }

    pub(crate) fn record_diagnose_network_change(&self, change: NetworkChange) {
        let message = match change {
            NetworkChange::Interface => "default network interface changed",
            NetworkChange::Address => "network interface addresses changed",
            NetworkChange::Resumed => "system resumed",
        };
        self.diagnose_history.record(DiagnoseEvent {
            at_ms: now_ms(),
            generation: self.snapshot.load().generation.0,
            kind: DiagnoseEventKind::NetworkChanged,
            tags: Vec::new(),
            name: None,
            message: message.into(),
            details: None,
            capture: None,
        });
    }
}

fn capture_step(start: Instant, status: Option<CaptureStatus>) -> DiagnoseStep<CaptureStatus> {
    let Some(status) = status else {
        return DiagnoseStep {
            failure: Some(failure(
                Class::CaptureUnknown,
                "could not read capture state",
                Reason::capture_read_failed(),
            )),
            ..skipped(start, None)
        };
    };
    let actual = &status.actual;
    let class = if actual.system_proxy.is_none() || actual.tun.is_none() {
        Some(Class::CaptureUnknown)
    } else if actual.system_proxy != Some(status.desired.system_proxy)
        || actual.tun != Some(status.desired.tun)
        || status.reason.is_some()
    {
        Some(Class::CaptureMismatch)
    } else {
        None
    };
    let failure = class.map(|class| {
        let message = status
            .reason
            .as_deref()
            .unwrap_or("capture could not be confirmed");
        failure(
            class,
            message,
            status
                .details
                .clone()
                .unwrap_or_else(Reason::capture_read_failed),
        )
    });
    finished(start, status, failure)
}

fn destination(text: &str) -> Option<Target> {
    let literal = text
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(text);
    if let Ok(ip) = literal.parse::<IpAddr>() {
        return Some(Target::Socket(SocketAddr::new(ip, DEFAULT_PORT)));
    }
    let target = parse_target(text).or_else(|| {
        DomainName::new(text)
            .ok()
            .map(|name| Target::Domain(name, DEFAULT_PORT))
    })?;
    match &target {
        Target::Domain(_, 0) => None,
        Target::Socket(addr) if addr.port() == 0 => None,
        _ => Some(target),
    }
}

fn dns_step(
    start: Instant,
    records: Vec<AddressExplanation>,
    timeout: Duration,
) -> (DiagnoseStep<DiagnoseDns>, Resolution) {
    let mut queries = Vec::with_capacity(records.len());
    let mut addresses = Vec::new();
    let mut first_error = None;
    let mut answered = false;
    for record in records {
        let view = record.explanation;
        let server = match &view.selection {
            Some(Selection::Server { server }) => Some(server.to_string()),
            _ => None,
        };
        let mut query = DiagnoseDnsQuery {
            query_type: record.family.to_string(),
            hosts: view
                .hosts
                .and_then(|hosts| serde_json::to_value(hosts).ok()),
            rules: view.rules,
            server,
            answer_server: view
                .group
                .as_ref()
                .and_then(rivulet_dns::GroupReport::answer_server)
                .map(Tag::to_string),
            servers: view
                .servers
                .into_iter()
                .map(|s| s.info.tag.to_string())
                .collect(),
            cache: view.cache.map(|cache| match cache {
                CacheStatus::Hit => DiagnoseDnsCache::Hit,
                CacheStatus::Miss => DiagnoseDnsCache::Miss,
                CacheStatus::Stale => DiagnoseDnsCache::Stale,
                CacheStatus::Merged => DiagnoseDnsCache::Merged,
            }),
            rcode: view.result.rcode,
            addresses: Vec::new(),
            failure: None,
        };
        match record.result {
            Ok(ips) => {
                answered = true;
                addresses.extend(&ips);
                query.addresses = ips;
            }
            Err(e) => {
                let class = match e.kind {
                    FlowErrorKind::Timeout => Class::Timeout,
                    FlowErrorKind::Rejected | FlowErrorKind::Dropped => Class::Rejected,
                    _ => Class::Dns,
                };
                let (message, details) = match view.selection {
                    Some(Selection::None) => {
                        ("no DNS server selected".into(), Reason::dns_no_server())
                    }
                    Some(Selection::Reject { method }) => (
                        format!("DNS policy rejected the lookup ({method})"),
                        Reason::dns_rejected(method.to_string()),
                    ),
                    _ => match &query.rcode {
                        Some(rcode) => (rcode.clone(), Reason::dns_response_error(rcode.clone())),
                        None => {
                            let details = if class == Class::Timeout {
                                Reason::dns_timeout(crate::latency::millis(timeout))
                            } else {
                                Reason::dns_failed()
                            };
                            (crate::logs::error_category(&e), details)
                        }
                    },
                };
                let failure = failure(class, message, e.reason().cloned().unwrap_or(details));
                first_error.get_or_insert((e.kind, failure.clone()));
                query.failure = Some(failure);
            }
        }
        queries.push(query);
    }
    let (resolution, failure) = if !addresses.is_empty() {
        (Resolution::Addresses(addresses.clone()), None)
    } else if let Some((kind, why)) = first_error.filter(|_| !answered) {
        (Resolution::Failed(kind), Some(why))
    } else {
        (
            Resolution::NoRecords,
            Some(failure(
                Class::NoAddresses,
                "DNS returned no addresses",
                Reason::dns_no_addresses(),
            )),
        )
    };
    (
        finished(
            start,
            DiagnoseDns {
                origin: DnsOrigin::Route,
                addresses,
                queries,
            },
            failure,
        ),
        resolution,
    )
}

fn preview(
    snapshot: &Snapshot,
    facts: &mut Facts,
    udp: bool,
) -> (DiagnoseStep<DiagnoseRoute>, Option<Chain>) {
    let start = Instant::now();
    facts.process_unavailable = Some("process_unavailable_in_diagnosis");
    let (trace, _, decision) = explain_trace(&snapshot.route_table, facts);
    let mut result = DiagnoseRoute {
        rule: decision.as_ref().and_then(|d| d.rule),
        rule_name: None,
        outbound: None,
        chain: Vec::new(),
        reject: None,
        trace,
    };
    if let Some(i) = result.rule {
        result.rule_name = snapshot.config.route().policy.rules[i].name.clone();
    }
    let mut chain = None;
    let error = match decision.as_ref().and_then(|d| d.action.as_ref()) {
        Some(Action::Reject(method)) => {
            result.reject = Some(if *method == RejectMethod::Drop {
                rivulet_control::RejectMethod::Drop
            } else {
                rivulet_control::RejectMethod::Default
            });
            Some(failure(
                Class::Rejected,
                format!(
                    "rejected by {}",
                    reason(snapshot, decision.as_ref().unwrap(), &[])
                ),
                Reason::route_rule_rejected(result.rule, result.rule_name.clone()),
            ))
        }
        Some(Action::Route(tag)) => {
            match resolve_chain(snapshot, tag, Some(&facts.target), udp, false) {
                Ok(selected) => {
                    result.outbound = Some(selected.leaf.component.tag.to_string());
                    result.chain = selected.tags.iter().map(Tag::to_string).collect();
                    let blocked = selected.leaf.is_block().then(|| {
                        failure(
                            Class::Rejected,
                            format!("block outbound '{}'", selected.leaf.component.tag),
                            Reason::route_blocked(selected.leaf.component.tag.to_string()),
                        )
                    });
                    chain = Some(selected);
                    blocked
                }
                Err(e) => {
                    result.chain.push(tag.to_string());
                    Some(failure(
                        if e.refusal.is_some() {
                            Class::Unsupported
                        } else {
                            Class::OutboundUnavailable
                        },
                        e.error.to_string(),
                        e.refusal
                            .map(|(_, details)| details)
                            .unwrap_or_else(|| Reason::route_outbound_unavailable(tag.to_string())),
                    ))
                }
            }
        }
        _ => Some(failure(
            Class::NoRoute,
            "no route selected",
            Reason::route_no_route(),
        )),
    };
    let mut step = finished(start, result, error);
    assume(
        &mut step,
        "payload sniffing and process information are unavailable in diagnosis",
        Reason::diagnose_route_context_unavailable(),
    );
    (step, chain)
}

fn assume<T>(step: &mut DiagnoseStep<T>, message: &str, details: Reason) {
    step.assumptions.push(message.into());
    step.assumption_details
        .get_or_insert_with(Vec::new)
        .push(DiagnoseAssumption {
            message: message.into(),
            details,
        });
}

fn failure(class: Class, message: impl Into<String>, reason: Reason) -> DiagnoseFailure {
    DiagnoseFailure {
        class,
        message: message.into(),
        details: Some(reason),
    }
}

fn finished<T>(start: Instant, result: T, failure: Option<DiagnoseFailure>) -> DiagnoseStep<T> {
    DiagnoseStep {
        result: Some(result),
        failure,
        ..skipped(start, None)
    }
}

fn skipped<T>(start: Instant, reason: Option<(&str, Reason)>) -> DiagnoseStep<T> {
    let elapsed = start.elapsed();
    let (skipped, skip_details) = reason.unzip();
    DiagnoseStep {
        elapsed_ms: elapsed.as_millis() as u64,
        elapsed_us: Some(crate::latency::micros(elapsed)),
        skipped: skipped.map(str::to_owned),
        skip_details,
        assumptions: Vec::new(),
        assumption_details: None,
        result: None,
        failure: None,
    }
}

#[derive(Default)]
pub(crate) struct History(Mutex<VecDeque<(Instant, DiagnoseEvent)>>);

impl History {
    fn record(&self, event: DiagnoseEvent) {
        let mut events = self.0.lock().unwrap();
        while events
            .front()
            .is_some_and(|(at, _)| at.elapsed() > EVENT_WINDOW)
        {
            events.pop_front();
        }
        if events.len() == EVENT_LIMIT {
            events.pop_front();
        }
        events.push_back((Instant::now(), event));
    }

    fn related(&self, tags: &BTreeSet<&str>, name: Option<&str>) -> Vec<DiagnoseEvent> {
        let now = now_ms();
        let cutoff = now.saturating_sub(EVENT_WINDOW.as_secs() * 1000);
        let mut events: Vec<_> = self
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|(at, event)| {
                at.elapsed() <= EVENT_WINDOW
                    && (cutoff..=now).contains(&event.at_ms)
                    && (matches!(
                        event.kind,
                        DiagnoseEventKind::NetworkChanged | DiagnoseEventKind::CaptureChanged
                    ) || event.name.as_deref().is_some_and(|n| Some(n) == name)
                        || event.tags.iter().any(|tag| tags.contains(tag.as_str())))
            })
            .map(|(_, event)| event.clone())
            .collect();
        events.sort_by_key(|event| event.at_ms);
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Engine, EngineOptions, Registry};
    use rivulet_control::types::{CaptureActual, CaptureSettings};

    #[test]
    fn destination_defaults_and_normalizes() {
        for (input, expected) in [
            ("Example.Test.", "example.test:443"),
            ("127.0.0.1", "127.0.0.1:443"),
            ("::1", "[::1]:443"),
            ("[::1]:8443", "[::1]:8443"),
            ("example.test:53", "example.test:53"),
        ] {
            assert_eq!(target_string(&destination(input).unwrap()), expected);
        }
        for invalid in ["", "http://example.test", "example.test:0", "[[::1]]"] {
            assert!(destination(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn capture_failures_keep_the_observation() {
        let status = CaptureStatus {
            device_name: None,
            platform_controlled: false,
            standby: false,
            desired: CaptureSettings {
                tun: true,
                ..CaptureSettings::default()
            },
            actual: CaptureActual {
                system_proxy: Some(false),
                tun: Some(false),
            },
            reason: Some("TUN interface is missing".into()),
            details: None,
            system_proxy: None,
            tun: None,
        };
        let step = capture_step(Instant::now(), Some(status));
        assert_eq!(step.result.unwrap().actual.tun, Some(false));
        assert_eq!(step.failure.unwrap().class, Class::CaptureMismatch);
        assert!(step.skipped.is_none());
        let step = capture_step(Instant::now(), None);
        assert_eq!(step.failure.unwrap().class, Class::CaptureUnknown);
    }

    #[tokio::test]
    async fn empty_hosts_and_missing_server_have_distinct_failure_classes() {
        use rivulet_core::component::ResolveStrategy;
        use rivulet_dns::{Cache, DnsOptions, FlowFacts};

        let dns = Dns::new(
            &rivulet_config::rules::Policy::default(),
            &Default::default(),
            Default::default(),
            Default::default(),
            Cache::new(Default::default()),
            DnsOptions {
                hosts: [("empty.test".into(), Vec::new())].into(),
                ..Default::default()
            },
        )
        .unwrap();
        for (name, class) in [
            ("empty.test", Class::NoAddresses),
            ("missing.test", Class::Dns),
        ] {
            let records = dns
                .explain_addresses(
                    &DomainName::new(name).unwrap(),
                    ResolveStrategy::Ipv4Only,
                    &FlowFacts::default(),
                    Duration::from_secs(1),
                )
                .await;
            let (step, resolution) = dns_step(Instant::now(), records, Duration::from_secs(1));
            assert_eq!(step.failure.unwrap().class, class);
            assert!(step.result.unwrap().addresses.is_empty());
            assert!(resolution.ips().is_empty());
        }
    }

    #[tokio::test]
    async fn capture_changes_are_related_until_the_window_expires() {
        use crate::{Engine, EngineOptions, Registry};
        use rivulet_control::types::CaptureChange;

        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::start(
            Registry::new(),
            EngineOptions::new(dir.path().join("state"), dir.path().join("cache")),
            r#"{"nodes":[{"type":"direct","name":"direct"}],"final":"direct"}"#,
        )
        .await
        .unwrap();
        let event = || {
            Event::CaptureChanged(Box::new(CaptureChange {
                external: true,
                details: Some(Reason::capture_external_change()),
                status: CaptureStatus {
                    device_name: None,
                    platform_controlled: false,
                    standby: false,
                    desired: CaptureSettings {
                        tun: true,
                        ..CaptureSettings::default()
                    },
                    actual: CaptureActual {
                        system_proxy: Some(false),
                        tun: Some(false),
                    },
                    reason: Some("there is no active TUN inbound".into()),
                    details: Some(Reason::capture_no_tun()),
                    system_proxy: None,
                    tun: None,
                },
            }))
        };
        engine.inner.publish(event());
        engine
            .inner
            .diagnose_history
            .0
            .lock()
            .unwrap()
            .back_mut()
            .unwrap()
            .1
            .at_ms -= (EVENT_WINDOW.as_secs() + 1) * 1000;
        engine.inner.publish(event());
        let diagnosis = engine
            .inner
            .diagnose(DiagnoseRequest {
                target: "127.0.0.1".into(),
                network: DiagnoseNetwork::Udp,
                inbound: None,
            })
            .await
            .unwrap();
        let events = diagnosis.events.result.unwrap();
        assert_eq!(events.len(), 1);
        assert!(matches!(events[0].kind, DiagnoseEventKind::CaptureChanged));
        assert_eq!(events[0].generation, diagnosis.generation);
        let wire = serde_json::to_value(&events[0]).unwrap();
        assert_eq!(
            wire["capture"],
            serde_json::json!({
                "desired": {"system_proxy": false, "tun": true},
                "actual": {"system_proxy": false, "tun": false},
                "mismatch": {"code": "capture.no_tun", "params": {}}
            })
        );
        assert_eq!(
            events[0].message,
            "external capture change: desired system proxy off, TUN on, actual system proxy off, TUN off"
        );
        assert_eq!(
            diagnosis.events.elapsed_us.unwrap() / 1000,
            diagnosis.events.elapsed_ms
        );
    }

    #[tokio::test]
    async fn a_probe_tells_the_way_it_went() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::start(
            Registry::new(),
            EngineOptions::new(dir.path().join("state"), dir.path().join("cache")),
            r#"{"nodes":[{"type":"direct","name":"direct"}],"final":"direct"}"#,
        )
        .await
        .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let probe = |target: String| async {
            engine
                .inner
                .diagnose(DiagnoseRequest {
                    target,
                    network: DiagnoseNetwork::Tcp,
                    inbound: None,
                })
                .await
                .unwrap()
                .probe
        };
        let way = probe(address.to_string())
            .await
            .result
            .unwrap()
            .way
            .unwrap();
        assert_eq!(way.outbound, "direct");
        // Nothing is asked over a port that is not HTTPS: the time is that of connecting.
        let legs: Vec<_> = way.segments.iter().map(|s| s.leg).collect();
        assert_eq!(legs, [InsightLeg::Site]);
        let parts: f64 = way.segments.iter().filter_map(|s| s.time.now_ms).sum();
        assert!(
            (parts - way.response.now_ms.unwrap()).abs() < 1e-6,
            "{way:?}"
        );
        drop(listener);
        let closed = probe(address.to_string()).await;
        assert!(closed.failure.is_some() && closed.result.unwrap().way.is_none());
    }

    #[test]
    fn related_events_include_network_and_filter_by_age_tag_or_name() {
        use DiagnoseEventKind as Kind;

        let history = History::default();
        let record = |generation, kind, tags, name, message: &str, details| {
            history.record(DiagnoseEvent {
                at_ms: now_ms(),
                generation,
                kind,
                tags,
                name,
                message: message.into(),
                details,
                capture: None,
            });
        };
        record(
            1,
            Kind::ComponentError,
            vec!["node".into()],
            None,
            "refused",
            Some(Reason::outbound_connect_refused()),
        );
        record(
            1,
            Kind::ComponentError,
            vec!["other".into()],
            None,
            "io",
            Some(Reason::outbound_io()),
        );
        record(2, Kind::NetworkChanged, vec![], None, "interface", None);
        record(
            2,
            Kind::DnsFailed,
            vec![],
            Some("target.test".into()),
            "timeout",
            Some(Reason::dns_timeout(5000)),
        );
        history.0.lock().unwrap()[0].1.at_ms -= (EVENT_WINDOW.as_secs() + 1) * 1000;
        let related = history.related(&BTreeSet::from(["node"]), Some("target.test"));
        assert_eq!(related.len(), 2);
        assert!(matches!(related[0].kind, Kind::NetworkChanged));
        assert!(matches!(related[1].kind, Kind::DnsFailed));
    }
}
