//! Real HTTPS over the fake outbound and endpoint. DNS is entirely local.
use super::*;
use base64ct::{Base64, Encoding};
use rivulet_control::types::{InsightIcon, InsightIconQuery};
use tokio::io::{AsyncBufReadExt, BufReader};

const DAY: u64 = 24 * 60;

fn profile(ip: &str) -> String {
    let mut cfg: serde_json::Value = serde_json::from_str(&config()).unwrap();
    cfg["dns"] = json!({"hosts": {"example.org": [ip], "www.example.org": [ip]}});
    cfg["rules"] = json!([{"domain_suffix": "example.org", "to": "b"}]);
    cfg.to_string()
}

/// Visits go through the proxy `b`; the kernel's icon requests, which
/// come from no inbound, go to `to`. The endpoint `m` reaches its peers by IP.
fn icons_through(to: &str, ip: &str) -> String {
    let mut cfg: serde_json::Value = serde_json::from_str(&profile(ip)).unwrap();
    cfg["endpoints"] = json!([{"type": "fake", "name": "m", "listen": "E1", "label": "m"}]);
    cfg["rules"] = json!([
        {"inbound": "in", "domain_suffix": "example.org", "to": "b"},
        {"domain_suffix": "example.org", "to": to},
    ]);
    cfg.to_string()
}

fn png(color: u8) -> Vec<u8> {
    let mut buffer = io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(32, 32, image::Rgba([color, 0, 0, 255]))
        .write_to(&mut buffer, image::ImageFormat::Png)
        .unwrap();
    buffer.into_inner()
}

fn request() -> Request {
    Request::InsightIconMethod(InsightIconQuery {
        service: "example.org".into(),
    })
}

impl Scenario {
    async fn visit(&self, minute: u64) {
        self.at(minute);
        self.exchange(&domain("media.example.org", 443), 1, false)
            .await;
    }

    async fn icon(&self) -> InsightIcon {
        let Ok(Reply::InsightIconMethod(icon)) = self.f.engine.handle(request()).await else {
            panic!("icon request refused")
        };
        assert_eq!(icon.service.as_deref(), Some("example.org"));
        assert_eq!(icon.domain, "example.org");
        icon
    }

    // The icon reply deliberately has no site name.
    fn saved_site_name(&self) -> Option<String> {
        let file = self.f.dir.path().join("state/site-names.json");
        let names: serde_json::Value = serde_json::from_slice(&std::fs::read(file).ok()?).unwrap();
        names["sites"]["example.org"]["name"]
            .as_str()
            .map(str::to_owned)
    }

    /// Answers one request through the proxy `b`, which receives the host
    /// name: the node resolves it, whatever the kernel's DNS answers.
    async fn respond(
        &self,
        tls: &rivulet_tls::ServerConfig,
        path: &str,
        status: u16,
        headers: &str,
        body: &[u8],
    ) -> String {
        let (outbound, target, head) = self.serve(tls, path, status, headers, body).await;
        assert_eq!(outbound, "b");
        let host = head
            .lines()
            .find_map(|line| line.strip_prefix("host: "))
            .unwrap();
        assert_eq!(target, domain(host, 443));
        head
    }

    /// Answers for the home page, read once the icon is there: it calls the
    /// site `name`.
    async fn home(&self, tls: &rivulet_tls::ServerConfig, name: &str) {
        let page = format!("<head><meta property=og:site_name content='{name}'></head>");
        self.respond(tls, "/", 200, "", page.as_bytes()).await;
    }

    /// Answers the next request on any fake outbound: which, its target
    /// and the request head.
    async fn serve(
        &self,
        tls: &rivulet_tls::ServerConfig,
        path: &str,
        status: u16,
        headers: &str,
        body: &[u8],
    ) -> (String, Target, String) {
        let remote = self.f.hub.remote().await;
        let (outbound, target) = (remote.name.clone(), remote.target.clone());
        let mut io = BufReader::new(tls.accept(remote.io).await.unwrap());
        let mut head = String::new();
        while !head.ends_with("\r\n\r\n") {
            assert!(io.read_line(&mut head).await.unwrap() > 0);
        }
        assert_eq!(head.lines().next().unwrap(), format!("GET {path} HTTP/1.1"));
        let response = format!(
            "HTTP/1.1 {status} test\r\n{headers}content-length: {}\r\n\r\n",
            body.len()
        );
        io.write_all(response.as_bytes()).await.unwrap();
        io.write_all(body).await.unwrap();
        io.flush().await.unwrap();
        (outbound, target, head)
    }

    /// The icon request's flows that ended since `events` began.
    async fn icon_ends(
        &self,
        events: &mut rivulet_control::EventSubscription,
    ) -> Vec<rivulet_control::FlowEnd> {
        let mut ends = Vec::new();
        while let Ok(update) = tokio::time::timeout(Duration::from_millis(200), events.recv()).await
        {
            let Update::Event(rivulet_control::Notice {
                event: Event::FlowClosed(end),
                ..
            }) = update
            else {
                continue;
            };
            if end
                .route
                .kernel
                .as_ref()
                .is_some_and(|k| k.key == "service_icon.download_route")
            {
                assert_eq!(end.route.outbound, "direct");
                let origin = end.origin.as_ref().unwrap();
                assert_eq!(
                    (origin.kind, origin.key.as_str()),
                    (rivulet_control::types::FlowOriginKind::Rivulet, "icons")
                );
                ends.push(end);
            }
        }
        ends
    }
}

/// It is among the active flows, and told apart from what the user opened.
#[tokio::test]
async fn a_request_counts_as_the_kernels_own_flow() {
    let s = Scenario::configured(&profile("8.8.4.4"), |_| {}).await;
    s.visit(0).await;
    let stats = async || {
        let Ok(Reply::StatsGet(stats)) =
            s.f.engine
                .handle(Request::StatsGet(Default::default()))
                .await
        else {
            panic!("stats.get failed")
        };
        (stats.active_flows, stats.own_flows)
    };
    let (all, own) = stats().await;
    assert_eq!(own, 0);
    tokio::select! {
        icon = s.icon() => panic!("{icon:?}"),
        during = async {
            let _held = s.f.hub.remote().await;
            stats().await
        } => assert_eq!(during, (all + 1, 1)),
    }
}

#[tokio::test]
async fn single_flight_restart_conditional_refresh_and_stale_fallback() {
    let (ca, tls) = https::tls(&[b"http/1.1"]);
    let cfg = profile("8.8.4.4");
    let s = Scenario::configured(&cfg, |o| o.download_ca_pem = Some(ca.clone())).await;
    assert!(s.f.engine.handle(request()).await.is_err());
    s.visit(0).await;
    let first = png(20);
    let validators = "etag: \"one\"\r\nlast-modified: Mon, 01 Jan 2024 00:00:00 GMT\r\n";
    let (a, b, ()) = tokio::join!(s.icon(), s.icon(), async {
        s.respond(&tls, "/apple-touch-icon.png", 404, "", &[]).await;
        s.respond(
            &tls,
            "/",
            200,
            "",
            br#"<head>
            <meta property="og:site_name" content="Example">
            <link rel=apple-touch-icon href=/apple-touch-icon.png>
            <link rel=icon sizes=32x32 href=/small.png>
            <link href="//other.example.org/not-allowed" sizes=512x512 rel=icon>
            <LINK href='/large.png' sizes="16x16 180x180" rel="shortcut ICON">
            </head>"#,
        )
        .await;
        s.respond(&tls, "/large.png", 302, "location: /v1.png\r\n", &[])
            .await;
        s.respond(&tls, "/v1.png", 200, validators, &first).await;
    });
    assert_eq!(a.image, Some(Base64::encode_string(&first)));
    assert_eq!(a.image, b.image);
    assert_eq!(a.verified_ms, Some(s.hour));
    assert_eq!(s.saved_site_name().as_deref(), Some("Example"));

    // The kept icon and name do not grant access to this fresh engine.
    s.f.stop().await;
    let mut opts = listener_options(&s.f.dir);
    opts.platform = Some(Platform::new(Arc::new(|_| Ok(())), None, wifi()));
    opts.download_ca_pem = Some(ca);
    let clock = s.now.clone();
    opts.clock = Some(Clock(Arc::new(move || clock.load(Ordering::SeqCst))));
    let engine = rivulet_engine::Engine::start(s.f.hub.registry(), opts, &cfg)
        .await
        .unwrap();
    let s = Scenario {
        f: Fixture { engine, ..s.f },
        ..s
    };
    s.network().await;
    assert!(s.services().await.activity.is_empty());
    assert!(s.f.engine.handle(request()).await.is_err());
    s.visit(14 * DAY - 1).await;
    let cached = tokio::time::timeout(Duration::from_secs(1), s.icon())
        .await
        .unwrap();
    assert_eq!(cached.image, a.image);
    assert_eq!(cached.verified_ms, a.verified_ms);
    assert_eq!(s.saved_site_name().as_deref(), Some("Example"));
    s.at(14 * DAY);
    let (current, head) = tokio::join!(s.icon(), async {
        let head = s.respond(&tls, "/v1.png", 304, "", &[]).await;
        // The icon is the same, the name is not.
        s.home(&tls, "Renamed").await;
        head
    });
    assert!(head.contains("if-none-match: \"one\""));
    assert!(head.contains("if-modified-since: Mon, 01 Jan 2024"));
    assert_eq!(current.image, a.image);
    assert_eq!(s.saved_site_name().as_deref(), Some("Renamed"));
    assert_eq!(current.verified_ms, Some(s.hour + 14 * DAY * MINUTE));
    s.visit(28 * DAY).await;
    let second = png(240);
    let (changed, head) = tokio::join!(s.icon(), async {
        let image = "etag: \"two\"\r\n";
        let head = s.respond(&tls, "/v1.png", 200, image, &second).await;
        for host in ["example.org", "www.example.org"] {
            let head = s.respond(&tls, "/", 404, "", &[]).await;
            assert!(head.contains(&format!("host: {host}\r\n")));
        }
        head
    });
    // A page that does not answer takes no name away.
    assert_eq!(s.saved_site_name().as_deref(), Some("Renamed"));
    assert!(head.contains("if-none-match: \"one\""));
    assert_eq!(changed.image, Some(Base64::encode_string(&second)));
    assert_eq!(changed.verified_ms, Some(s.hour + 28 * DAY * MINUTE));

    s.visit(42 * DAY).await;
    let (stale, ()) = tokio::join!(s.icon(), async {
        let head = s
            .respond(&tls, "/v1.png", 200, "", b"<html>broken</html>")
            .await;
        assert!(head.contains("if-none-match: \"two\""));
        assert!(!head.contains("if-modified-since"));
        let head = s.respond(&tls, "/apple-touch-icon.png", 429, "", &[]).await;
        assert!(!head.contains("if-none-match"));
    });
    assert_eq!(stale.image, changed.image);
    assert_eq!(stale.verified_ms, changed.verified_ms);
    s.at(42 * DAY + 4);
    assert_eq!(s.icon().await.image, changed.image);
    s.at(42 * DAY + 5);
    let (retry, ()) = tokio::join!(s.icon(), async {
        s.respond(&tls, "/v1.png", 304, "", &[]).await;
        s.home(&tls, "Renamed").await;
    });
    assert_eq!(retry.image, changed.image);
    assert_eq!(retry.verified_ms, Some(s.hour + (42 * DAY + 5) * MINUTE));
}

#[tokio::test]
async fn negative_cache_then_www_fallback_without_cross_site_redirects() {
    let (ca, tls) = https::tls(&[b"http/1.1"]);
    let s = Scenario::configured(&profile("8.8.4.4"), |o| o.download_ca_pem = Some(ca)).await;
    s.visit(0).await;
    let (missing, ()) = tokio::join!(s.icon(), async {
        for host in ["example.org", "www.example.org"] {
            let head = s
                .respond(
                    &tls,
                    "/apple-touch-icon.png",
                    302,
                    "location: https://localhost/x\r\n",
                    &[],
                )
                .await;
            assert!(head.contains(&format!("host: {host}\r\n")));
            if host == "www.example.org" {
                s.respond(
                    &tls,
                    "/",
                    200,
                    "",
                    b"<head><meta name=application-name content=Example></head>",
                )
                .await;
            } else {
                s.respond(&tls, "/", 404, "", &[]).await;
            }
            s.respond(&tls, "/favicon.ico", 404, "", &[]).await;
        }
    });
    assert!(missing.image.is_none());
    assert!(missing.verified_ms.is_none());
    assert_eq!(s.saved_site_name().as_deref(), Some("Example"));
    s.visit(DAY - 1).await;
    assert!(
        tokio::time::timeout(Duration::from_secs(1), s.icon())
            .await
            .unwrap()
            .image
            .is_none()
    );
    s.at(DAY);
    let bytes = png(100);
    let (found, ()) = tokio::join!(s.icon(), async {
        for path in ["/apple-touch-icon.png", "/", "/favicon.ico"] {
            s.respond(&tls, path, 404, "", &[]).await;
        }
        let head = s
            .respond(&tls, "/apple-touch-icon.png", 200, "", &bytes)
            .await;
        assert!(head.contains("host: www.example.org\r\n"));
        s.respond(&tls, "/", 200, "", b"<head></head>").await;
    });
    assert_eq!(found.image, Some(Base64::encode_string(&bytes)));
    assert_eq!(s.saved_site_name().as_deref(), Some("Example"));
}

#[tokio::test]
async fn conflicting_root_and_www_names_are_not_saved() {
    let (ca, tls) = https::tls(&[b"http/1.1"]);
    let s = Scenario::configured(&profile("8.8.4.4"), |o| o.download_ca_pem = Some(ca)).await;
    s.visit(0).await;
    let (icon, ()) = tokio::join!(s.icon(), async {
        for name in ["First", "Second"] {
            let html = format!("<head><meta property=og:site_name content={name}></head>");
            s.respond(&tls, "/apple-touch-icon.png", 404, "", &[]).await;
            s.respond(&tls, "/", 200, "", html.as_bytes()).await;
            s.respond(&tls, "/favicon.ico", 404, "", &[]).await;
        }
    });
    assert!(icon.image.is_none());
    assert_eq!(s.saved_site_name(), None);
}

#[tokio::test]
async fn only_root_to_root_redirects_can_supply_a_name_without_changing_icon_links() {
    let (ca, tls) = https::tls(&[b"http/1.1"]);
    let bytes = png(51);
    let html =
        b"<head><meta property=og:site_name content=Example><link rel=icon href=/logo></head>";
    for path in ["/", "/?next=user", "/login"] {
        let s = Scenario::configured(&profile("8.8.4.4"), |o| {
            o.download_ca_pem = Some(ca.clone())
        })
        .await;
        s.visit(0).await;
        let (icon, ()) = tokio::join!(s.icon(), async {
            s.respond(&tls, "/apple-touch-icon.png", 404, "", &[]).await;
            let location = format!("location: https://www.example.org{path}\r\n");
            s.respond(&tls, "/", 302, &location, &[]).await;
            let page = if path == "/login" {
                s.respond(&tls, path, 302, "location: /\r\n", &[]).await;
                "/"
            } else {
                path
            };
            s.respond(&tls, page, 200, "", html).await;
            s.respond(&tls, "/logo", 200, "", &bytes).await;
        });
        assert!(icon.image.is_some());
        assert_eq!(
            s.saved_site_name().as_deref(),
            (path == "/").then_some("Example")
        );
    }
}

#[tokio::test]
async fn a_proxy_resolves_icon_hosts_at_the_node_despite_polluted_local_dns() {
    let (ca, tls) = https::tls(&[b"http/1.1"]);
    // The kernel's DNS answers with another site's public address.
    let cfg = profile("157.240.7.20");
    let s = Scenario::configured(&cfg, |o| o.download_ca_pem = Some(ca)).await;
    s.visit(0).await;
    let bytes = png(77);
    let (icon, head) = tokio::join!(s.icon(), async {
        let path = "/apple-touch-icon.png";
        let head = s.respond(&tls, path, 200, "", &bytes).await;
        s.home(&tls, "Example").await;
        head
    });
    assert!(head.contains("host: example.org\r\n"));
    assert_eq!(icon.image, Some(Base64::encode_string(&bytes)));
}

#[tokio::test]
async fn an_endpoint_reaching_peers_by_ip_gets_a_pinned_public_address() {
    let (ca, tls) = https::tls(&[b"http/1.1"]);
    let s = Scenario::configured(&icons_through("m", "8.8.4.4"), |o| {
        o.download_ca_pem = Some(ca)
    })
    .await;
    s.visit(0).await;
    let bytes = png(88);
    let (icon, (outbound, target, _)) = tokio::join!(s.icon(), async {
        let path = "/apple-touch-icon.png";
        let image = s.serve(&tls, path, 200, "", &bytes).await;
        s.serve(&tls, "/", 200, "", b"<head></head>").await;
        image
    });
    assert_eq!(outbound, "m");
    assert_eq!(target, socket("8.8.4.4:443"));
    assert!(icon.image.is_some());

    let s = Scenario::configured(&icons_through("m", "127.0.0.1"), |_| {}).await;
    s.visit(0).await;
    tokio::select! {
        icon = s.icon() => assert!(icon.image.is_none()),
        remote = s.f.hub.remote() => panic!("unexpected connect to {:?}", remote.target),
    }
}

#[tokio::test]
async fn direct_refuses_private_tun_and_fake_ip_answers_before_dialing() {
    let tun = PlatformNetwork {
        prefixes: Some(vec!["8.8.4.0/24".parse().unwrap()]),
        ..wifi()
    };
    let mut fake: serde_json::Value =
        serde_json::from_str(&icons_through("direct", "8.8.4.4")).unwrap();
    fake["dns"]["servers"] =
        json!([{"type": "fakeip", "name": "fake", "inet4_range": "8.8.4.0/24"}]);
    fake["dns"]["final"] = json!("fake");
    for (cfg, network) in [
        (icons_through("direct", "127.0.0.1"), wifi()),
        (icons_through("direct", "8.8.4.4"), tun),
        (fake.to_string(), wifi()),
    ] {
        let s = Scenario::configured(&cfg, |o| {
            o.platform = Some(Platform::new(Arc::new(|_| Ok(())), None, network));
        })
        .await;
        s.visit(0).await;
        let mut events = s.f.engine.events().subscribe(&[EventKind::FlowClosed]);
        assert!(s.icon().await.image.is_none());
        let ends = s.icon_ends(&mut events).await;
        assert!(!ends.is_empty());
        for end in ends {
            // Ended like an app's flow that its outbound refused.
            let error = end.error.unwrap_or_default();
            assert!(error.contains("no public icon address"), "{error}");
            assert_eq!(end.reason, rivulet_control::FlowEndReason::Error);
            assert_eq!(
                end.details.unwrap().code.as_str(),
                "outbound.connect_refused"
            );
            assert_eq!(
                end.timing.unwrap().failed_stage,
                Some(rivulet_control::types::TimingStage::Connect)
            );
        }
    }
}

#[tokio::test]
async fn negative_entries_from_before_proxy_resolution_do_not_delay_a_fetch() {
    let (ca, tls) = https::tls(&[b"http/1.1"]);
    let s = Scenario::configured(&profile("8.8.4.4"), |o| o.download_ca_pem = Some(ca)).await;
    let old = s.f.dir.path().join("cache/icons-v1");
    std::fs::create_dir_all(&old).unwrap();
    let hash: String = rivulet_tls::crypto::blake3_hash(&[b"example.org"])
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    // "Not found" a minute ago, which would wait a day.
    let missing = json!({"asset": null, "verified": 0, "checked": s.hour, "wait": DAY * MINUTE, "failures": 0});
    std::fs::write(old.join(format!("{hash}.json")), missing.to_string()).unwrap();
    s.visit(1).await;
    let bytes = png(99);
    let (icon, ()) = tokio::join!(s.icon(), async {
        let path = "/apple-touch-icon.png";
        s.respond(&tls, path, 200, "", &bytes).await;
        s.home(&tls, "Example").await;
    });
    assert_eq!(icon.image, Some(Base64::encode_string(&bytes)));
    assert!(!old.exists());
}

#[tokio::test]
async fn blocked_root_does_not_retry_direct_or_visit_www() {
    let mut cfg: serde_json::Value = serde_json::from_str(&profile("8.8.4.4")).unwrap();
    cfg["rules"] = json!([{"domain": "example.org", "action": "reject"}]);
    let s = Scenario::configured(&cfg.to_string(), |_| {}).await;
    s.visit(0).await;
    tokio::select! {
        icon = s.icon() => assert!(icon.image.is_none()),
        remote = s.f.hub.remote() => panic!("unexpected connect to {:?}", remote.target),
    }
}

#[tokio::test]
async fn two_downloads_at_a_time_and_queued_requests_recheck_the_network() {
    let mut cfg: serde_json::Value = serde_json::from_str(&config()).unwrap();
    let names = ["example.org", "example.net", "example.com"];
    for name in names {
        cfg["dns"]["hosts"][name] = json!(["8.8.4.4"]);
        cfg["dns"]["hosts"][format!("www.{name}")] = json!(["8.8.4.4"]);
    }
    let s = Scenario::configured(&cfg.to_string(), |_| {}).await;
    for name in names {
        s.exchange(&domain(name, 443), 1, false).await;
    }
    let fetch = |name: &str| {
        s.f.engine
            .handle(Request::InsightIconMethod(InsightIconQuery {
                service: name.into(),
            }))
    };
    let (a, b, c, ()) = tokio::join!(fetch(names[0]), fetch(names[1]), fetch(names[2]), async {
        let first = s.f.hub.remote().await;
        let second = s.f.hub.remote().await;
        assert!(
            tokio::time::timeout(Duration::from_millis(50), s.f.hub.remote())
                .await
                .is_err()
        );
        s.switch(cellular()).await;
        drop((first, second));
    });
    assert!(a.is_err() && b.is_err() && c.is_err());
}

#[tokio::test]
async fn a_translated_fake_ip_can_authorize_only_its_observed_domain() {
    use rivulet_control::types::{DnsQuery, DomainSource};
    let (ca, tls) = https::tls(&[b"http/1.1"]);
    let mut cfg: serde_json::Value = serde_json::from_str(&profile("8.8.4.4")).unwrap();
    cfg["dns"]["servers"] = json!([{"type":"fakeip","name":"fake"}]);
    cfg["dns"]["final"] = json!("fake");
    let s = Scenario::configured(&cfg.to_string(), |o| o.download_ca_pem = Some(ca)).await;
    let Reply::DnsQueryMethod(answer) =
        s.f.engine
            .handle(Request::DnsQueryMethod(DnsQuery {
                domain: "media.example.org".into(),
                origin: Some(rivulet_control::types::DnsOrigin::Hijack),
                query_type: None,
            }))
            .await
            .unwrap()
    else {
        panic!()
    };
    assert!(!answer.result.addresses.is_empty(), "{answer:?}");
    let target = Target::Socket((answer.result.addresses[0], 443).into());
    let failed = s.exchange(&target, 1, true).await;
    assert_eq!(failed.domain_source, Some(DomainSource::FakeIp));
    assert_eq!(failed.downloaded_bytes, 0);
    assert!(s.f.engine.handle(request()).await.is_err());
    let end = s.exchange(&target, 1, false).await;
    assert_eq!(end.domain_source, Some(DomainSource::FakeIp));
    assert_eq!(end.registrable_domain.as_deref(), Some("example.org"));
    assert!(end.downloaded_bytes > 0);
    let sites = s.services().await.sites;
    assert_eq!(sites[0].icon_domain.as_deref(), Some("example.org"));
    let bytes = png(55);
    let (icon, ()) = tokio::join!(s.icon(), async {
        let path = "/apple-touch-icon.png";
        s.respond(&tls, path, 200, "", &bytes).await;
        s.home(&tls, "Example").await;
    });
    assert!(icon.image.is_some());
    assert_eq!(s.saved_site_name().as_deref(), Some("Example"));
    assert_eq!(s.services().await.rows[0].counts.flows, 2);
}

#[tokio::test]
async fn activities_of_a_home_host_have_what_its_page_calls_the_site() {
    let (ca, tls) = https::tls(&[b"http/1.1"]);
    let s = Scenario::configured(&profile("8.8.4.4"), |o| o.download_ca_pem = Some(ca)).await;
    let wifi = s.network().await;
    s.visit(0).await;
    s.exchange(&domain("example.org", 443), 1, false).await;
    s.exchange(&domain("www.example.org", 443), 1, false).await;
    let before = s.services().await;
    assert!(before.activity.iter().all(|a| a.site_name.is_none()));
    let (_, ()) = tokio::join!(s.icon(), async {
        s.respond(&tls, "/apple-touch-icon.png", 404, "", &[]).await;
        s.respond(
            &tls,
            "/",
            200,
            "",
            br#"<head><meta property="og:site_name" content="Google"></head>"#,
        )
        .await;
        let busy = tokio::time::timeout(Duration::from_secs(1), s.services())
            .await
            .unwrap();
        assert!(busy.activity.iter().all(|a| a.site_name.is_none()));
        s.respond(&tls, "/favicon.ico", 200, "", &png(30)).await;
    });
    let after = s.services().await;
    assert_eq!(after.sites, before.sites);
    assert!(before.rows.iter().all(|r| r.site_name.is_none()));
    let mut rows = after.rows.clone();
    for row in &mut rows {
        assert_eq!(row.domain.as_deref(), Some("example.org"));
        let name = row.site_name.take();
        assert_eq!(name.as_deref(), Some("Google (example.org)"));
    }
    assert_eq!(rows, before.rows);
    assert_eq!(after.activity.len(), 3);
    for a in &after.activity {
        let home = matches!(a.domain.as_str(), "example.org" | "www.example.org");
        // It is not Google.
        let name = home.then_some("Google (example.org)");
        assert_eq!(a.site_name.as_deref(), name);
        assert_eq!(json!(a).get("site_name").is_some(), home);
    }
    quality::save("site-name.json", &after);
    s.switch(cellular()).await;
    let _live = s.f.connect("L1", domain("example.org", 443)).await;
    let mobile = s.services().await;
    assert_eq!(mobile.activity.len(), 1);
    // A name is no permission to download, and the same on every network.
    let named = |a: &rivulet_control::types::InsightActivity| a.site_name.is_some();
    assert!(named(&mobile.activity[0]));
    assert!(s.f.engine.handle(request()).await.is_err());
    let old = activity::services(&s.f, Some(wifi)).await;
    assert_eq!(old.activity.len(), 3);
    assert_eq!(old.activity.iter().filter(|a| named(a)).count(), 2);
}
