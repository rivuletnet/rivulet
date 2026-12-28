//! Chromium's built-in blocklist of SubjectPublicKeyInfo hashes
//! (`kSPKIBlockList` in net/cert/cert_verify_proc_blocklist.inc) and the
//! data generated from it into `crates/tls/src/data/blocklist.rs`.
//!
//! The list's other array, `kKnownInterceptionList`, only labels
//! connections and never rejects one (net/cert/cert_verify_proc.cc), so it
//! is not generated.
use super::{github, roots::DATA};
use crate::Result;
use regex::Regex;
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::Path};

const SOURCE: &str = "src/net/cert/cert_verify_proc_blocklist.inc";
const FILE: &str = "blocklist.rs";

/// Blocked SPKI hashes, each with the file name Chromium keeps the
/// misissued certificate or key under (net/data/ssl/blocklist/).
pub type Blocklist = BTreeMap<[u8; 32], String>;

/// Parses the `kSPKIBlockList` array.
pub fn parse(source: &str) -> Result<Blocklist> {
    let array = Regex::new(r"(?s)kSPKIBlockList\[\]\[[^\]]+\]\s*=\s*\{(.*?)\n\};")?;
    let body = array
        .captures(source)
        .ok_or("kSPKIBlockList not found")?
        .get(1)
        .ok_or("empty kSPKIBlockList")?
        .as_str();
    // Most entries name a certificate (`.pem`); a few only a key (`.key`).
    let entry = Regex::new(r"(?s)//\s*([0-9a-f]{64}\.(?:pem|key))\s*\{([^}]*)\}")?;
    let byte = Regex::new(r"0x([0-9a-fA-F]{2})")?;
    let mut list = Blocklist::new();
    for c in entry.captures_iter(body) {
        let bytes: Vec<u8> = byte
            .captures_iter(&c[2])
            .map(|b| u8::from_str_radix(&b[1], 16))
            .collect::<std::result::Result<_, _>>()?;
        let hash: [u8; 32] = bytes
            .try_into()
            .map_err(|_| format!("{}: not a SHA-256 hash", &c[1]))?;
        list.insert(hash, c[1].to_owned());
    }
    // Every element must have been matched with its comment.
    let elements = body.matches('{').count();
    if list.is_empty() || elements != list.len() {
        return Err(format!(
            "kSPKIBlockList: parsed {} of {elements} entries",
            list.len()
        )
        .into());
    }
    Ok(list)
}

/// The list at a commit.
pub fn load(commit: &str) -> Result<Blocklist> {
    parse(&github::text(commit, SOURCE)?)
}

/// `crates/tls/src/data/blocklist.rs` for `list`.
pub fn render(list: &Blocklist, tag: &str, commit: &str) -> String {
    let mut out = format!(
        "// Generated from naiveproxy {tag} (commit {commit}) by rivulet-conformance upstream update\n\
         // SHA-256 of each blocked SubjectPublicKeyInfo, sorted; from kSPKIBlockList in\n\
         // net/cert/cert_verify_proc_blocklist.inc. Comments name the certificate files.\n\
         #[rustfmt::skip]\n\
         pub const SPKIS: &[[u8; 32]] = &[\n"
    );
    for (hash, name) in list {
        let bytes: Vec<_> = hash.iter().map(|b| format!("0x{b:02x}")).collect();
        out += &format!("    // {name}\n    [{}],\n", bytes.join(", "));
    }
    out + "];\n"
}

fn without_header(text: &str) -> &str {
    text.split_once('\n').map_or("", |(_, rest)| rest)
}

/// Whether the generated data on disk already matches `list`.
pub fn data_matches(list: &Blocklist, tag: &str, commit: &str) -> Result<bool> {
    let disk = fs::read_to_string(Path::new(DATA).join(FILE)).unwrap_or_default();
    Ok(without_header(&disk) == without_header(&render(list, tag, commit)))
}

/// Writes the generated data for `list`.
pub fn write(list: &Blocklist, tag: &str, commit: &str) -> Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(DATA)?;
    std::io::Write::write_all(&mut tmp, render(list, tag, commit).as_bytes())?;
    tmp.persist(Path::new(DATA).join(FILE))?;
    Ok(())
}

/// Added and removed entries between two lists.
pub fn diff(base: &Blocklist, target: &Blocklist) -> Value {
    let only = |a: &Blocklist, b: &Blocklist| -> Vec<String> {
        a.iter()
            .filter(|(hash, _)| !b.contains_key(*hash))
            .map(|(hash, name)| format!("{} ({name})", hex::encode(hash)))
            .collect()
    };
    json!({
        "count": [base.len(), target.len()],
        "added": only(target, base),
        "removed": only(base, target),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "static constexpr uint8_t
    kSPKIBlockList[][crypto::hash::kSha256Size] = {
        // 2740d956b1127b791aa1b3cc644a4dbedba76186a23638b95102351a834ea861.pem
        {0x04, 0xdd, 0xe9, 0xaa, 0x9a, 0x79, 0xf6, 0x14, 0x98, 0x68, 0x23,
         0x25, 0xfa, 0x08, 0x70, 0x27, 0x67, 0x07, 0xfb, 0x9c, 0xa9, 0x53,
         0x84, 0x12, 0x0b, 0x46, 0x89, 0x32, 0x68, 0x49, 0x4f, 0xc9},
        // 0164d7ceae5bb909c272af151ff44b1177ae9b47d9424b94f1d9558c30934d19.pem
        {0x49, 0xdd, 0x35, 0x3d, 0xc2, 0xb9, 0x19, 0xa3, 0x77, 0x06, 0x45,
         0x11, 0x7d, 0x0e, 0x60, 0xc1, 0x61, 0x15, 0xe7, 0xd1, 0xbc, 0x25,
         0x9e, 0xef, 0xe7, 0x34, 0xb0, 0x0e, 0xa4, 0x34, 0xfe, 0x5f}
};

static constexpr uint8_t kKnownInterceptionList[][crypto::hash::kSha256Size] = {
    // 06fd20629c143b9eab28d2799caefc5d23fde267d16c631e3f5b8b4bab3f68e6.pem
    {0xe4, 0x7c, 0x5c, 0xd2, 0xdc, 0x8b, 0xab, 0xb4, 0xe5, 0x3f, 0x8a, 0x49,
     0x83, 0x92, 0x02, 0x75, 0xef, 0x6f, 0xfa, 0xac, 0xb0, 0x89, 0xe8, 0x7a,
     0x2c, 0x1f, 0xbe, 0x5a, 0x58, 0x5f, 0x05, 0xed},
};
";

    #[test]
    fn parses_only_the_block_list() {
        let list = parse(SAMPLE).unwrap();
        assert_eq!(list.len(), 2);
        let first = list.keys().next().unwrap();
        assert_eq!(first[..2], [0x04, 0xdd]);
        assert!(!list.keys().any(|h| h[0] == 0xe4));
    }

    #[test]
    fn regenerating_the_pinned_list_reproduces_the_committed_data() {
        let data = include_str!("../../../../crates/tls/src/data/blocklist.rs");
        let entry = Regex::new(r"// ([0-9a-f]{64}\.(?:pem|key))\n    \[([^\]]*)\]").unwrap();
        let list: Blocklist = entry
            .captures_iter(data)
            .map(|c| {
                let bytes: Vec<u8> = c[2]
                    .split(", ")
                    .map(|b| u8::from_str_radix(&b[2..], 16).unwrap())
                    .collect();
                (bytes.try_into().unwrap(), c[1].to_owned())
            })
            .collect();
        let pin = super::super::pinned();
        assert_eq!(render(&list, &pin.tag, &pin.commit), data);
        // naiveproxy v154.0.8037.49-5 added the compromised eMudhra
        // intermediates, for example this one.
        let emudhra = "49dd353dc2b919a3770645117d0e60c16115e7d1bc259eefe734b00ea434fe5f";
        assert!(list.keys().any(|h| hex::encode(h) == emudhra));
    }
}
