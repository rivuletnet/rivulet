//! Upstream source files Rivulet depends on, and how they changed between
//! two naiveproxy commits; the BoringSSL each side builds with.
use super::github;
use crate::Result;
use regex::Regex;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    process::Command,
};

/// What a group of upstream files drives on our side.
const AREAS: [(&str, &str); 6] = [
    (
        "naive",
        "Naive protocol and HTTP/2 behaviour (crates/protocols/naive)",
    ),
    ("tls", "TLS fingerprint (crates/tls)"),
    (
        "cert",
        "Certificate verification, root store and blocklist (crates/tls; CT and per-root constraints are not implemented)",
    ),
    ("boringssl", "BoringSSL (boring-sys)"),
    ("quic", "QUIC and HTTP/3 (not implemented)"),
    (
        "websocket",
        "Chrome's WebSocket handshake (crates/transport/src/ws, tools/conformance/websocket-handshake.json)",
    ),
];

/// Directories watched as a whole, under `src/`.
const WATCHED: [(&str, &str); 11] = [
    ("net/tools/naive/", "naive"),
    ("net/spdy/", "naive"),
    ("net/third_party/quiche/src/quiche/http2/", "naive"),
    ("net/socket/ssl_client_socket_impl.cc", "tls"),
    ("net/ssl/", "tls"),
    ("net/cert/", "cert"),
    ("net/data/ssl/chrome_root_store/", "cert"),
    ("net/quic/", "quic"),
    ("net/third_party/quiche/src/quiche/quic/", "quic"),
    ("third_party/boringssl/src/ssl/", "boringssl"),
    ("net/websockets/", "websocket"),
];

/// Where Rivulet cites upstream source, and the area each citation drives.
const CITERS: [(&str, &str); 6] = [
    ("crates/tls/src", "tls"),
    ("crates/protocols/naive/src", "naive"),
    ("specs/naive-h2.md", "naive"),
    ("crates/transport/src/ws", "websocket"),
    ("crates/transport/src/http1.rs", "websocket"),
    ("tools/conformance/websocket-handshake.json", "websocket"),
];

fn walk(path: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    if path.is_dir() {
        for entry in fs::read_dir(path)? {
            walk(&entry?.path(), files)?;
        }
    } else {
        files.push(path.to_owned());
    }
    Ok(())
}

/// Upstream files (relative to `src/`) that Rivulet's code and specs cite,
/// with the area of the citing file.
pub fn cited() -> Result<BTreeMap<String, BTreeSet<&'static str>>> {
    let path = Regex::new(
        r"\b(?:src/)?((?:net|base|components|third_party/boringssl/src)/[A-Za-z0-9_./-]+\.(?:cc|h|inc|textproto|certs))\b",
    )?;
    let mut cited: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
    for (root, area) in CITERS {
        let mut files = vec![];
        walk(Path::new(root), &mut files)?;
        for file in files {
            let Ok(text) = fs::read_to_string(&file) else {
                continue;
            };
            for c in path.captures_iter(&text) {
                let area = if c[1].starts_with("third_party/boringssl/") {
                    "boringssl"
                } else {
                    area
                };
                cited.entry(c[1].to_owned()).or_default().insert(area);
            }
        }
    }
    Ok(cited)
}

/// Tests, fuzzers and test data never reach the client's behaviour.
fn is_test(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    [
        "_unittest.",
        "_test.",
        "_test_util",
        "_fuzzer",
        "_perftest.",
    ]
    .iter()
    .any(|t| name.contains(t))
        || ["/test/", "/testdata/", "/fuzz/", "/test_tools/", "/tests/"]
            .iter()
            .any(|d| path.contains(d))
}

fn changes(
    base: &BTreeMap<String, String>,
    target: &BTreeMap<String, String>,
    keep: impl Fn(&str) -> bool,
) -> Vec<String> {
    let paths: BTreeSet<_> = base.keys().chain(target.keys()).collect();
    paths
        .into_iter()
        .filter(|p| keep(p) && !is_test(p))
        .filter_map(|p| match (base.get(p), target.get(p)) {
            (Some(a), Some(b)) if a == b => None,
            (Some(_), Some(_)) => Some(format!("M {p}")),
            (None, _) => Some(format!("A {p}")),
            (_, None) => Some(format!("D {p}")),
        })
        .collect()
}

/// Changed watched and cited files between two commits, by area.
pub fn diff(base: &str, target: &str) -> Result<Value> {
    let net = |commit| -> Result<BTreeMap<String, String>> {
        let mut files = BTreeMap::new();
        for dir in ["net", "third_party/boringssl/src"] {
            files.extend(
                github::tree(commit, &format!("src/{dir}"))?
                    .into_iter()
                    .map(|(p, sha)| (format!("{dir}/{p}"), sha)),
            );
        }
        Ok(files)
    };
    let (b, t) = (net(base)?, net(target)?);
    let cited = cited()?;
    let mut areas = serde_json::Map::new();
    for (area, description) in AREAS {
        let prefixes: Vec<_> = WATCHED
            .iter()
            .filter(|(_, a)| *a == area)
            .map(|(p, _)| *p)
            .collect();
        let changed = changes(&b, &t, |p| prefixes.iter().any(|w| p.starts_with(w)));
        let cited_changed = changes(&b, &t, |p| {
            cited.get(p).is_some_and(|areas| areas.contains(area))
                && !prefixes.iter().any(|w| p.starts_with(w))
        });
        areas.insert(
            area.into(),
            json!({"description": description, "watched": prefixes,
                "changed": changed, "cited_changed": cited_changed}),
        );
    }
    let cited_missing: Vec<_> = cited
        .keys()
        .filter(|p| {
            (p.starts_with("net/") || p.starts_with("third_party/boringssl/src/"))
                && !t.contains_key(*p)
        })
        .collect();
    Ok(json!({
        "commits": github::commits_between(base, target)?,
        "areas": areas,
        "cited": cited.len(),
        "cited_missing_in_target": cited_missing,
    }))
}

fn api_version(base_h: &str) -> Option<u64> {
    base_h
        .lines()
        .find_map(|l| l.strip_prefix("#define BORINGSSL_API_VERSION "))
        .and_then(|v| v.trim().parse().ok())
}

/// The BoringSSL a naiveproxy commit builds with.
pub fn boringssl(commit: &str) -> Result<Value> {
    let readme = github::text(commit, "src/third_party/boringssl/README.chromium")?;
    let field = |name: &str| {
        readme
            .lines()
            .find_map(|l| l.strip_prefix(name))
            .map(|v| v.trim().to_owned())
    };
    let header = github::text(
        commit,
        "src/third_party/boringssl/src/include/openssl/base.h",
    )?;
    // Older trees record the revision only in DEPS.
    let revision = match field("Revision:") {
        Some(r) => Some(r),
        None => github::text(commit, "src/DEPS")?.lines().find_map(|l| {
            let rest = l.trim().strip_prefix("'boringssl_revision':")?;
            Some(
                rest.trim()
                    .trim_end_matches(',')
                    .trim_matches('\'')
                    .to_owned(),
            )
        }),
    };
    Ok(json!({
        "revision": revision,
        "cpe": field("CPEPrefix:"),
        "api_version": api_version(&header),
    }))
}

/// The source directory of the `boring-sys` crate this workspace builds.
fn boring_sys() -> Result<(String, PathBuf)> {
    let output = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
        .args(["metadata", "--format-version", "1", "--locked"])
        .output()?;
    if !output.status.success() {
        return Err("cargo metadata failed".into());
    }
    let metadata: Value = serde_json::from_slice(&output.stdout)?;
    let package = metadata["packages"]
        .as_array()
        .and_then(|p| p.iter().find(|p| p["name"] == "boring-sys"))
        .ok_or("boring-sys is not a dependency")?;
    let manifest = Path::new(package["manifest_path"].as_str().ok_or("no manifest")?);
    Ok((
        package["version"].as_str().unwrap_or("?").to_owned(),
        manifest
            .parent()
            .ok_or("manifest without directory")?
            .join("deps/boringssl"),
    ))
}

/// Compares the BoringSSL that `boring-sys` vendors with the one at
/// `commit`, file by file, in the TLS-relevant directories.
pub fn against_boring_sys(commit: &str) -> Result<Value> {
    let (version, dir) = boring_sys()?;
    let upstream = github::tree(commit, "src/third_party/boringssl/src")?;
    let mut local = BTreeMap::new();
    for sub in ["ssl", "include/openssl"] {
        let mut files = vec![];
        walk(&dir.join(sub), &mut files)?;
        for file in files {
            let rel = file.strip_prefix(&dir)?.to_string_lossy().into_owned();
            local.insert(rel, github::blob_sha(&fs::read(&file)?));
        }
    }
    let in_scope = |p: &str| p.starts_with("ssl/") || p.starts_with("include/openssl/");
    let mut differing = changes(&local, &upstream, in_scope);
    // Implementation files first: they decide what goes on the wire.
    differing.sort_by_key(|c| !c[2..].starts_with("ssl/"));
    let same = local
        .iter()
        .filter(|(p, sha)| upstream.get(*p) == Some(sha))
        .count();
    let header = fs::read_to_string(dir.join("include/openssl/base.h"))?;
    Ok(json!({
        "crate": format!("boring-sys {version}"),
        "api_version": api_version(&header),
        "compared": ["ssl/", "include/openssl/"],
        "identical_files": same,
        "differing_files": differing,
    }))
}
