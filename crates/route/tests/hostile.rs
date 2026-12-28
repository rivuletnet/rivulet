//! Rule sets are files of strangers: a bad one is refused, and neither ends
//! the program nor keeps it busy.
use rivulet_config::rules::{MihomoBehavior, RuleSetFormat};
use rivulet_route::RuleSet;
use std::time::{Duration, Instant};

#[path = "../../core/tests/support/damage.rs"]
mod damage;
use damage::Damage;

fn yaml(text: &str) -> Result<RuleSet, rivulet_route::Error> {
    let format = RuleSetFormat::MihomoYaml(MihomoBehavior::Domain);
    RuleSet::parse(format, text.as_bytes())
}

/// On a stack as small as the kernel's threads have.
fn on_a_thread<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(work)
        .unwrap()
        .join()
        .unwrap()
}

#[test]
fn nesting_does_not_take_the_stack() {
    let deep = 200_000;
    for text in [
        format!("other: {}\npayload: [a.test]\n", "[".repeat(deep)),
        format!("payload: {}\n", "[".repeat(deep)),
        format!("payload: {}\n", "[{a: ".repeat(deep)),
        format!("payload:\n  {}a\n", "- ".repeat(deep)),
        format!("other:\n  {}a\npayload: [a.test]\n", "- ".repeat(deep)),
    ] {
        on_a_thread(move || drop(yaml(&text)));
    }
    for text in [
        format!(r#"{{"version":1,"rules":{}"#, "[".repeat(deep)),
        format!(r#"{{"version":1,"rules":[{}"#, r#"{"rules":["#.repeat(deep)),
        format!(r#"{{"version":1,"rules":[{{"port":{}"#, "[".repeat(deep)),
    ] {
        on_a_thread(move || {
            assert!(RuleSet::parse(RuleSetFormat::Json, text.as_bytes()).is_err());
        });
    }
}

#[test]
fn aliases_do_not_multiply() {
    let mut text = String::from("a0: &a0 [x, x, x, x, x, x, x, x, x, x]\n");
    for i in 1..12 {
        let before = format!("*a{}", i - 1);
        let ten = [before.as_str(); 10].join(", ");
        text += &format!("a{i}: &a{i} [{ten}]\n");
    }
    text += "payload: *a11\n";
    let start = Instant::now();
    assert!(yaml(&text).is_err());
    assert!(start.elapsed() < Duration::from_secs(5));
}

/// Reads a damaged set and, if it is one still, looks something up.
fn read(format: RuleSetFormat, bytes: &[u8]) -> bool {
    let Ok(set) = RuleSet::parse(format, bytes) else {
        return false;
    };
    for name in ["www.example.com", "a.test", "192.0.2.1", "2001:db8::1"] {
        set.lookup(name);
    }
    true
}

#[test]
fn damaged_rule_sets_are_refused_or_read() {
    use MihomoBehavior::{Classical, Domain, Ipcidr};
    use RuleSetFormat::{Json, MihomoMrs, MihomoText, MihomoYaml, Srs, SurgeDomain};
    let classical = "DOMAIN-SUFFIX,example.com\nIP-CIDR,192.0.2.0/24,no-resolve\n\
                     AND,((NETWORK,UDP),(DST-PORT,443))\nDOMAIN-REGEX,^a+\\.test$\n";
    let lines = |text: &str| {
        let items: Vec<_> = text.lines().map(|line| format!("  - '{line}'")).collect();
        format!("payload:\n{}\n", items.join("\n"))
    };
    let domains = "+.example.com\n*.b.test\nc.test\n";
    let ranges = "192.0.2.0/24\n2001:db8::/32\n";
    let samples: Vec<(RuleSetFormat, Vec<u8>)> = vec![
        (Json, include_bytes!("fixtures/headless.json").to_vec()),
        (Srs, include_bytes!("fixtures/headless.srs").to_vec()),
        (MihomoText(Classical), classical.into()),
        (MihomoText(Domain), domains.into()),
        (MihomoText(Ipcidr), ranges.into()),
        (MihomoYaml(Classical), lines(classical).into()),
        (MihomoYaml(Domain), lines(domains).into()),
        (SurgeDomain, ".example.com\nc.test\n".into()),
        (
            MihomoMrs(None),
            include_bytes!("../testdata/mrs/domain-small.mrs").to_vec(),
        ),
        (
            MihomoMrs(None),
            include_bytes!("../testdata/mrs/ipcidr.mrs").to_vec(),
        ),
    ];
    let mut damage = Damage::new(1);
    for (format, good) in &samples {
        assert!(read(*format, good), "{format:?}");
        for _ in 0..1500 {
            read(*format, &damage.of(good));
        }
    }
    // Behind the compression, where a checksum guards nothing.
    let srs = include_bytes!("fixtures/headless.srs");
    let inner = miniz_oxide::inflate::decompress_to_vec_zlib(&srs[4..]).unwrap();
    for _ in 0..5000 {
        let packed = miniz_oxide::deflate::compress_to_vec_zlib(&damage.of(&inner), 1);
        read(Srs, &[&srs[..4], &packed].concat());
    }
}
