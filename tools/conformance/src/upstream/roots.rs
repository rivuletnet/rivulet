//! The Chrome Root Store at a naiveproxy commit, and the trust data
//! generated from it into `crates/tls/src/data`.
use super::github;
use crate::Result;
use boring::{nid::Nid, x509::X509};
use regex::Regex;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

const DIR: &str = "src/net/data/ssl/chrome_root_store";
/// Where the generated trust data lives.
pub const DATA: &str = "crates/tls/src/data";

/// One TLS trust anchor of the store.
#[derive(Debug)]
pub struct Root {
    /// SHA-256 of the certificate.
    pub sha256: String,
    /// Subject common name (or organization).
    pub name: String,
    /// The PEM text as it appears in the store.
    pub pem: String,
    /// Trust anchor IDs, raw bytes.
    pub ids: Vec<Vec<u8>>,
    /// The textproto entry without its certificate, so that changed
    /// constraints show up even when the certificate is the same.
    pub entry: String,
}

/// The TLS trust anchors of one store, in textproto order.
#[derive(Debug)]
pub struct Store {
    pub roots: Vec<Root>,
}

/// Decodes a protobuf text-format string literal body (C escapes).
fn unescape(literal: &str) -> Result<Vec<u8>> {
    let mut out = vec![];
    let mut bytes = literal.bytes().peekable();
    while let Some(b) = bytes.next() {
        if b != b'\\' {
            out.push(b);
            continue;
        }
        let e = bytes.next().ok_or("dangling escape")?;
        out.push(match e {
            b'0'..=b'7' => {
                let mut v = u32::from(e - b'0');
                for _ in 0..2 {
                    match bytes.peek() {
                        Some(&d @ b'0'..=b'7') => {
                            v = v * 8 + u32::from(d - b'0');
                            bytes.next();
                        }
                        _ => break,
                    }
                }
                u8::try_from(v)?
            }
            b'x' => {
                let mut v = 0u8;
                for _ in 0..2 {
                    let d = bytes.next().ok_or("short hex escape")?;
                    v = v * 16 + (d as char).to_digit(16).ok_or("bad hex escape")? as u8;
                }
                v
            }
            b'n' => b'\n',
            b'r' => b'\r',
            b't' => b'\t',
            b'a' => 7,
            b'b' => 8,
            b'f' => 12,
            b'v' => 11,
            b'\\' | b'\'' | b'"' | b'?' => e,
            _ => return Err(format!("unknown escape \\{}", e as char).into()),
        });
    }
    Ok(out)
}

fn subject(pem: &str) -> Result<String> {
    let cert = X509::from_pem(pem.as_bytes())?;
    let name = cert.subject_name();
    for nid in [Nid::COMMONNAME, Nid::ORGANIZATIONNAME] {
        if let Some(entry) = name.entries_by_nid(nid).next() {
            return Ok(entry.data().as_utf8()?.to_string());
        }
    }
    Ok("(no name)".into())
}

/// Parses `root_store.textproto` against the certificates it references.
pub fn parse(textproto: &str, certificates: &[&str]) -> Result<Store> {
    let pem = Regex::new(r"(?s)-----BEGIN CERTIFICATE-----.*?-----END CERTIFICATE-----")?;
    let mut by_digest = BTreeMap::new();
    for text in certificates {
        for m in pem.find_iter(text) {
            let der = X509::from_pem(m.as_str().as_bytes())?.to_der()?;
            by_digest.insert(
                hex::encode(boring::sha::sha256(&der)),
                m.as_str().to_owned(),
            );
        }
    }
    let block = Regex::new(r"(?ms)^(trust_anchors|additional_certs) \{(.*?)^\}")?;
    let digest = Regex::new(r#"(?m)^  sha256_hex: "([a-f0-9]{64})""#)?;
    let id = Regex::new(r#"(?m)^  trust_anchor_id: ("[^"]+")"#)?;
    let anchor = Regex::new(r"(?m)^  tls_trust_anchor: true$")?;
    let mut roots = vec![];
    for c in block.captures_iter(textproto) {
        let body = &c[2];
        if &c[1] == "additional_certs" && !anchor.is_match(body) {
            continue;
        }
        let digests: Vec<_> = digest.captures_iter(body).collect();
        let [d] = digests.as_slice() else {
            return Err("root entry without exactly one sha256_hex".into());
        };
        let sha256 = d[1].to_owned();
        let pem = by_digest
            .get(&sha256)
            .ok_or_else(|| format!("certificate {sha256} missing"))?
            .clone();
        let ids = id
            .captures_iter(body)
            .map(|m| unescape(&m[1][1..m[1].len() - 1]))
            .collect::<Result<_>>()?;
        roots.push(Root {
            name: subject(&pem)?,
            sha256,
            pem,
            ids,
            entry: format!("{} {{{body}}}", &c[1]),
        });
    }
    if roots.is_empty() {
        return Err("no root certificates".into());
    }
    Ok(Store { roots })
}

/// The store at a commit.
pub fn load(commit: &str) -> Result<Store> {
    let read = |name: &str| github::text(commit, &format!("{DIR}/{name}"));
    let root = read("root_store.certs")?;
    // Older stores (before about Chrome 120) have no additional certificates.
    let additional = github::raw(commit, &format!("{DIR}/additional.certs"))?
        .map(String::from_utf8)
        .transpose()?
        .unwrap_or_default();
    parse(&read("root_store.textproto")?, &[&root, &additional])
}

/// The two generated files, `roots.pem` and `anchors.rs`.
pub fn render(store: &Store, tag: &str, commit: &str) -> [String; 2] {
    let header = format!(
        "Generated from naiveproxy {tag} (commit {commit}) by rivulet-conformance upstream update"
    );
    let pems: Vec<_> = store.roots.iter().map(|r| r.pem.as_str()).collect();
    let roots = format!("# {header}\n{}\n", pems.join("\n"));
    let ids: BTreeSet<_> = store.roots.iter().flat_map(|r| r.ids.iter()).collect();
    let mut anchors = format!(
        "// {header}\npub const TAG: &str = \"{tag}\";\n#[rustfmt::skip]\npub const IDS: &[u8] = &[\n"
    );
    for id in ids {
        let entry: Vec<_> = std::iter::once(id.len() as u8)
            .chain(id.iter().copied())
            .map(|b| format!("0x{b:02x}"))
            .collect();
        anchors += &format!("    {},\n", entry.join(", "));
    }
    anchors += "];\n";
    [roots, anchors]
}

fn without_header(text: &str) -> &str {
    text.split_once('\n').map_or("", |(_, rest)| rest)
}

/// Whether the generated data on disk already matches `store`.
pub fn data_matches(store: &Store, tag: &str, commit: &str) -> Result<bool> {
    let [roots, anchors] = render(store, tag, commit);
    let disk = |name: &str| fs::read_to_string(Path::new(DATA).join(name));
    let anchors_disk = disk("anchors.rs")?;
    Ok(
        without_header(&disk("roots.pem")?) == without_header(&roots)
            && without_header(&anchors_disk) == without_header(&anchors),
    )
}

/// Writes the generated data for `store`.
pub fn write(store: &Store, tag: &str, commit: &str) -> Result<()> {
    if store.roots.iter().all(|r| r.ids.is_empty()) {
        return Err("the root store has no trust anchor IDs".into());
    }
    let [roots, anchors] = render(store, tag, commit);
    for (name, text) in [("roots.pem", roots), ("anchors.rs", anchors)] {
        let mut tmp = tempfile::NamedTempFile::new_in(DATA)?;
        std::io::Write::write_all(&mut tmp, text.as_bytes())?;
        tmp.persist(Path::new(DATA).join(name))?;
    }
    Ok(())
}

fn id_hex(ids: &[Vec<u8>]) -> Vec<String> {
    ids.iter().map(hex::encode).collect()
}

/// Added, removed and changed anchors between two stores.
pub fn diff(base: &Store, target: &Store) -> Value {
    let index = |s: &Store| -> BTreeMap<String, usize> {
        s.roots
            .iter()
            .enumerate()
            .map(|(i, r)| (r.sha256.clone(), i))
            .collect()
    };
    let (b, t) = (index(base), index(target));
    let describe =
        |r: &Root| json!({"sha256": r.sha256, "name": r.name, "trust_anchor_ids": id_hex(&r.ids)});
    let added: Vec<_> = target
        .roots
        .iter()
        .filter(|r| !b.contains_key(&r.sha256))
        .map(describe)
        .collect();
    let removed: Vec<_> = base
        .roots
        .iter()
        .filter(|r| !t.contains_key(&r.sha256))
        .map(describe)
        .collect();
    let changed: Vec<_> = target
        .roots
        .iter()
        .filter_map(|r| {
            let old = &base.roots[*b.get(&r.sha256)?];
            (old.entry != r.entry).then(|| {
                json!({"sha256": r.sha256, "name": r.name,
                    "trust_anchor_ids": [id_hex(&old.ids), id_hex(&r.ids)],
                    "entry": [old.entry, r.entry]})
            })
        })
        .collect();
    json!({
        "count": [base.roots.len(), target.roots.len()],
        "added": added,
        "removed": removed,
        "changed": changed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unescapes_octal_and_hex() {
        assert_eq!(
            unescape(r"\202\337\023\002\001").unwrap(),
            [0x82, 0xdf, 0x13, 0x02, 0x01]
        );
        assert_eq!(unescape(r#"a\x41\"\\"#).unwrap(), b"aA\"\\");
    }

    #[test]
    fn regenerating_the_pinned_store_reproduces_the_committed_data() {
        // The committed data must be exactly what `render` produces for its
        // own certificates and IDs, so that `upstream update` is a pure
        // function of the upstream store.
        let pem = include_str!("../../../../crates/tls/src/data/roots.pem");
        let anchors = include_str!("../../../../crates/tls/src/data/anchors.rs");
        let id_line = Regex::new(r"(?m)^    (0x[0-9a-f]{2}(?:, 0x[0-9a-f]{2})*),$").unwrap();
        let ids: Vec<Vec<u8>> = id_line
            .captures_iter(anchors)
            .map(|c| {
                c[1].split(", ")
                    .skip(1)
                    .map(|b| u8::from_str_radix(&b[2..], 16).unwrap())
                    .collect()
            })
            .collect();
        let certs =
            Regex::new(r"(?s)-----BEGIN CERTIFICATE-----.*?-----END CERTIFICATE-----").unwrap();
        let mut roots: Vec<Root> = certs
            .find_iter(pem)
            .map(|m| Root {
                sha256: String::new(),
                name: String::new(),
                pem: m.as_str().to_owned(),
                ids: vec![],
                entry: String::new(),
            })
            .collect();
        roots[0].ids = ids;
        let pin = super::super::pinned();
        let store = Store { roots };
        let [roots, anchors_out] = render(&store, &pin.tag, &pin.commit);
        assert_eq!(roots, pem);
        assert_eq!(anchors_out, anchors);
    }
}
