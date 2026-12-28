//! Keep the production dependency graph and workspace lints explicit.

use rivulet_doccheck::repo_root;
use serde_json::Value;
use std::{collections::BTreeMap, fs, path::Path, process::Command};

fn layer(path: &str) -> Option<u8> {
    Some(match path {
        "crates/core" | "crates/windows" => 0,
        "crates/tls" | "crates/route" | "crates/config" => 1,
        "crates/transport" | "crates/netstack" | "crates/tun" | "crates/share" => 2,
        "crates/dns" | "crates/wireguard" => 3,
        p if p
            .strip_prefix("crates/protocols/")
            .is_some_and(|name| !name.contains('/')) =>
        {
            3
        }
        "crates/engine" => 4,
        "crates/control" => 5,
        "crates/cli" | "crates/embed" => 6,
        "e2e" | "tools/conformance" | "tools/ruler" | "tools/doccheck" => 7,
        _ => return None,
    })
}

// A reason for every deliberately allowed same-layer or upward dependency.
const LAYER_EXCEPTIONS: &[(&str, &str, &str)] = &[
    (
        "crates/route",
        "crates/config",
        "rule evaluation consumes the validated rule model",
    ),
    (
        "crates/engine",
        "crates/control",
        "the engine dispatches the shared control protocol",
    ),
    (
        "crates/protocols/tailscale",
        "crates/wireguard",
        "Tailscale uses the shared tunnel data plane",
    ),
    (
        "crates/protocols/wireguard",
        "crates/wireguard",
        "the endpoint uses the shared handshake and tunnel data plane",
    ),
    (
        "crates/protocols/mixed",
        "crates/protocols/http",
        "mixed dispatches HTTP handshakes",
    ),
    (
        "crates/protocols/mixed",
        "crates/protocols/socks",
        "mixed dispatches SOCKS handshakes",
    ),
];

fn layer_allows(from: &str, to: &str) -> bool {
    layer(from)
        .zip(layer(to))
        .is_some_and(|(from, to)| from > to)
        || LAYER_EXCEPTIONS
            .iter()
            .any(|&(a, b, _)| (from, to) == (a, b))
}

// Production implementations of cryptographic primitives must enter via the
// TLS crate. Encoding, randomness sources and secret-memory utilities are not
// primitive implementations. Test dependencies may use independent references.
const CRYPTO: &[&str] = &[
    "aead",
    "aes",
    "aes-gcm",
    "argon2",
    "blake2",
    "blake3",
    "boring",
    "boring-sys",
    "chacha20",
    "chacha20poly1305",
    "crypto_secretbox",
    "curve25519-dalek",
    "hkdf",
    "hmac",
    "md-5",
    "ml-kem",
    "openssl",
    "openssl-sys",
    "ring",
    "rustls",
    "salsa20",
    "sha1",
    "sha2",
    "sha3",
    "sodiumoxide",
    "tokio-boring",
    "tokio-rustls",
    "x25519-dalek",
];

fn crypto_allowed(path: &str, dependency: &str) -> bool {
    !path.starts_with("crates/")
        || path == "crates/tls"
        // Naive's wire padding already uses the BoringSSL RNG directly.
        || (path, dependency) == ("crates/protocols/naive", "boring")
        || !CRYPTO.contains(&dependency)
}

fn read_manifest(path: &Path) -> toml::Table {
    fs::read_to_string(path)
        .unwrap()
        .parse()
        .unwrap_or_else(|e| {
            panic!("{}: {e}", path.display());
        })
}

fn inherits_lints(manifest: &toml::Table) -> bool {
    manifest
        .get("lints")
        .and_then(|value| value.get("workspace"))
        .and_then(toml::Value::as_bool)
        == Some(true)
}

/// Sources that may use `unsafe`, each after a review of its safety argument.
/// Take one off when it no longer needs to be here.
const UNSAFE: [&str; UNSAFE_COUNT] = [
    "crates/cli/src/apps.rs",
    "crates/cli/src/codesign.rs",
    "crates/cli/src/inherit.rs",
    "crates/cli/src/lifeline/unix.rs",
    "crates/control/src/local/unix.rs",
    "crates/control/src/local/windows.rs",
    "crates/control/src/users/unix.rs",
    "crates/dns/tests/defunct.rs",
    "crates/embed/src/lib.rs",
    "crates/embed/tests/device.rs",
    "crates/embed/tests/platform.rs",
    "crates/embed/tests/stuck_names.rs",
    "crates/engine/src/insight/clock.rs",
    "crates/engine/src/memory.rs",
    "crates/engine/src/power/clock.rs",
    "crates/engine/src/power/mod.rs",
    "crates/engine/src/pressure.rs",
    "crates/engine/src/process/desktop/linux.rs",
    "crates/engine/src/process/desktop/macos.rs",
    "crates/engine/src/watch/mod.rs",
    "crates/engine/tests/attention_memory.rs",
    "crates/engine/tests/insight_findings_memory.rs",
    "crates/engine/tests/insight_layers_memory.rs",
    "crates/engine/tests/insight_memory.rs",
    "crates/engine/tests/insight_report_memory.rs",
    "crates/engine/tests/link_memory.rs",
    "crates/engine/tests/rule_set_memory.rs",
    "crates/engine/tests/timeline_memory.rs",
    "crates/engine/tests/traffic_hours_memory.rs",
    "crates/netstack/src/lib.rs",
    "crates/netstack/tests/inbox_memory.rs",
    "crates/protocols/tailscale/src/magicsock.rs",
    "crates/share/src/nearby/bonjour.rs",
    "crates/tls/src/lib.rs",
    "crates/transport/src/batch_udp/linux_send.rs",
    "crates/transport/src/batch_udp/plain.rs",
    "crates/transport/src/batch_udp/readiness.rs",
    "crates/transport/src/ifaddrs.rs",
    "crates/transport/src/lib.rs",
    "crates/transport/src/tcp_info.rs",
    "crates/tun/src/lib.rs",
    "crates/tun/tests/defunct.rs",
    "crates/tun/tests/system.rs",
    "crates/windows/src/lib.rs",
    "e2e/tests/block.rs",
    "e2e/tests/power_cut.rs",
    "e2e/tests/support/netns.rs",
    "e2e/tests/tailscale.rs",
    "e2e/tests/tun.rs",
    "tools/ruler/src/guard/load.rs",
    "tools/ruler/src/procstat.rs",
    "tools/ruler/src/udp.rs",
];
const UNSAFE_COUNT: usize = 52;

#[test]
fn unsafe_code_stays_in_the_reviewed_files() {
    let root = repo_root();
    let needle = concat!("allow(", "unsafe_code)");
    let found: Vec<String> = rivulet_doccheck::git_files(
        &root,
        &["--cached", "--others", "--exclude-standard", "--", "*.rs"],
    )
    .into_iter()
    .filter(|f| !f.starts_with("third_party"))
    .filter(|f| fs::read_to_string(root.join(f)).is_ok_and(|text| text.contains(needle)))
    .map(|f| f.to_string_lossy().into_owned())
    .collect();
    let added: Vec<_> = found
        .iter()
        .filter(|f| !UNSAFE.contains(&f.as_str()))
        .collect();
    let gone: Vec<_> = UNSAFE
        .iter()
        .filter(|f| !found.iter().any(|x| x == *f))
        .collect();
    assert!(
        added.is_empty() && gone.is_empty(),
        "review the unsafe code and list it in UNSAFE: {added:?}; no longer unsafe: {gone:?}"
    );
}

#[test]
fn one_toolchain_and_one_license() {
    let root = repo_root();
    let manifest = read_manifest(&root.join("Cargo.toml"));
    let toolchain = read_manifest(&root.join("rust-toolchain.toml"));
    let channel = toolchain["toolchain"]["channel"].as_str().unwrap();
    let license = manifest["workspace"]["package"]["license"].as_str();
    assert_eq!(license, Some("GPL-3.0-or-later"));
    let msrv = manifest["workspace"]["package"]["rust-version"]
        .as_str()
        .unwrap();
    assert!(
        channel
            .strip_prefix(msrv)
            .is_some_and(|p| p.starts_with('.')),
        "rust-version {msrv} and rust-toolchain.toml {channel} must name the same release"
    );
    let mut errors = Vec::new();
    for file in
        rivulet_doccheck::git_files(&root, &["--cached", "--", "Cargo.toml", "*/Cargo.toml"])
    {
        if file.starts_with("third_party") || !root.join(&file).is_file() {
            continue;
        }
        let table = read_manifest(&root.join(&file));
        if let Some(package) = table.get("package")
            && package.get("license").is_none_or(|value| {
                value.as_str() != license
                    && value.get("workspace").and_then(toml::Value::as_bool) != Some(true)
            })
        {
            errors.push(format!("{}: license.workspace = true", file.display()));
        }
    }
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

fn production_dependency(dependency: &Value) -> bool {
    dependency["kind"].as_str() != Some("dev")
}

#[test]
fn workspace_dependencies_follow_layers_and_use_workspace_lints() {
    let root = repo_root();
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = Command::new(cargo)
        .current_dir(&root)
        .args(["metadata", "--format-version", "1", "--no-deps", "--locked"])
        .output()
        .expect("cargo metadata");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let metadata: Value = serde_json::from_slice(&output.stdout).unwrap();
    let root = Path::new(metadata["workspace_root"].as_str().unwrap());
    let members = metadata["workspace_members"].as_array().unwrap();
    let packages: Vec<_> = metadata["packages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| members.contains(&p["id"]))
        .collect();
    assert_eq!(packages.len(), members.len());
    let paths: BTreeMap<_, _> = packages
        .iter()
        .map(|p| {
            let manifest = Path::new(p["manifest_path"].as_str().unwrap());
            let dir = manifest.parent().unwrap().strip_prefix(root).unwrap();
            (p["name"].as_str().unwrap(), dir.to_str().unwrap())
        })
        .collect();

    let root_manifest = read_manifest(&root.join("Cargo.toml"));
    let lints = &root_manifest["workspace"]["lints"];
    assert_eq!(lints["rust"]["unsafe_code"].as_str(), Some("deny"));
    assert!(matches!(
        lints["clippy"]["undocumented_unsafe_blocks"].as_str(),
        Some("warn" | "deny" | "forbid")
    ));

    let mut errors = Vec::new();
    for package in packages {
        let from = paths[package["name"].as_str().unwrap()];
        if layer(from).is_none() {
            errors.push(format!(
                "{from}: workspace member has no layer (experiments must remain independent)"
            ));
        }
        if !inherits_lints(&read_manifest(Path::new(
            package["manifest_path"].as_str().unwrap(),
        ))) {
            errors.push(format!(
                "{from}/Cargo.toml: inherit workspace lints with [lints] workspace = true"
            ));
        }
        for dependency in package["dependencies"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| production_dependency(d))
        {
            let name = dependency["name"].as_str().unwrap();
            if dependency["path"].is_string()
                && let Some(to) = paths.get(name)
                && !layer_allows(from, to)
            {
                errors.push(format!(
                    "{from} → {to}: dependency must point to a lower layer"
                ));
            }
            if !crypto_allowed(from, name) {
                errors.push(format!(
                    "{from}: use rivulet-tls instead of depending on {name}"
                ));
            }
        }
    }
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

#[test]
fn mechanical_rules_reject_new_violations_without_rejecting_existing_exceptions() {
    assert!(layer_allows(
        "crates/protocols/mixed",
        "crates/protocols/http"
    ));
    assert!(!layer_allows(
        "crates/protocols/http",
        "crates/protocols/mixed"
    ));
    assert!(!layer_allows(
        "crates/protocols/naive",
        "crates/protocols/http"
    ));
    assert!(!layer_allows("crates/core", "crates/engine"));
    assert!(layer_allows("crates/engine", "crates/control"));
    assert!(layer_allows(
        "crates/protocols/wireguard",
        "crates/wireguard"
    ));
    assert!(!layer_allows("crates/protocols/socks", "crates/wireguard"));
    assert_eq!(layer("experiments/scratch"), None);
    assert!(production_dependency(
        &serde_json::json!({"kind": "build", "target": "cfg(unix)"})
    ));
    assert!(!production_dependency(&serde_json::json!({"kind": "dev"})));
    assert!(crypto_allowed("crates/tls", "boring-sys"));
    assert!(!crypto_allowed("crates/protocols/socks", "ring"));
    assert!(!inherits_lints(
        &"[lints.rust]\nunsafe_code = 'allow'".parse().unwrap()
    ));
    assert!(inherits_lints(
        &"[lints]\nworkspace = true".parse().unwrap()
    ));
}

/// Paths of the source tree are read when a test runs: the shared compile
/// cache (sccache) may reuse a crate built in another checkout, with that
/// checkout's path compiled in, and the test would then read its files.
#[test]
fn sources_find_their_checkout_when_run() {
    let root = repo_root();
    let needle = concat!("env!(\"CARGO_", "MANIFEST_DIR\")");
    let mut errors = Vec::new();
    for file in rivulet_doccheck::git_files(
        &root,
        &["--cached", "--others", "--exclude-standard", "--", "*.rs"],
    ) {
        if file.starts_with("third_party") {
            continue;
        }
        let Ok(text) = fs::read_to_string(root.join(&file)) else {
            continue;
        };
        if text.contains(needle) {
            errors.push(format!(
                "{}: use std::env::var_os(\"CARGO_MANIFEST_DIR\") instead of {needle}",
                file.display()
            ));
        }
    }
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}
