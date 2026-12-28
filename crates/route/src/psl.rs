//! The registrable domain of a name by the Public Suffix List: the kernel's
//! one list, generated from the one Chromium ships at the naiveproxy version
//! Rivulet follows (`rivulet-conformance upstream`), both its sections.
//! Grouping flows by site uses the ICANN section alone.

#[path = "data/public_suffix.rs"]
mod data;

/// The rules of one section of the list.
struct Section {
    rules: &'static [&'static str],
    wildcards: &'static [&'static str],
    exceptions: &'static [&'static str],
}

const ICANN: Section = Section {
    rules: data::RULES,
    wildcards: data::WILDCARDS,
    exceptions: data::EXCEPTIONS,
};
const PRIVATE: Section = Section {
    rules: data::PRIVATE_RULES,
    wildcards: data::PRIVATE_WILDCARDS,
    exceptions: data::PRIVATE_EXCEPTIONS,
};
const BOTH: &[Section] = &[ICANN, PRIVATE];
const ICANN_ONLY: &[Section] = &[ICANN];

/// Whether the last label has an explicit rule in the bundled list.
/// Unlike the implicit wildcard this excludes unknown local namespaces.
pub fn listed_tld(label: &str) -> bool {
    !label.contains('.')
        && BOTH.iter().any(|s| {
            s.rules.binary_search(&label).is_ok() || s.wildcards.binary_search(&label).is_ok()
        })
}

/// The public suffix of `name` (lowercase ASCII, without a trailing dot):
/// the longest matching rule, an exception rule winning over every other
/// one, and the last label when no rule matches. `None` for an empty name or an IP address.
pub fn public_suffix(name: &str) -> Option<&str> {
    suffix_by(name, BOTH)
}

fn suffix_by<'a>(name: &'a str, sections: &[Section]) -> Option<&'a str> {
    // DNS labels can also spell an address. In particular the PSL's
    // default rule would turn 192.0.2.1 into the unrelated site "2.1".
    if name.is_empty() || name.parse::<std::net::IpAddr>().is_ok() {
        return None;
    }
    // Every suffix of the name made of whole labels, longest first.
    let suffixes = std::iter::once(0)
        .chain(name.match_indices('.').map(|(i, _)| i + 1))
        .map(|start| &name[start..])
        .collect::<Vec<_>>();
    let found = |set: fn(&Section) -> &'static [&'static str], s: &str| {
        sections
            .iter()
            .any(|section| set(section).binary_search(&s).is_ok())
    };
    // An exception: its parent is the suffix.
    if let Some(exception) = suffixes.iter().find(|s| found(|x| x.exceptions, s)) {
        return Some(
            exception
                .split_once('.')
                .map_or(*exception, |(_, rest)| rest),
        );
    }
    let mut best: Option<&str> = None;
    for (i, suffix) in suffixes.iter().enumerate() {
        let wildcard = suffixes
            .get(i + 1)
            .is_some_and(|parent| found(|x| x.wildcards, parent));
        if found(|x| x.rules, suffix) || wildcard {
            best = Some(suffix);
            break;
        }
    }
    Some(best.unwrap_or_else(|| suffixes.last().copied().unwrap_or(name)))
}

/// The registrable domain of `name` (lowercase ASCII, without a trailing
/// dot): its public suffix and the one label before it, such as
/// `example.co.uk` for `www.example.co.uk`. `None` when the name is a
/// public suffix itself (`co.uk`, `github.io`).
pub fn registrable_domain(name: &str) -> Option<&str> {
    registrable_by(name, BOTH)
}

/// [`registrable_domain`] by the ICANN section of the list alone: the
/// suffixes companies registered for their customers' hosts do not
/// count, so `camo.githubusercontent.com` belongs to
/// `githubusercontent.com` and `user.github.io` to `github.io`. `None`
/// when the name is an ICANN public suffix itself (`co.uk`).
pub fn site_domain(name: &str) -> Option<&str> {
    registrable_by(name, ICANN_ONLY)
}

fn registrable_by<'a>(name: &'a str, sections: &[Section]) -> Option<&'a str> {
    let suffix = suffix_by(name, sections)?;
    if suffix.len() >= name.len() {
        return None;
    }
    let head = &name[..name.len() - suffix.len() - 1];
    let start = head.rfind('.').map_or(0, |i| i + 1);
    Some(&name[start..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_data_is_sorted_for_binary_search() {
        for set in [
            data::RULES,
            data::WILDCARDS,
            data::EXCEPTIONS,
            data::PRIVATE_RULES,
            data::PRIVATE_WILDCARDS,
            data::PRIVATE_EXCEPTIONS,
        ] {
            assert!(set.windows(2).all(|w| w[0] < w[1]));
        }
        assert!(data::RULES.len() > 5000);
        assert!(data::PRIVATE_RULES.len() > 1000);
    }

    #[test]
    fn site_domains_use_the_icann_section_only() {
        for (name, want) in [
            ("camo.githubusercontent.com", Some("githubusercontent.com")),
            ("raw.githubusercontent.com", Some("githubusercontent.com")),
            ("x.github.io", Some("github.io")),
            ("github.io", Some("github.io")),
            ("www.example.co.uk", Some("example.co.uk")),
            ("co.uk", None),
            ("com", None),
            ("b.c.kobe.jp", Some("b.c.kobe.jp")),
            ("www.city.kobe.jp", Some("city.kobe.jp")),
        ] {
            assert_eq!(site_domain(name), want, "{name}");
        }
        assert_eq!(
            registrable_domain("camo.githubusercontent.com"),
            Some("camo.githubusercontent.com")
        );
        assert!(listed_tld("io") && listed_tld("com") && !listed_tld("github.io"));
    }

    #[test]
    fn addresses_have_no_public_suffix_or_site_domain() {
        for ip in ["1.1.1.1", "192.0.2.1", "2001:db8::1", "::ffff:192.0.2.1"] {
            assert_eq!(public_suffix(ip), None);
            assert_eq!(registrable_domain(ip), None);
            assert_eq!(site_domain(ip), None);
        }
    }

    /// From the list's own test cases (publicsuffix.org/list/), the ones
    /// in ASCII.
    #[test]
    fn registrable_domains() {
        for (name, want) in [
            ("com", None),
            ("example.com", Some("example.com")),
            ("b.example.com", Some("example.com")),
            ("a.b.example.com", Some("example.com")),
            ("uk.com", None),
            ("example.uk.com", Some("example.uk.com")),
            ("b.example.uk.com", Some("example.uk.com")),
            ("test.ac", Some("test.ac")),
            ("mm", None),
            ("c.mm", None),
            ("b.c.mm", Some("b.c.mm")),
            ("a.b.c.mm", Some("b.c.mm")),
            ("jp", None),
            ("test.jp", Some("test.jp")),
            ("www.test.jp", Some("test.jp")),
            ("ac.jp", None),
            ("test.ac.jp", Some("test.ac.jp")),
            ("kyoto.jp", None),
            ("test.kyoto.jp", Some("test.kyoto.jp")),
            ("ide.kyoto.jp", None),
            ("b.ide.kyoto.jp", Some("b.ide.kyoto.jp")),
            ("a.b.ide.kyoto.jp", Some("b.ide.kyoto.jp")),
            ("c.kobe.jp", None),
            ("b.c.kobe.jp", Some("b.c.kobe.jp")),
            ("city.kobe.jp", Some("city.kobe.jp")),
            ("www.city.kobe.jp", Some("city.kobe.jp")),
            ("ck", None),
            ("test.ck", None),
            ("b.test.ck", Some("b.test.ck")),
            ("www.ck", Some("www.ck")),
            ("www.www.ck", Some("www.ck")),
            ("us", None),
            ("test.us", Some("test.us")),
            ("www.test.us", Some("test.us")),
            ("ak.us", None),
            ("test.ak.us", Some("test.ak.us")),
            ("k12.ak.us", None),
            ("test.k12.ak.us", Some("test.k12.ak.us")),
            // 食狮.com.cn and 公司.cn in ASCII.
            ("xn--85x722f.com.cn", Some("xn--85x722f.com.cn")),
            (
                "www.xn--85x722f.xn--55qx5d.cn",
                Some("xn--85x722f.xn--55qx5d.cn"),
            ),
            ("xn--55qx5d.cn", None),
            // Not listed: the last label is the suffix.
            ("example", None),
            ("example.example", Some("example.example")),
            ("b.example.example", Some("example.example")),
            // The private section counts.
            ("user.github.io", Some("user.github.io")),
            ("github.io", None),
            ("www.example.com.cn", Some("example.com.cn")),
        ] {
            assert_eq!(registrable_domain(name), want, "{name}");
        }
        assert_eq!(public_suffix("a.b.example.co.uk"), Some("co.uk"));
        assert_eq!(public_suffix(""), None);
    }
}
