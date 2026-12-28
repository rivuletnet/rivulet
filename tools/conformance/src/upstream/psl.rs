//! The Public Suffix List as Chromium ships it
//! (net/base/registry_controlled_domains/effective_tld_names.dat) and the
//! data generated from it into `crates/route/src/data/public_suffix.rs` (one
//! list, in the kernel, for the panel and the apps).
//!
//! Both sections count, the ICANN one and the private one, as in Chromium's default for cookies:
//! `user.github.io` is its own registrable domain. The data keeps the sections apart, so flows can also be
//! grouped by the ICANN section alone. Rules in Unicode are written in their ASCII (Punycode) form, the
//! form the kernel keeps names in.
use super::github;
use crate::Result;
use serde_json::{Value, json};
use std::{collections::BTreeSet, fs, path::Path};

const SOURCE: &str = "src/net/base/registry_controlled_domains/effective_tld_names.dat";
pub const DATA: &str = "crates/route/src/data";
const FILE: &str = "public_suffix.rs";

/// The rules of one section, in ASCII: plain ones (`co.uk`), wildcards
/// without their `*.` (`ck` for `*.ck`) and exceptions without their `!`
/// (`www.ck`).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Section {
    pub rules: BTreeSet<String>,
    pub wildcards: BTreeSet<String>,
    pub exceptions: BTreeSet<String>,
}

impl Section {
    fn len(&self) -> usize {
        self.rules.len() + self.wildcards.len() + self.exceptions.len()
    }
    fn all(&self) -> impl Iterator<Item = String> + '_ {
        let rules = self.rules.iter().cloned();
        let wildcards = self.wildcards.iter().map(|w| format!("*.{w}"));
        let exceptions = self.exceptions.iter().map(|e| format!("!{e}"));
        rules.chain(wildcards).chain(exceptions)
    }
}

/// The list: the ICANN section (everything outside the private one) and
/// the private section, which grouping by the ICANN section alone leaves
/// out (`githubusercontent.com` stays one site).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct List {
    pub icann: Section,
    pub private: Section,
}

impl List {
    fn len(&self) -> usize {
        self.icann.len() + self.private.len()
    }
    fn all(&self) -> BTreeSet<String> {
        let private = self.private.all().map(|r| format!("{r} (private)"));
        self.icann.all().chain(private).collect()
    }
}

/// Parses the list: one rule per line, up to the first whitespace;
/// comments (`//`) and empty lines skipped. Rules between the
/// `===BEGIN PRIVATE DOMAINS===` and `===END PRIVATE DOMAINS===` comments
/// are the private section.
pub fn parse(source: &str) -> Result<List> {
    let mut list = List::default();
    let mut private = false;
    for (n, line) in source.lines().enumerate() {
        if line.starts_with("//") {
            if line.contains("===BEGIN PRIVATE DOMAINS===") {
                private = true;
            } else if line.contains("===END PRIVATE DOMAINS===") {
                private = false;
            }
            continue;
        }
        let line = line.split_whitespace().next().unwrap_or("");
        if line.is_empty() || line.starts_with("//") {
            continue;
        }
        let bad = |why: &str| format!("line {}: {line}: {why}", n + 1);
        let section = if private {
            &mut list.private
        } else {
            &mut list.icann
        };
        let (set, rule) = if let Some(rule) = line.strip_prefix('!') {
            (&mut section.exceptions, rule)
        } else if let Some(rule) = line.strip_prefix("*.") {
            (&mut section.wildcards, rule)
        } else {
            (&mut section.rules, line)
        };
        if rule.contains('*') || rule.contains('!') {
            return Err(bad("a wildcard or exception other than at the start").into());
        }
        let ascii = to_ascii(rule).map_err(|e| bad(&e))?;
        set.insert(ascii);
    }
    if list.icann.rules.len() + list.private.rules.len() < 1000 {
        return Err(format!(
            "only {} rules: not the public suffix list",
            list.icann.rules.len() + list.private.rules.len()
        )
        .into());
    }
    Ok(list)
}

/// A name with each label in its ASCII form: lowercase ASCII labels as
/// they are, others Punycode-encoded behind `xn--` (the list's Unicode
/// rules are lowercase already).
fn to_ascii(name: &str) -> std::result::Result<String, String> {
    let labels: Vec<String> = name
        .split('.')
        .map(|label| {
            if label.is_empty() {
                Err("an empty label".to_owned())
            } else if label.is_ascii() {
                Ok(label.to_ascii_lowercase())
            } else {
                Ok(format!("xn--{}", punycode(label)))
            }
        })
        .collect::<std::result::Result<_, _>>()?;
    Ok(labels.join("."))
}

/// RFC 3492 Punycode encoding of `input`.
fn punycode(input: &str) -> String {
    const BASE: u32 = 36;
    const TMIN: u32 = 1;
    const TMAX: u32 = 26;
    const SKEW: u32 = 38;
    const DAMP: u32 = 700;
    fn adapt(mut delta: u32, points: u32, first: bool) -> u32 {
        delta /= if first { DAMP } else { 2 };
        delta += delta / points;
        let mut k = 0;
        while delta > ((BASE - TMIN) * TMAX) / 2 {
            delta /= BASE - TMIN;
            k += BASE;
        }
        k + (BASE - TMIN + 1) * delta / (delta + SKEW)
    }
    fn digit(d: u32) -> char {
        char::from(if d < 26 {
            b'a' + d as u8
        } else {
            b'0' + (d - 26) as u8
        })
    }
    let chars: Vec<u32> = input.chars().map(u32::from).collect();
    let mut out: String = input.chars().filter(char::is_ascii).collect();
    let basic = out.len() as u32;
    if basic > 0 {
        out.push('-');
    }
    let (mut n, mut delta, mut bias, mut handled) = (0x80u32, 0u32, 72u32, basic);
    while (handled as usize) < chars.len() {
        let m = chars
            .iter()
            .copied()
            .filter(|&c| c >= n)
            .min()
            .expect("non-ASCII left");
        delta += (m - n) * (handled + 1);
        n = m;
        for &c in &chars {
            if c < n {
                delta += 1;
            }
            if c == n {
                let mut q = delta;
                let mut k = BASE;
                loop {
                    let t = if k <= bias {
                        TMIN
                    } else if k >= bias + TMAX {
                        TMAX
                    } else {
                        k - bias
                    };
                    if q < t {
                        break;
                    }
                    out.push(digit(t + (q - t) % (BASE - t)));
                    q = (q - t) / (BASE - t);
                    k += BASE;
                }
                out.push(digit(q));
                bias = adapt(delta, handled + 1, handled == basic);
                delta = 0;
                handled += 1;
            }
        }
        delta += 1;
        n += 1;
    }
    out
}

/// The list at a commit.
pub fn load(commit: &str) -> Result<List> {
    parse(&github::text(commit, SOURCE)?)
}

/// `crates/route/src/data/public_suffix.rs` for `list`.
pub fn render(list: &List, tag: &str, commit: &str) -> String {
    let mut out = format!(
        "// Generated from naiveproxy {tag} (commit {commit}) by rivulet-conformance upstream update\n\
         // The Public Suffix List as Chromium ships it\n\
         // (net/base/registry_controlled_domains/effective_tld_names.dat), both sections, in ASCII.\n\
         // This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0. If a\n\
         // copy of the MPL was not distributed with this file, You can obtain one at\n\
         // https://mozilla.org/MPL/2.0/.\n"
    );
    for (prefix, section_about, section) in [
        ("", "ICANN section", &list.icann),
        ("PRIVATE_", "Private section", &list.private),
    ] {
        for (name, about, set) in [
            ("RULES", "plain rules, sorted.", &section.rules),
            (
                "WILDCARDS",
                "wildcard rules without their `*.`, sorted.",
                &section.wildcards,
            ),
            (
                "EXCEPTIONS",
                "exception rules without their `!`, sorted.",
                &section.exceptions,
            ),
        ] {
            out += &format!(
                "/// {section_about}: {about}\n#[rustfmt::skip]\npub(crate) const {prefix}{name}: &[&str] = &[\n"
            );
            for rule in set {
                out += &format!("    \"{rule}\",\n");
            }
            out += "];\n";
        }
    }
    out
}

fn without_header(text: &str) -> &str {
    text.split_once('\n').map_or("", |(_, rest)| rest)
}

/// Whether the generated data on disk already matches `list`.
pub fn data_matches(list: &List, tag: &str, commit: &str) -> Result<bool> {
    let disk = fs::read_to_string(Path::new(DATA).join(FILE)).unwrap_or_default();
    Ok(without_header(&disk) == without_header(&render(list, tag, commit)))
}

/// Writes the generated data for `list`.
pub fn write(list: &List, tag: &str, commit: &str) -> Result<()> {
    fs::create_dir_all(DATA)?;
    let mut tmp = tempfile::NamedTempFile::new_in(DATA)?;
    std::io::Write::write_all(&mut tmp, render(list, tag, commit).as_bytes())?;
    tmp.persist(Path::new(DATA).join(FILE))?;
    Ok(())
}

/// Added and removed rules between two lists.
pub fn diff(base: &List, target: &List) -> Value {
    let (base, target) = (base.all(), target.all());
    json!({
        "count": [base.len(), target.len()],
        "added": target.difference(&base).collect::<Vec<_>>(),
        "removed": base.difference(&target).collect::<Vec<_>>(),
    })
}

/// How many rules `list` has, for messages.
pub fn count(list: &List) -> usize {
    list.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn punycode_follows_rfc_3492() {
        assert_eq!(punycode("bücher"), "bcher-kva");
        assert_eq!(punycode("公司"), "55qx5d");
        assert_eq!(punycode("ελ"), "qxam");
        assert_eq!(to_ascii("公司.cn").unwrap(), "xn--55qx5d.cn");
        // RFC 3492 section 7.1, (L) Japanese.
        assert_eq!(punycode("3年B組金八先生"), "3B-ww4c5e180e575a65lsy2b");
    }

    #[test]
    fn rules_wildcards_and_exceptions_are_told_apart() {
        let mut source: String = (0..1000).map(|i| format!("t{i}\n")).collect();
        source += "// ===BEGIN ICANN DOMAINS===\nco.uk\n*.ck\n!www.ck\n公司.cn\n\n// a comment\n";
        source += "// ===END ICANN DOMAINS===\n// ===BEGIN PRIVATE DOMAINS===\ngithub.io    trailing\n*.private.example\n// ===END PRIVATE DOMAINS===\n";
        let list = parse(&source).unwrap();
        assert!(list.icann.rules.contains("co.uk") && list.private.rules.contains("github.io"));
        assert!(!list.icann.rules.contains("github.io"));
        assert!(list.icann.rules.contains("xn--55qx5d.cn"));
        assert_eq!(list.icann.wildcards, BTreeSet::from(["ck".to_owned()]));
        assert_eq!(
            list.private.wildcards,
            BTreeSet::from(["private.example".to_owned()])
        );
        assert_eq!(list.icann.exceptions, BTreeSet::from(["www.ck".to_owned()]));
        assert!(parse("co.uk\n").is_err(), "too short to be the list");
    }
}
