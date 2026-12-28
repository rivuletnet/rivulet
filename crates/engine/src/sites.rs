//! Which site a domain belongs to. A domain that only carries what other
//! pages load counts with the site it is there for; every other registrable
//! domain stands for itself. The flow filters, the statistics and the
//! problems all go through [`key_of`], so that they mean the same site by
//! the same key.
//!
//! The table comes from public lists: `rivulet-conformance sites` writes it,
//! by the rules in `tools/conformance/src/sites.rs`. Nothing is added by
//! hand. It is compiled in and never fetched.
//!
//! What is stored keeps the domains; they are only put together when read,
//! so that a new table applies to what was stored before. The records of the
//! problems keep sites; their keys are domains too, and are looked up again
//! when read.
//!
//! The lists say what belongs together, not what it is called: a site's name
//! is what its own home page gives, read along with its icon.
use rivulet_control::{
    Event,
    methods::Reply,
    types::{
        AttentionKind, Conclusion, ConclusionObjectKind, FlowTarget, FlowTargetKind,
        InsightFinding, InsightProblem, InsightSubjectKind, SiteKey,
    },
};
use std::{cmp::Ordering, collections::BTreeSet};

/// A line for each domain that counts with another site, `domain site`,
/// sorted by domain, after a heading in comments. One text rather than a
/// table of strings: nothing in it needs relocating, so its pages stay clean
/// and are only read when looked at.
const TABLE: &str = include_str!("data/sites.txt");

/// The site `domain`, a registrable domain, counts with.
fn joined(domain: &str) -> Option<&'static str> {
    let (mut from, mut to) = (0, TABLE.len());
    while from < to {
        let middle = usize::midpoint(from, to);
        let start = TABLE[from..middle]
            .rfind('\n')
            .map_or(from, |i| from + i + 1);
        let end = TABLE[start..].find('\n').map_or(TABLE.len(), |i| start + i);
        let line = &TABLE[start..end];
        let (listed, site) = line.split_once(' ').unwrap_or((line, ""));
        match listed.cmp(domain) {
            _ if listed == "#" => from = end + 1,
            Ordering::Less => from = end + 1,
            Ordering::Equal => return Some(site),
            Ordering::Greater => to = start,
        }
    }
    None
}

/// The key of the site `domain`, a host name or a registrable domain,
/// belongs to.
pub(crate) fn key_of(domain: &str) -> &str {
    let site = rivulet_route::site_domain(domain).unwrap_or(domain);
    joined(site).unwrap_or(site)
}

/// The site with `key`, as [`key_of`] gives it. [`name`] fills in what it is
/// called on the way out: nothing keeps that.
pub(crate) fn site(key: &str) -> SiteKey {
    SiteKey {
        key: key.to_owned(),
        name: None,
    }
}

/// The site of `domain` when that is not its own registrable domain.
pub(crate) fn elsewhere(domain: &str) -> Option<SiteKey> {
    joined(rivulet_route::site_domain(domain).unwrap_or(domain)).map(site)
}

/// The sites others count with, each as often as it has domains.
pub(crate) fn listed() -> impl Iterator<Item = &'static str> {
    TABLE
        .lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| Some(line.split_once(' ')?.1))
}

/// Whether `domain` is what a flow filter's `service` asks for: that
/// domain itself, or any domain of the site with that key.
pub(crate) fn matches(domain: &str, wanted: &str) -> bool {
    domain == wanted || key_of(domain) == wanted
}

/// What a site calls itself, by its key, when that is known.
type Name<'a> = &'a dyn Fn(&str) -> Option<String>;

/// Gives the sites in a reply the names they call themselves by.
pub(crate) fn name(reply: &mut Reply, name: Name<'_>) {
    match reply {
        Reply::FlowsList(list) => {
            let targets = list.flows.iter_mut().map(|f| &mut f.target);
            targets.for_each(|t| name_target(t, name));
        }
        Reply::FlowsGroups(list) => {
            let targets = list.groups.iter_mut().map(|g| &mut g.target);
            targets.for_each(|t| name_target(t, name));
        }
        Reply::InsightProblemsMethod(list) => {
            let problems = list.problems.iter_mut();
            problems.for_each(|p| name_problem(p, name));
        }
        Reply::InsightProblemMethod(detail) => name_problem(&mut detail.problem, name),
        Reply::InsightSitesMethod(list) => {
            let sites = list.sites.iter_mut().map(|s| &mut s.site);
            sites.for_each(|s| name_site(s, name));
        }
        Reply::InsightSiteMethod(detail) => name_site(&mut detail.usage.site, name),
        Reply::InsightOriginsMethod(list) => {
            let sites = list.origins.iter_mut().flat_map(|o| &mut o.sites);
            sites.for_each(|s| name_site(&mut s.site, name));
        }
        Reply::AttentionList(items) => {
            let kinds = items.iter_mut().map(|item| &mut item.kind);
            kinds.for_each(|k| name_attention(k, name));
        }
        Reply::ConclusionsList(list) => list.iter_mut().for_each(|c| name_conclusion(c, name)),
        Reply::InsightServicesMethod(list) => {
            let rows = list.rows.iter_mut();
            rows.for_each(|r| r.site_name = r.domain.as_deref().and_then(name));
        }
        Reply::TrafficMinuteMethod(minute) => {
            let sites: BTreeSet<_> = minute
                .flows
                .iter()
                .filter_map(|f| f.service.as_ref())
                .collect();
            let named = sites
                .into_iter()
                .filter_map(|s| Some((s.clone(), name(s)?)));
            minute.site_names = named.collect();
        }
        Reply::InsightReviewMethod(review) => {
            let flows = review.bursts.iter_mut().flat_map(|b| &mut b.examples);
            flows.for_each(|f| f.site_name = f.domain.as_deref().and_then(name));
        }
        Reply::InsightFindingsMethod(list) => {
            let findings = list.findings.iter_mut();
            findings.for_each(|f| name_finding(f, name));
        }
        Reply::InsightTimelineMethod(timeline) => {
            let events = timeline.entries.iter_mut().map(|e| &mut e.event);
            events.for_each(|e| name_event(e, name));
        }
        Reply::LogsRead(list) => {
            let events = list.entries.iter_mut().filter_map(|e| e.event.as_mut());
            events.for_each(|e| name_event(e, name));
        }
        _ => {}
    }
}

/// [`name`] for the events that tell of a site. Only what is sent has the
/// names: what is kept of an event is named when read.
pub(crate) fn name_event(event: &mut Event, name: Name<'_>) {
    match event {
        Event::FlowOpened(flow) => name_target(&mut flow.target, name),
        Event::FlowClosed(end) => name_target(&mut end.target, name),
        Event::Traffic(traffic) => {
            let targets = traffic.flows.iter_mut().map(|f| &mut f.target);
            targets.for_each(|t| name_target(t, name));
        }
        Event::AttentionRaised(item) | Event::AttentionUpdated(item) => {
            name_attention(&mut item.kind, name);
        }
        Event::AttentionResolved(item) => name_attention(&mut item.kind, name),
        Event::ConclusionStarted(c) | Event::ConclusionUpdated(c) => name_conclusion(c, name),
        Event::ConclusionEnded(ended) => name_conclusion(&mut ended.conclusion, name),
        Event::InsightFindingStarted(f) | Event::InsightFindingEnded(f) => name_finding(f, name),
        Event::Log(entry) => {
            if let Some(event) = &mut entry.event {
                name_event(event, name);
            }
        }
        _ => {}
    }
}

fn name_attention(kind: &mut AttentionKind, name: Name<'_>) {
    if let AttentionKind::ServiceDown(down) = kind {
        down.site_name = name(&down.service);
    }
}

/// Its sentence takes the name from the values, the object keeps the domain.
fn name_conclusion(conclusion: &mut Conclusion, name: Name<'_>) {
    if conclusion.object.kind == ConclusionObjectKind::Site
        && let Some(name) = name(&conclusion.object.name)
    {
        conclusion.args.insert("site_name".to_owned(), name);
    }
}

fn name_finding(finding: &mut InsightFinding, name: Name<'_>) {
    if let Some(cause) = &mut finding.cause {
        cause.site_name = cause.service.as_deref().and_then(name);
    }
    for evidence in &mut finding.evidence {
        let key = &evidence.key;
        let domain = key.name.as_deref();
        let domain = domain.filter(|_| key.kind == InsightSubjectKind::Domain);
        evidence.site_name = domain.and_then(name);
    }
}

fn name_site(site: &mut SiteKey, name: Name<'_>) {
    site.name = name(&site.key);
}

fn name_problem(problem: &mut InsightProblem, name: Name<'_>) {
    let sites = problem.sites.iter_mut().map(|s| &mut s.site);
    let sites = sites.chain(&mut problem.site);
    sites.for_each(|s| name_site(s, name));
    for part in &mut problem.parts {
        let object = &part.object;
        let site = (object.kind == ConclusionObjectKind::Site).then_some(&object.name);
        part.site_name = site.and_then(|s| name(s));
    }
}

/// A target says its site when that is not its key, or has a name. A kept
/// flow may say one from another table, so it is looked up again.
fn name_target(target: &mut Option<FlowTarget>, name: Name<'_>) {
    let target = target.as_mut();
    let Some(target) = target.filter(|t| t.kind == FlowTargetKind::Domain) else {
        return;
    };
    let joined = elsewhere(&target.key);
    let key = joined.as_ref().map_or(&target.key, |s| &s.key);
    target.site = match name(key) {
        Some(name) => Some(SiteKey {
            key: key.clone(),
            name: Some(name),
        }),
        None => joined,
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> impl Iterator<Item = (&'static str, &'static str)> {
        TABLE
            .lines()
            .filter(|l| !l.starts_with('#'))
            .map(|l| l.split_once(' ').expect("two domains"))
    }

    #[test]
    fn every_line_is_found_and_joins_a_site_of_its_own() {
        let mut last = "";
        for (domain, site) in table() {
            assert!(last < domain, "{domain} is out of order");
            last = domain;
            assert_eq!(joined(domain), Some(site));
            assert_eq!(rivulet_route::site_domain(domain), Some(domain));
            assert_eq!(rivulet_route::site_domain(site), Some(site));
            assert_eq!(
                joined(site),
                None,
                "{domain} joins {site}, which joins another"
            );
        }
        assert!(table().count() > 10_000);
        for absent in ["", "#", "a", "example.org", "zzzzzz.zz"] {
            assert_eq!(joined(absent), None);
        }
    }

    /// Domains known to be of one company, abroad and in China: what each
    /// site loads is part of it.
    #[test]
    fn what_a_site_loads_is_part_of_it() {
        for (site, domains) in [
            ("youtube.com", "googlevideo.com ytimg.com youtu.be"),
            (
                "netflix.com",
                "nflxvideo.net nflximg.net nflxext.com nflxso.net",
            ),
            ("github.com", "githubusercontent.com githubassets.com"),
            ("openai.com", "oaistatic.com oaiusercontent.com"),
            ("claude.ai", "claudeusercontent.com"),
            ("steampowered.com", "steamusercontent.com steamcontent.com"),
            ("discord.com", "discordapp.net discord.gg discordapp.com"),
            ("bilibili.com", "bilivideo.com hdslb.com biliapi.net"),
            ("facebook.com", "fbcdn.net"),
            ("instagram.com", "cdninstagram.com"),
            ("reddit.com", "redditstatic.com redd.it redditmedia.com"),
            ("spotify.com", "scdn.co spotifycdn.com"),
            ("taobao.com", "taobaocdn.com"),
            ("alipay.com", "alipayobjects.com"),
            ("douyin.com", "douyinpic.com douyinvod.com douyinstatic.com"),
            ("bytedance.com", "byteimg.com pstatp.com snssdk.com"),
            ("zhihu.com", "zhimg.com"),
            ("xiaohongshu.com", "xhscdn.com"),
            ("jd.com", "360buyimg.com"),
            ("baidu.com", "bdstatic.com"),
            ("tencent.com", "qpic.cn gtimg.com qlogo.cn"),
            ("netease.com", "126.net 127.net"),
            ("twitch.tv", "ttvnw.net jtvnw.net"),
            ("tiktok.com", "ttwstatic.com"),
            ("amazon.com", "ssl-images-amazon.com"),
            ("stackexchange.com", "sstatic.net"),
            ("iqiyi.com", "iqiyipic.com qiyi.com"),
            ("douban.com", "doubanio.com"),
        ] {
            for domain in domains.split(' ') {
                assert_eq!(key_of(domain), site, "{domain}");
            }
        }
    }

    /// Products of one company, services many sites use and other people's
    /// sites are not one site, though a list has them together.
    #[test]
    fn what_people_open_is_a_site_of_its_own() {
        for apart in [
            "taobao.com tmall.com alipay.com aliexpress.com 1688.com goofish.com fliggy.com \
             alibaba.com aliyun.com alicdn.com",
            "qq.com wechat.com weiyun.com tencent.com wegame.com.cn",
            "google.com youtube.com blogger.com waze.com gstatic.com googleapis.com \
             doubleclick.net google-analytics.com googletagmanager.com googlesyndication.com \
             withgoogle.com android.com",
            "microsoft.com live.com office.com bing.com msn.com github.com linkedin.com \
             skype.com visualstudio.com",
            "apple.com icloud.com shazam.com",
            "bytedance.com toutiao.com douyin.com tiktok.com capcut.com ixigua.com",
            "facebook.com instagram.com whatsapp.com messenger.com",
            "amazon.com amazonaws.com cloudfront.net imdb.com audible.com twitch.tv",
            "baidu.com hao123.com",
            "163.com youdao.com lofter.com 126.com",
            "weibo.com sina.com.cn",
            "openai.com chatgpt.com zendesk.com",
            "claude.ai anthropic.com",
            "yahoo.com yahoo.co.jp",
            "adobe.com behance.net",
            "stackoverflow.com serverfault.com",
            "cloudflare.com jsdelivr.net akamai.com akamaihd.net akamaized.net",
            "jd.com jdl.com",
            "paypal.com venmo.com",
        ] {
            let mut seen = BTreeSet::new();
            for domain in apart.split_whitespace() {
                assert!(seen.insert(key_of(domain)), "{domain} is with another");
            }
        }
        // Not the vendor's, but its customers'.
        assert_eq!(key_of("someone.github.io"), "github.io");
    }

    #[test]
    fn a_host_is_of_the_site_of_its_domain() {
        assert_eq!(key_of("192.0.2.1"), "192.0.2.1");
        assert_eq!(key_of("2001:db8::1"), "2001:db8::1");
        assert_eq!(key_of("rr3---sn-a5mekn6r.googlevideo.com"), "youtube.com");
        assert_eq!(key_of("www.youtube.com"), "youtube.com");
        assert_eq!(key_of("www.example.co.uk"), "example.co.uk");
        assert_eq!(elsewhere("i.ytimg.com"), Some(site("youtube.com")));
        assert_eq!(elsewhere("www.youtube.com"), None);
        assert_eq!(elsewhere("www.example.co.uk"), None);
    }

    #[test]
    fn a_target_says_its_site_and_what_that_calls_itself() {
        let told = |domain: &str, kept: Option<SiteKey>| {
            let mut target = Some(crate::flows::origin::target(Some(domain), "", None));
            target.as_mut().unwrap().site = kept;
            name_target(&mut target, &|key| {
                (key == "youtube.com").then(|| "YouTube".into())
            });
            target.unwrap().site.map(|s| (s.key, s.name))
        };
        let youtube = Some(("youtube.com".to_owned(), Some("YouTube".to_owned())));
        assert_eq!(told("i.ytimg.com", None), youtube);
        assert_eq!(told("www.youtube.com", None), youtube);
        assert_eq!(told("cdn.redd.it", None), Some(("reddit.com".into(), None)));
        assert_eq!(told("www.example.org", None), None);
        // Kept when another table was in use.
        let kept = SiteKey {
            key: "chatgpt.com".into(),
            name: Some("ChatGPT".into()),
        };
        assert_eq!(told("api.openai.com", Some(kept)), None);
    }

    /// Of a conclusion, an inference and a log line about one, links keep
    /// the domain and the sentence gets the name.
    #[test]
    fn what_is_told_of_a_site_has_its_name() {
        let kernel = |key: &str| (key == "youtube.com").then(|| "YouTube".to_owned());
        let told = |site: &str| {
            let started = serde_json::json!({"kind": "conclusion_started", "data": {
                "key": "service_down", "kind": "service_down",
                "object": {"kind": "site", "name": site},
                "level": "tells_why", "scope": "device", "text": "conclusion.service_down",
                "evidence": {"count": 1, "first_ms": 1, "last_ms": 1}, "since_ms": 1,
            }});
            let finding = serde_json::json!({"kind": "insight_finding_started", "data": {
                "network": "n1", "states": ["slower"], "since_ms": 1, "window_start_ms": 1,
                "window_end_ms": 2, "evidence": [], "cause": {"kind": "service", "service": site},
            }});
            [started, finding].map(|event| {
                let line = serde_json::json!({"kind": "log", "data": {
                    "seq": 1, "time_ms": 1, "level": "info", "message": "", "event": event,
                }});
                let mut line: Event = serde_json::from_value(line).unwrap();
                name_event(&mut line, &kernel);
                serde_json::to_value(line).unwrap()["data"]["event"]["data"].take()
            })
        };
        let [conclusion, finding] = told("youtube.com");
        assert_eq!(conclusion["args"]["site_name"], "YouTube");
        assert_eq!(conclusion["object"]["name"], "youtube.com");
        assert_eq!(finding["cause"]["site_name"], "YouTube");
        assert_eq!(finding["cause"]["service"], "youtube.com");
        let [conclusion, finding] = told("example.org");
        assert!(conclusion.get("args").is_none());
        assert!(finding["cause"].get("site_name").is_none());
    }

    /// Lists of domains have the names too, but not for what an old version
    /// called a service, nor for a domain of another site.
    #[test]
    fn what_a_list_has_by_domain_has_the_names() {
        use serde_json::{Value, json};
        let kernel = |key: &str| (key == "youtube.com").then(|| "YouTube".to_owned());
        let named = |method: &str, mut reply: Reply| -> Value {
            name(&mut reply, &kernel);
            reply.encode(method).unwrap()
        };
        let key = |kind: &str, name: &str| json!({"network": "n1", "kind": kind, "name": name});
        let keys = [
            key("domain", "youtube.com"),
            key("domain", "ytimg.com"),
            key("service", "youtube.com"),
        ];
        let told = |rows: &Value| -> Vec<Value> {
            let rows = rows.as_array().unwrap().iter();
            rows.map(|r| r.get("site_name").cloned().unwrap_or_default())
                .collect()
        };
        let expected = [json!("YouTube"), Value::Null, Value::Null];

        let rows = keys.clone().map(|key| {
            let domain = (key["kind"] == "domain").then(|| key["name"].clone());
            let counts = json!({"flows": 1, "failed": 0, "uploaded_bytes": 0, "downloaded_bytes": 0});
            json!({"key": key, "domain": domain, "counts": counts, "failure_rate": 0.0, "stages": []})
        });
        let services = json!({"network": "n1", "since_ms": 1, "until_ms": 2, "rows": rows});
        let services = named(
            "insight.services",
            Reply::InsightServicesMethod(serde_json::from_value(services).unwrap()),
        );
        assert_eq!(told(&services["rows"]), expected);

        let evidence = keys.map(|key| {
            json!({"key": key, "states": ["slower"], "since_ms": 1, "flows": 1, "failure_rate": 0.0})
        });
        let findings = json!({"at_ms": 2, "findings": [{
            "network": "n1", "states": ["slower"], "since_ms": 1, "window_start_ms": 1,
            "window_end_ms": 2, "evidence": evidence,
        }]});
        let findings = named(
            "insight.findings",
            Reply::InsightFindingsMethod(serde_json::from_value(findings).unwrap()),
        );
        assert_eq!(told(&findings["findings"][0]["evidence"]), expected);

        let part = |kind: &str, name: &str| json!({"kind": "slow", "object": {"kind": kind, "name": name}, "started_ms": 1});
        let parts = [
            part("site", "youtube.com"),
            part("site", "example.org"),
            part("node", "youtube.com"),
        ];
        let detail = json!({"problem": {
            "id": 1, "kind": "slow", "level": "tells_why",
            "object": {"kind": "network", "name": "n1"}, "started_ms": 1, "last_ms": 2,
            "sites_total": 0, "uploaded_bytes": 0, "downloaded_bytes": 0, "parts": parts,
        }});
        let detail = named(
            "insight.problem",
            Reply::InsightProblemMethod(serde_json::from_value(detail).unwrap()),
        );
        assert_eq!(told(&detail["problem"]["parts"]), expected);

        let bytes = json!({"uploaded_bytes": 0, "downloaded_bytes": 1});
        let flows = ["youtube.com", "ytimg.com", "youtube.com"].map(|service| {
            json!({"id": 1, "generation": 1, "started_ms": 1, "service": service,
                "uploaded_bytes": 0, "downloaded_bytes": 1})
        });
        let minute = json!({"flows": flows, "other": bytes});
        let minute = named(
            "traffic.minute",
            Reply::TrafficMinuteMethod(serde_json::from_value(minute).unwrap()),
        );
        assert_eq!(minute["site_names"], json!({"youtube.com": "YouTube"}));

        let flow = |domain: &str| json!({"id": 1, "started_ms": 1, "ended_ms": 2, "outbound": "a", "domain": domain});
        let review = json!({
            "since_ms": 1, "until_ms": 2, "closed": 2, "failed": 2, "partial": false,
            "burst_count": 1, "history": [], "history_truncated": false,
            "bursts": [{
                "first_ms": 1, "last_ms": 1, "failed": 2, "outbound": "a", "linked": 0,
                "unlinked": 2, "since_ms": 1, "until_ms": 2, "peers": [], "signals": [],
                "changes": [], "examples": [flow("youtube.com"), flow("ytimg.com")],
            }],
        });
        let review = named(
            "insight.review",
            Reply::InsightReviewMethod(serde_json::from_value(review).unwrap()),
        );
        assert_eq!(told(&review["bursts"][0]["examples"]), expected[..2]);
    }

    #[test]
    fn a_filter_takes_a_site_or_one_of_its_domains() {
        assert!(matches("googlevideo.com", "youtube.com"));
        assert!(matches("googlevideo.com", "googlevideo.com"));
        assert!(!matches("youtube.com", "googlevideo.com"));
        assert!(!matches("google.com", "youtube.com"));
    }
}
