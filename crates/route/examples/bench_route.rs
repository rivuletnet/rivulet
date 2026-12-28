//! Run in release mode. Optionally pass a newline-delimited probe file followed by SRS paths.
use rivulet_config::rules::{Action, Condition, Matcher, Policy, Rule, RuleSetFormat};
use rivulet_core::{
    addr::{DomainName, Target},
    tag::Tag,
};
use rivulet_route::{Facts, RuleSet, Step, Table};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};
use std::{
    alloc::System,
    collections::BTreeMap,
    hint::black_box,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    time::Instant,
};

#[global_allocator]
static ALLOC: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;
fn policy(m: Matcher) -> Policy {
    let tag = Tag::new("sample").unwrap();
    Policy {
        rules: vec![Rule {
            name: None,
            resolve: false,
            disabled: false,
            condition: Condition::Field(m),
            action: Action::Route(tag.clone()),
        }],
        fallback: Some(tag),
    }
}
fn measure(
    label: &str,
    policy: &Policy,
    sets: &BTreeMap<Tag, RuleSet>,
    probes: &[Facts],
) -> Result<(), Box<dyn std::error::Error>> {
    let region = Region::new(ALLOC);
    let table = Table::traffic(policy, sets)?;
    let stats = region.change();
    let live = stats.bytes_allocated - stats.bytes_deallocated;
    let mut times = [0.; 5];
    let iterations = 200_000;
    let mut matched = 0;
    for time in &mut times {
        matched = 0;
        let start = Instant::now();
        for i in 0..iterations {
            let q = &probes[i % probes.len()];
            if let Step::Done(d) = black_box(&table).evaluate(black_box(q), false).step() {
                matched += usize::from(d.rule.is_some())
            } else {
                panic!("unexpected request")
            }
        }
        *time = start.elapsed().as_secs_f64() * 1e9 / iterations as f64;
    }
    times.sort_by(f64::total_cmp);
    println!(
        "{label}: {:.1} ns/lookup, {live} live heap bytes, {matched}/{iterations} hits",
        times[2]
    );
    Ok(())
}
fn name(s: &str) -> Facts {
    Facts::new(Target::Domain(DomainName::new(s).unwrap(), 443))
}
fn address(ip: Ipv4Addr) -> Facts {
    Facts::new(Target::Socket(SocketAddr::new(IpAddr::V4(ip), 443)))
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    for size in [128, 10_000, 185_000] {
        let domains = (0..size).map(|i| format!("host{i}.example")).collect();
        let probes = (0..1024)
            .map(|i| name(&format!("www.host{}.example", (i * 7919) % (size * 2))))
            .collect::<Vec<_>>();
        measure(
            &format!("{size} suffixes"),
            &policy(Matcher::DomainSuffix(domains)),
            &BTreeMap::new(),
            &probes,
        )?;
    }
    let networks = (0..10_000)
        .map(|i| ipnet::IpNet::new(Ipv4Addr::from(i * 512).into(), 24).unwrap())
        .collect();
    let probes = (0..1024)
        .map(|i| address(Ipv4Addr::from(i * 7919 % 5_120_000)))
        .collect::<Vec<_>>();
    measure(
        "10000 IPv4 prefixes",
        &policy(Matcher::IpCidr(networks)),
        &BTreeMap::new(),
        &probes,
    )?;
    let mut args = std::env::args().skip(1);
    let Some(probe_file) = args.next() else {
        return Ok(());
    };
    let mut probes = Vec::new();
    for host in std::fs::read_to_string(probe_file)?.lines() {
        let target = match host.parse::<IpAddr>() {
            Ok(ip) => Target::Socket(SocketAddr::new(ip, 443)),
            Err(_) => Target::Domain(DomainName::new(host)?, 443),
        };
        probes.push(Facts::new(target));
    }
    if probes.is_empty() {
        return Err("empty probe file".into());
    }
    for path in args {
        let set = RuleSet::parse(RuleSetFormat::Srs, &std::fs::read(&path)?)?;
        let tag = Tag::new("fixture")?;
        measure(
            &path,
            &policy(Matcher::RuleSet(vec![tag.clone()])),
            &BTreeMap::from([(tag, set)]),
            &probes,
        )?;
    }
    Ok(())
}
