use super::*;
use ruzstd::encoding::{CompressionLevel, compress_to_vec};

const SMALL: &[u8] = include_bytes!("../../testdata/mrs/domain-small.mrs");
const DOMAINS: &[u8] = include_bytes!("../../testdata/mrs/domain.mrs");
const IP: &[u8] = include_bytes!("../../testdata/mrs/ipcidr.mrs");

fn decompress(mut bytes: &[u8]) -> Result<Vec<u8>> {
    super::decompress(&mut bytes, &mut Room::new(usize::MAX))
}

fn parse(bytes: &[u8]) -> Result<Mrs> {
    read(&mut &bytes[..], None, Room::new(usize::MAX))
}

fn domains(bytes: &[u8]) -> Domains {
    let Mrs::Domain(domains) = parse(bytes).unwrap() else {
        panic!("expected domain behavior");
    };
    domains
}

fn assert_contents(domains: &Domains, keys: &[&str]) {
    let terminals: usize = domains.data[domains.ends.clone()]
        .iter()
        .map(|b| b.count_ones() as usize)
        .sum();
    assert_eq!(keys.len(), terminals);
    for key in keys {
        let node = key
            .chars()
            .rev()
            .collect::<String>()
            .bytes()
            .try_fold(0, |node, byte| domains.child(&domains.children(node), byte))
            .unwrap_or_else(|| panic!("missing key {key}"));
        assert!(domains.is_end(node), "{key} is not a terminal");
    }
}

fn matches(domains: &Domains, hits: &[&str], misses: &[&str]) {
    for name in hits {
        assert!(domains.contains(name), "missed {name}");
    }
    for name in misses {
        assert!(!domains.contains(name), "matched {name}");
    }
}

#[test]
fn small_domain_vector() {
    let domains = domains(SMALL);
    let keys = ["ab", "zz", "cab", "dab"];
    assert_contents(&domains, &keys);
    matches(&domains, &keys, &["b", "aab", "ab.example", "d.ab"]);
}

#[test]
fn unordered_siblings_keep_their_edge_order() {
    let mut raw = decompress(SMALL).unwrap();
    raw.swap(62, 63);
    let domains = domains(&compress(&raw));
    let keys = ["az", "caz", "daz", "zb"];
    assert_contents(&domains, &keys);
    matches(&domains, &keys, &["ab", "zz"]);
}

#[test]
fn domain_vector() {
    let domains = domains(DOMAINS);
    for zone in [
        "example",
        "one.example",
        "sub.example",
        "red.mid.example",
        "a.both.example",
    ] {
        assert!(domains.overlaps(zone), "{zone}");
    }
    for zone in ["lan", "ample", "not.example", "x.exact.example"] {
        assert!(!domains.overlaps(zone), "{zone}");
    }
    assert_contents(
        &domains,
        &[
            "*.one.example",
            "+.both.example",
            "both.example",
            "+.pair.example",
            "pair.example",
            "+.sub.example",
            "along.one.example",
            "api.*.mid.example",
            "exact.example",
            "extra.deep.blue.mid.example",
            "web.blue.mid.example",
            "é.例子.example",
        ],
    );
    matches(
        &domains,
        &[
            "EXACT.Example",
            "both.example",
            "a.b.both.example",
            "pair.example",
            "x.sub.example",
            "x.y.sub.example",
            "x.one.example",
            "long.one.example",
            "api.blue.mid.example",
            "api.green.mid.example",
            "É.例子.example",
            "along.one.example",
            "extra.deep.blue.mid.example",
            "web.blue.mid.example",
        ],
        &[
            "x.exact.example",
            "exact.example.",
            "xboth.example",
            "sub.example",
            "xsub.example",
            "one.example",
            "x.y.one.example",
            "api.deep.blue.mid.example",
            "web.green.mid.example",
            "é.xn--fsqu00a.example",
        ],
    );
}

#[test]
fn ip_vector() {
    let Mrs::IpCidr(ranges) = parse(IP).unwrap() else {
        panic!("expected ipcidr behavior");
    };
    let ip = |s: &str| s.parse::<IpAddr>().unwrap();
    assert_eq!(
        ranges.ranges(),
        &[
            (ip("192.0.2.0"), ip("192.0.2.191")),
            (ip("198.51.100.7"), ip("198.51.100.7")),
            (ip("2001:db8:1::2"), ip("2001:db8:1::4")),
        ]
    );
    for name in [
        "192.0.2.0",
        "192.0.2.191",
        "198.51.100.7",
        "::ffff:198.51.100.7",
        "2001:db8:1::2",
        "2001:db8:1::3",
        "2001:db8:1::4",
    ] {
        assert!(ranges.contains(ip(name)), "missed {name}");
    }
    for name in [
        "192.0.1.255",
        "192.0.2.192",
        "198.51.100.8",
        "2001:db8:1::1",
        "2001:db8:1::5",
    ] {
        assert!(!ranges.contains(ip(name)), "matched {name}");
    }
}

#[test]
fn configured_behavior_must_match_the_header() {
    use crate::RuleSet;
    use MihomoBehavior::{Domain, Ipcidr};
    use rivulet_config::rules::RuleSetFormat::MihomoMrs;
    for (bytes, behavior, wrong) in [(DOMAINS, Domain, Ipcidr), (IP, Ipcidr, Domain)] {
        assert!(RuleSet::parse(MihomoMrs(Some(behavior)), bytes).is_ok());
        assert!(
            RuleSet::parse(MihomoMrs(Some(wrong)), bytes)
                .unwrap_err()
                .to_string()
                .contains("behavior mismatch")
        );
    }

    let set = RuleSet::parse(MihomoMrs(None), IP).unwrap();
    let hits = set.lookup("::ffff:192.0.2.191");
    assert_eq!(hits[0].value, "192.0.2.0-192.0.2.191");

    let set = RuleSet::parse(MihomoMrs(None), DOMAINS).unwrap();
    let hits = set.lookup("api.blue.mid.example");
    assert_eq!(hits[0].value, "api.*.mid.example");
    assert_eq!(hits[0].field, "domain_wildcard");
    let hits = set.lookup("É.例子.example");
    assert_eq!(hits[0].value, "é.例子.example");
    assert_eq!((set.items().domain, set.items().domain_suffix), (7, 3));
}

fn compress(raw: &[u8]) -> Vec<u8> {
    compress_to_vec(raw, CompressionLevel::Fastest)
}

fn assert_error(bytes: &[u8], expected: &str) {
    let error = parse(bytes).unwrap_err().to_string();
    assert!(
        error.contains(expected),
        "{error} should mention {expected}"
    );
}

fn changed(data: &[u8], offset: usize, change: &[u8]) -> Vec<u8> {
    let mut data = data.to_vec();
    data[offset..offset + change.len()].copy_from_slice(change);
    data
}

#[test]
fn metadata_and_extra_frames() {
    let raw = decompress(SMALL).unwrap();
    for count in [0i64, -1, 42] {
        let mut data = changed(&raw, 5, &count.to_be_bytes());
        data[20] = 3;
        data.splice(21..21, [1, 2, 3]);
        data.push(99);
        assert_contents(&domains(&compress(&data)), &["ab", "zz", "cab", "dab"]);
    }

    let mut frames = Vec::from([0x50, 0x2a, 0x4d, 0x18, 1, 0, 0, 0, b'x']);
    frames.extend(compress(&raw[..17]));
    frames.extend(compress(&raw[17..]));
    frames.extend(compress(b"trailing decompressed bytes"));
    assert_contents(&domains(&frames), &["ab", "zz", "cab", "dab"]);
}

#[test]
fn malformed_frames_and_size_limits() {
    assert_error(b"", "Zstandard");
    assert_error(b"invalid compression", "Zstandard");
    for i in 1..SMALL.len() {
        assert_error(&SMALL[..i], "Zstandard");
    }
    let bad_checksum = changed(SMALL, SMALL.len() - 1, &[SMALL[SMALL.len() - 1] ^ 1]);
    assert_error(&bad_checksum, "checksum");
    assert_error(&[SMALL, b"x"].concat(), "Zstandard");
    assert_error(&[0x50, 0x2a, 0x4d, 0x18, 1, 0, 0, 0], "truncated skippable");
    assert_error(&[0x28, 0xb5, 0x2f, 0xfd, 0, 0x80], "window");

    let empty_block = compress(&vec![0; 1 << 20]);
    assert_error(&empty_block.repeat(33), "decompressed input exceeds");
}

#[test]
fn malformed_headers_and_lengths() {
    let domain = decompress(SMALL).unwrap();
    let ip = decompress(IP).unwrap();
    for (data, offset, value, expected) in [
        (&domain, 0, 0, "magic"),
        (&domain, 3, 0, "file version 0"),
        (&domain, 4, 2, "behavior 2"),
        (&domain, 4, 255, "behavior 255"),
        (&domain, 21, 2, "domain payload version 2"),
        (&ip, 21, 2, "ipcidr payload version 2"),
    ] {
        assert_error(&compress(&changed(data, offset, &[value])), expected);
    }

    for (data, offset, field) in [
        (&domain, 13, "reserved area"),
        (&domain, 22, "domain terminal bitmap"),
        (&domain, 38, "domain child bitmap"),
        (&domain, 54, "domain edge labels"),
        (&ip, 22, "IP ranges"),
    ] {
        for length in [i64::MIN, -1, i64::MAX] {
            assert_error(
                &compress(&changed(data, offset, &length.to_be_bytes())),
                field,
            );
        }
        if offset != 13 {
            assert_error(&compress(&changed(data, offset, &[0; 8])), field);
        }
    }

    for data in [&domain, &ip] {
        for i in 0..data.len() {
            assert_error(&compress(&data[..i]), "truncated");
        }
    }
}

#[test]
fn malformed_tries() {
    let raw = decompress(SMALL).unwrap();
    for (offset, value, expected) in [
        (30, 1, "terminal bitmap"),
        (37, 0x79, "terminal bitmap"), // Empty terminal path.
        (46, 1, "child bitmap"),
        (52, 0x3e, "child bitmap"),
        (53, 0x55, "disconnected"),
        (53, 0, "too many edges"),
        (63, b'b', "sibling labels"),
        (67, 0xff, "UTF-8"),
    ] {
        assert_error(&compress(&changed(&raw, offset, &[value])), expected);
    }

    let mut enlarged = changed(&raw, 22, &2i64.to_be_bytes());
    enlarged.splice(38..38, [0; 8]);
    assert_error(&compress(&enlarged), "terminal bitmap");

    let mut enlarged = changed(&raw, 38, &2i64.to_be_bytes());
    enlarged.splice(54..54, [0; 8]);
    assert_error(&compress(&enlarged), "child bitmap");
}

#[test]
fn malformed_ip_ranges() {
    let raw = decompress(IP).unwrap();
    assert_error(&compress(&changed(&raw, 45, &[192])), "invalid IP range 0");
    assert_error(&compress(&changed(&raw, 46, &[1])), "invalid IP range 0");
}

#[test]
fn reordered_ranges_merge_after_unmapping() {
    let mut raw = decompress(IP).unwrap();
    let record = |addr: &str| addr.parse::<Ipv6Addr>().unwrap().octets();
    raw[30..46].copy_from_slice(&record("::ffff:198.51.100.8"));
    raw[46..62].copy_from_slice(&record("::ffff:198.51.100.9"));
    let Mrs::IpCidr(ranges) = parse(&compress(&raw)).unwrap() else {
        panic!("expected ipcidr behavior");
    };
    assert_eq!(
        ranges.ranges()[0],
        (
            "198.51.100.7".parse().unwrap(),
            "198.51.100.9".parse().unwrap()
        )
    );
    assert_eq!(ranges.ranges().len(), 2);
}

fn path(key: &[u8], every_node_terminal: bool) -> Result<Domains> {
    let nodes = key.len() + 1;
    let mut ends = vec![0; nodes.div_ceil(64) * 8];
    let mut layout = vec![0; (2 * key.len() + 1).div_ceil(64) * 8];
    let set = |map: &mut [u8], i| map[byte(i)] |= 1 << (i % 8);
    set(&mut ends, key.len());
    for i in 0..key.len() {
        set(&mut layout, 2 * i + 1);
        if every_node_terminal {
            set(&mut ends, i + 1);
        }
    }
    set(&mut layout, 2 * key.len());
    let part = |from_end: usize, len: usize| (from_end, len);
    let parts = Parts {
        ends: part(ends.len() + layout.len() + key.len(), ends.len()),
        layout: part(layout.len() + key.len(), layout.len()),
        labels: part(key.len(), key.len()),
    };
    let data = [&ends[..], &layout[..], key].concat();
    Domains::new(data, parts, &mut Room::new(usize::MAX))
}

#[test]
fn wildcard_and_case_boundaries() {
    matches(
        &path(b"elpmaxe.a*", false).unwrap(),
        &["ba.example"],
        &["a.example", "b.ba.example", "ab.example"],
    );
    matches(&path(b"*", false).unwrap(), &["a"], &["a.b", ""]);
    matches(
        &path(b"elpmaxe.*.*.ipa", false).unwrap(),
        &["api.x.y.example"],
        &["api.x.example", "api.x.y.z.example", "api..y.example"],
    );
    matches(
        &path("tset.子例.σ.i".as_bytes(), false).unwrap(),
        &["İ.Σ.例子.test"],
        &["i.ς.例子.test"],
    );
    matches(
        &path(b"elpmaxe.+.a", false).unwrap(),
        &["a.x.example", "x.example", "x.y.example"],
        &["example", "xexample"],
    );
    matches(
        &path(b"elpmaxe.+a", false).unwrap(),
        &["a.example", "x.y.example"],
        &["example"],
    );
    matches(
        &path(b"elpmaxe.a+", false).unwrap(),
        &["xa.example", "a.xa.example"],
        &["a.example", "x.example"],
    );
    matches(
        &path(b"elpmaxe.laitrap.*a", false).unwrap(),
        &[],
        &[
            "x.partial.example",
            "xa.partial.example",
            "x.y.partial.example",
        ],
    );
}

#[test]
fn domain_key_work_is_bounded() {
    assert!(
        path(&vec![b'a'; 10_000], true)
            .unwrap_err()
            .to_string()
            .contains("terminal paths exceed")
    );
}

#[test]
fn randomized_bytes_and_vector_mutations_do_not_panic() {
    let mut random = 0x8e72_5f39u32;
    let mut next = || {
        random ^= random << 13;
        random ^= random >> 17;
        random ^= random << 5;
        random as u8
    };
    for length in 0..1024 {
        let mut bytes: Vec<_> = (0..length).map(|_| next()).collect();
        let _ = parse(&bytes);
        let _ = parse(&compress(&bytes));
        if let Some(magic) = bytes.get_mut(..4) {
            magic.copy_from_slice(&[0x28, 0xb5, 0x2f, 0xfd]);
            // Keep the window small so random frame headers do not dominate the test.
            if bytes.len() >= 6 {
                bytes[4] &= 0x04;
                bytes[5] &= 0x07;
            }
            let _ = parse(&bytes);
        }
    }
    for sample in [SMALL, DOMAINS, IP] {
        let raw = decompress(sample).unwrap();
        for offset in 0..raw.len() {
            let _ = parse(&compress(&changed(
                &raw,
                offset,
                &[raw[offset] ^ next().max(1)],
            )));
        }
    }
}
