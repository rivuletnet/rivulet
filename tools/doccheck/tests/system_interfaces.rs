//! Track known OS-specific calls and the ownership of system network writes.

use regex::{Captures, Regex};
use rivulet_doccheck::{git_files, repo_root};
use std::{collections::BTreeMap, fs, path::Path};

/// A call that is not public API, or a public one relying on undocumented
/// behaviour. Production uses must fall back to the public way without
/// crashing, say so in a `system_problem` or the log, and be switchable at run
/// time; the fallback is tested. Verify each new system version, and review
/// the entry before an App Store submission.
struct Private {
    path: &'static str,
    calls: &'static str,
    /// What happens where the interface is missing or refuses.
    fallback: &'static str,
    /// The run-time switch, or for a test the command running it alone.
    switch: &'static str,
    usage: Usage,
}

const REGISTER: [Private; 6] = [
    Private {
        path: "crates/tun/src/apple_utun.rs",
        calls: "recvmsg_x, sendmsg_x on utun",
        fallback: "one packet per call; system_problem batch_io_disabled, utun_batch_fallbacks",
        switch: "RIVULET_NO_SENDMSG_X",
        usage: Usage::Production,
    },
    Private {
        path: "crates/transport/src/quic/apple.rs",
        calls: "sendmsg_x, recvmsg_x on UDP",
        fallback: "one packet per call; system_problem batch_io_disabled, quic_udp_batch_fallbacks",
        switch: "RIVULET_NO_SENDMSG_X",
        usage: Usage::Production,
    },
    Private {
        path: "apps/ios/Tunnel/UtunDescriptor.swift",
        calls: "getpeername, CTLIOCGINFO to find the extension's utun socket",
        fallback: "NEPacketTunnelFlow; the reason goes to the unified log",
        switch: "forcePacketFlow",
        usage: Usage::Production,
    },
    Private {
        path: "crates/tun/tests/defunct.rs",
        calls: "pid_shutdown_sockets",
        fallback: "the test fails",
        switch: "cargo test -p rivulet-tun --test defunct",
        usage: Usage::Test,
    },
    Private {
        path: "crates/dns/tests/defunct.rs",
        calls: "pid_shutdown_sockets",
        fallback: "the test fails; Linux uses shutdown",
        switch: "cargo test -p rivulet-dns --test defunct",
        usage: Usage::Test,
    },
    Private {
        path: "crates/protocols/tailscale/src/magicsock.rs",
        calls: "pid_shutdown_sockets",
        fallback: "the test fails, in a child process",
        switch: "cargo test -p rivulet-proto-tailscale --lib defunct_udp_recovers_direct_on_loopback",
        usage: Usage::Test,
    },
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Usage {
    Production,
    Test,
}

struct Signatures {
    comments_or_strings: Regex,
    batch: Regex,
    defunct: Regex,
    kvc: Regex,
    peer: Regex,
    utun_ioctl: Regex,
    network_writes: Regex,
}

impl Signatures {
    fn new() -> Self {
        Self {
            // Keep string literals for dynamic lookup and ignore comment-only
            // mentions. Match quoted strings before trying comment delimiters.
            comments_or_strings: Regex::new(r#"(?s)"(?:\\.|[^"\\])*"|//[^\n]*|/\*.*?\*/"#).unwrap(),
            batch: symbol("sendmsg_x|recvmsg_x"),
            defunct: symbol("pid_shutdown_sockets"),
            kvc: Regex::new(r#"value\s*\(\s*forKeyPath\s*:\s*"socket\.fileDescriptor""#).unwrap(),
            peer: Regex::new(r"\bgetpeername\s*\(").unwrap(),
            utun_ioctl: Regex::new(r"\b(?:CTLIOCGINFO|0xc0644e03)\b").unwrap(),
            network_writes: Regex::new(concat!(
                r#"\b(?:SCDynamicStore(?:SetValue|RemoveValue|AddTemporaryValue)|"#,
                r#"SCPreferences(?:CommitChanges|ApplyChanges|PathSetValue|PathRemoveValue))\s*\("#,
                r#"|\bioctl\s*\([^,]+,\s*(?:[\w:]*::)?SIOC(?:SIF\w+|[AD]IFADDR\w*)\b"#,
                r#"|\brequest\s*\(\s*(?:[\w:]*::)?RTM_(?:NEW|DEL)(?:LINK|ADDR|ROUTE|RULE)\b"#,
                r#"|\b(?:message|request)\s*\(\s*(?:[\w:]*::)?RTM_(?:ADD|DELETE)\b"#,
                r#"|\bCommand::new\s*\(\s*"(?:nft|pfctl|networksetup|resolvectl)"\s*\)"#,
            ))
            .unwrap(),
        }
    }

    fn strip_comments<'a>(&self, text: &'a str) -> std::borrow::Cow<'a, str> {
        self.comments_or_strings
            .replace_all(text, |part: &Captures<'_>| {
                if part[0].starts_with('/') {
                    " ".into()
                } else {
                    part[0].to_owned()
                }
            })
    }

    fn private_usage(&self, code: &str) -> Option<Usage> {
        if self.batch.is_match(code)
            || self.kvc.is_match(code)
            || (self.peer.is_match(code)
                && self.utun_ioctl.is_match(code)
                && code.contains("\"com.apple.net.utun_control\""))
        {
            Some(Usage::Production)
        } else if self.defunct.is_match(code) {
            Some(Usage::Test)
        } else {
            None
        }
    }
}

fn symbol(names: &str) -> Regex {
    Regex::new(&format!(
        r#"\b(?:{names})\s*\(|\bdlsym\s*\([^,]+,\s*c?"(?:{names})""#
    ))
    .unwrap()
}

fn registration_errors(found: &BTreeMap<String, Usage>, register: &[Private]) -> Vec<String> {
    let mut errors = Vec::new();
    for (path, usage) in found {
        if !register
            .iter()
            .any(|entry| entry.path == path && entry.usage == *usage)
        {
            errors.push(format!(
                "{path}: add this {usage:?} use of a private interface to REGISTER"
            ));
        }
    }
    for entry in register {
        if !found.contains_key(entry.path) {
            errors.push(format!(
                "REGISTER: {} no longer uses {}",
                entry.path, entry.calls
            ));
        }
        if entry.fallback.is_empty() || entry.switch.is_empty() {
            errors.push(format!(
                "REGISTER: {} needs a fallback and a switch",
                entry.path
            ));
        }
    }
    errors
}

fn outside_tun(path: &Path, code: &str, signatures: &Signatures) -> bool {
    path.starts_with("crates")
        && !path.starts_with("crates/tun")
        && path
            .components()
            .any(|component| component.as_os_str() == "src")
        && signatures.network_writes.is_match(code)
}

#[test]
fn register_private_interfaces_and_keep_system_writes_in_tun() {
    let root = repo_root();
    let signatures = Signatures::new();
    let mut found = BTreeMap::new();
    let mut errors = Vec::new();
    let mut unread: Vec<_> = REGISTER
        .iter()
        .filter(|entry| entry.usage == Usage::Production)
        .map(|entry| entry.switch)
        .collect();
    let paths = git_files(
        &root,
        &[
            "--cached",
            "--others",
            "--exclude-standard",
            "--",
            "crates/*.rs",
            "apps/*.swift",
            "e2e/*.rs",
            "tools/*.rs",
        ],
    );
    for path in paths {
        if !root.join(&path).is_file() || path.starts_with("tools/doccheck") {
            continue;
        }
        let source = fs::read_to_string(root.join(&path)).unwrap();
        let code = signatures.strip_comments(&source);
        unread.retain(|switch| !code.contains(&format!("\"{switch}\"")));
        if let Some(usage) = signatures.private_usage(&code) {
            found.insert(path.to_string_lossy().into_owned(), usage);
        }
        if outside_tun(&path, &code, &signatures) {
            errors.push(format!(
                "{}: use crates/tun for system network writes",
                path.display()
            ));
        }
    }
    errors.extend(registration_errors(&found, &REGISTER));
    errors.extend(
        unread
            .iter()
            .map(|switch| format!("REGISTER: nothing reads the switch {switch}")),
    );
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

#[test]
fn scanner_separates_non_public_calls_from_public_calls_and_comments() {
    let scan = Signatures::new();
    assert_eq!(
        scan.private_usage(
            &scan.strip_comments("// sendmsg_x(fd)\n dlsym(RTLD_NEXT, c\"connect\")")
        ),
        None
    );
    assert_eq!(
        scan.private_usage("libc::dlsym(\nRTLD_DEFAULT, c\"recvmsg_x\".as_ptr())"),
        Some(Usage::Production)
    );
    assert_eq!(
        scan.private_usage("pid_shutdown_sockets(pid, 2)"),
        Some(Usage::Test)
    );
    assert_eq!(
        scan.private_usage(
            "getpeername(fd); ioctl(fd, 0xc0644e03); \"com.apple.net.utun_control\""
        ),
        Some(Usage::Production)
    );
    assert!(!outside_tun(
        Path::new("crates/engine/src/routes.rs"),
        "SCPreferencesPathGetValue(p, k); RTM_GET",
        &scan
    ));
    assert!(outside_tun(
        Path::new("crates/engine/src/routes.rs"),
        "SCPreferencesApplyChanges(p)",
        &scan
    ));
    assert!(!outside_tun(
        Path::new("crates/tun/src/routes.rs"),
        "SCPreferencesApplyChanges(p)",
        &scan
    ));
}

#[test]
fn register_and_code_must_agree() {
    let mut found: BTreeMap<_, _> = REGISTER
        .iter()
        .map(|entry| (entry.path.to_owned(), entry.usage))
        .collect();
    assert!(registration_errors(&found, &REGISTER).is_empty());
    found.insert("new.rs".to_owned(), Usage::Production);
    found.insert(REGISTER[3].path.to_owned(), Usage::Production);
    found.remove(REGISTER[0].path);
    assert_eq!(registration_errors(&found, &REGISTER).len(), 3);
}
