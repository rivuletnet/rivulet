//! Offline comparisons with the pinned sing-box rule-set compiler and matcher.
use crate::{Result, fetch};
use rivulet_config::rules::{Action, Condition, Matcher, Policy, Rule, RuleSetFormat};
use rivulet_core::{
    addr::{DomainName, Target},
    tag::Tag,
};
use rivulet_route::{Facts, RuleSet, Step, Table};
use serde_json::{Value, json};
use std::{
    fs,
    net::SocketAddr,
    path::Path,
    process::{Command, Output},
};

const FIXTURE: &str = include_str!("../../../crates/route/tests/fixtures/headless.json");
const HOSTS: &[&str] = &[
    "exact.example",
    "EXACT.example",
    "unreachable.example",
    "sub.exact.example",
    "unit.example",
    "x.unit.example",
    "badunit.example",
    "child.example",
    "x.child.example",
    "r0.example",
    "r.example",
    "xfragment.example",
    "logic.example",
    "excluded.example",
    "dns.example",
    "192.0.2.63",
    "192.0.2.64",
    "192.0.2.127",
    "192.0.2.128",
    "198.51.100.255",
    "2001:db8::",
    "2001:db8::3",
    "2001:db8::4",
];

fn checked(cmd: &mut Command) -> Result<Output> {
    let output = cmd.output()?;
    if !output.status.success() {
        return Err(format!("{cmd:?}: {}", String::from_utf8_lossy(&output.stderr)).into());
    }
    Ok(output)
}
fn table(path: &Path, format: RuleSetFormat) -> Result<Table> {
    let bytes = fs::read(path)?;
    let set = RuleSet::parse(format, &bytes)?;
    let tag = Tag::new("fixture")?;
    let policy = Policy {
        rules: vec![Rule {
            condition: Condition::Field(Matcher::RuleSet(vec![tag.clone()])),
            action: Action::Route(tag.clone()),
            name: None,
            resolve: false,
            disabled: false,
        }],
        fallback: Some(tag.clone()),
    };
    Ok(Table::traffic(&policy, &[(tag, set)].into())?)
}
fn hit(table: &Table, host: &str, port: u16) -> Result<bool> {
    let target = match host.parse() {
        Ok(ip) => Target::Socket(SocketAddr::new(ip, port)),
        Err(_) => Target::Domain(DomainName::new(host)?, port),
    };
    let mut f = Facts::new(target);
    // match's synthetic metadata has zero-valued ports and query type, and no source address.
    f.source_port = Some(0);
    f.query_type = Some(0);
    match table.evaluate(&f, false).step() {
        Step::Done(d) => Ok(d.rule.is_some()),
        Step::Need(n) => Err(format!("unexpected observation request {n:?}").into()),
    }
}
fn oracle(bin: &Path, path: &Path, format: &str, host: &str) -> Result<bool> {
    let output = checked(
        Command::new(bin)
            .args(["rule-set", "match", "-f", format, "--"])
            .arg(path)
            .arg(host),
    )?;
    let mut hit = false;
    for bytes in [&output.stdout, &output.stderr] {
        for line in std::str::from_utf8(bytes)?.lines() {
            if !line.starts_with("match rules.[") {
                return Err(format!("unexpected match output: {line}").into());
            }
            hit = true;
        }
    }
    Ok(hit)
}
fn compare(
    bin: &Path,
    source: &Path,
    binary: &Path,
    hosts: &[&str],
) -> Result<(usize, [Table; 2])> {
    let tables = [
        table(source, RuleSetFormat::Json)?,
        table(binary, RuleSetFormat::Srs)?,
    ];
    let mut hits = 0;
    for &host in hosts {
        let source_oracle = oracle(bin, source, "source", host)?;
        let binary_oracle = oracle(bin, binary, "binary", host)?;
        let source_hit = hit(&tables[0], host, 0)?;
        let binary_hit = hit(&tables[1], host, 0)?;
        if [binary_oracle, source_hit, binary_hit]
            .iter()
            .any(|&v| v != source_oracle)
        {
            return Err(format!("{host}: official source={source_oracle}, SRS={binary_oracle}; Rivulet source={source_hit}, SRS={binary_hit}").into());
        }
        hits += usize::from(source_oracle);
    }
    Ok((hits, tables))
}
fn convert(bin: &Path, operation: &str, input: &Path, output: &Path) -> Result<()> {
    checked(
        Command::new(bin)
            .args(["rule-set", operation, "-o"])
            .arg(output)
            .arg("--")
            .arg(input),
    )?;
    Ok(())
}
/// Runs the authored corpus or checks a local source/SRS against caller-supplied probe hosts.
pub(super) fn run(args: &[String]) -> Result<()> {
    let bin = fetch::sing_box()?;
    let tmp = tempfile::tempdir_in(fetch::FIXTURES)?;
    let source = tmp.path().join("rules.json");
    let binary = tmp.path().join("rules.srs");
    if let [path, hosts @ ..] = args {
        if hosts.is_empty() {
            return Err("ruleset FILE requires at least one domain or IP probe".into());
        }
        let input = Path::new(path);
        let (source, binary) = match input.extension().and_then(|s| s.to_str()) {
            Some("json") => {
                convert(&bin, "compile", input, &binary)?;
                (input, binary.as_path())
            }
            Some("srs") => {
                convert(&bin, "decompile", input, &source)?;
                (source.as_path(), input)
            }
            _ => return Err("expected .json or .srs file".into()),
        };
        let probes: Vec<_> = hosts.iter().map(String::as_str).collect();
        let (hits, _) = compare(&bin, source, binary, &probes)?;
        println!(
            "{path}: {hits}/{} probes matched; both formats agree with sing-box",
            hosts.len()
        );
        return Ok(());
    }
    let ports = [
        [
            ("unit.example", 443, true),
            ("unit.example", 7999, false),
            ("192.0.2.64", 8000, true),
            ("unit.example", 8002, true),
            ("unit.example", 8003, false),
        ],
        [
            ("x.unit.example", 1, true),
            ("unit.example", 1, false),
            ("x.unit.example", 8002, true),
            ("2001:db8::3", 8000, true),
            ("excluded.unit.example", 8002, false),
        ],
    ];
    let mut count = 0;
    let mut port_count = 0;
    for (fixture, ports) in [
        FIXTURE,
        include_str!("../tests/fixtures/ruleset-logic.json"),
    ]
    .into_iter()
    .zip(ports)
    {
        let mut fixture: Value = serde_json::from_str(fixture)?;
        for version in 1..=5 {
            fixture["version"] = json!(version);
            fs::write(&source, serde_json::to_vec(&fixture)?)?;
            convert(&bin, "compile", &source, &binary)?;
            let (_, tables) = compare(&bin, &source, &binary, HOSTS)?;
            count += HOSTS.len();
            // The official CLI uses port zero. Exercise nonzero boundaries independently.
            for (host, port, expected) in ports {
                for table in &tables {
                    if hit(table, host, port)? != expected {
                        return Err(format!("port assertion failed: {host}:{port}").into());
                    }
                }
                port_count += 1;
            }
        }
    }
    println!(
        "{count} oracle probes over versions 1–5, both formats agree; {port_count} independent nonzero-port probes passed in both formats"
    );
    Ok(())
}
