//! Every read-only control method has a command, or a reason here why not.
//!
//! The methods and their levels come from `crates/control/src/methods.rs`,
//! so a new read-only method fails this test until it gets a command or an
//! exemption.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// How the command line covers a read-only method.
enum Entry {
    /// The command that calls the method.
    Command(&'static str),
    /// The command that does the same work in the CLI process itself, so it
    /// works without a running kernel.
    Local(&'static str),
    /// The method's items reach the CLI as part of another method's view,
    /// which has a command.
    Within(&'static str),
    /// No command, and why.
    Exempt(&'static str),
}
use Entry::*;

const ENTRIES: &[(&str, Entry)] = &[
    ("daemon.info", Command("status")),
    ("update.status", Command("update")),
    ("standby.get", Command("standby status")),
    ("config.get", Command("config show")),
    ("config.history", Command("config history")),
    ("config.schema", Local("config schema")),
    ("config.facts", Command("config facts")),
    ("config.plan", Command("config plan")),
    ("managed.status", Command("managed status")),
    ("config.convert", Local("config convert")),
    ("config.import", Local("config import")),
    ("overlay.list", Command("overlays list")),
    ("observations.list", Command("networks clear")),
    ("conclusions.list", Command("status")),
    ("attention.list", Within("conclusions.list")),
    ("agent.changes", Command("changes list")),
    ("state.get", Command("groups list")),
    ("device.get", Command("device show")),
    ("capture.get", Command("capture status")),
    ("flows.list", Command("flows list")),
    ("flows.groups", Command("flows count")),
    ("route.explain", Command("why")),
    ("route.hits", Command("rules list")),
    ("route.preview", Command("rules preview")),
    ("stats.get", Command("insight traffic")),
    ("traffic.history", Command("insight traffic")),
    (
        "traffic.minute",
        Exempt("the apps' drill-down from a chart bar; `insight traffic` covers the hours"),
    ),
    ("insight.services", Command("why")),
    (
        "insight.history",
        Exempt("the apps' older screens; `insight sites` and `insight outbounds` cover any period"),
    ),
    ("insight.export", Command("insight export")),
    ("insight.timeline", Command("insight timeline")),
    ("insight.review", Command("insight review")),
    ("insight.incidents", Command("insight incidents")),
    ("insight.findings", Within("conclusions.list")),
    (
        "insight.outbounds",
        Exempt("the apps' older screens; `insight outbounds` reads `insight.outbound_usage`"),
    ),
    ("insight.nodes", Command("nodes list")),
    ("insight.node", Command("nodes show")),
    ("insight.networks", Command("insight networks")),
    (
        "insight.apps",
        Exempt("`insight origins` lists the apps with the other origins"),
    ),
    ("insight.origins", Command("insight origins")),
    ("insight.targets", Command("insight targets")),
    ("insight.report", Command("insight report")),
    ("insight.overview", Command("insight status")),
    ("insight.problems", Command("insight problems")),
    ("insight.problem", Command("insight problems")),
    ("insight.sites", Command("insight sites")),
    ("insight.site", Command("insight sites")),
    ("insight.outbound_usage", Command("insight outbounds")),
    ("network.list", Command("networks list")),
    ("logs.read", Command("logs")),
    ("events.subscribe", Command("events")),
    ("tailscale.status", Command("tailscale status")),
    ("tailscale.file.list", Command("tailscale file get")),
    ("rule_set.list", Command("rule-sets list")),
    ("rule_set.match", Command("rule-sets match")),
    ("subscription.list", Command("subscriptions list")),
    (
        "subscription.parse",
        Exempt("the apps' import dialog; `config import` reads a subscription"),
    ),
    (
        "subscription.preview",
        Exempt("the apps' import dialog; `config plan` shows what a change does"),
    ),
    ("domain.registrable", Command("why")),
    ("link.status", Command("devices list")),
    (
        "link.query",
        Exempt("what `--device` sends every reading command through"),
    ),
    ("follow.status", Command("follow status")),
];

fn root() -> PathBuf {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").expect("run by cargo");
    Path::new(&manifest).join("../..")
}

/// Each method in the catalogue: its name, its marker type and its level.
fn methods() -> Vec<(String, String, String)> {
    let text = std::fs::read_to_string(root().join("crates/control/src/methods.rs")).unwrap();
    let start = text.find("\nmethods! {").expect("the methods! catalogue");
    let body = &text[start + "\nmethods! {".len()..];
    let body = &body[..body.find("\n}").unwrap()];
    let code: String = body
        .lines()
        .filter(|l| !l.trim_start().starts_with("//") && !l.trim_start().starts_with("#["))
        .collect::<Vec<_>>()
        .join(" ");
    code.split(';')
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .map(|entry| {
            let parts: Vec<&str> = entry.split(',').map(str::trim).collect();
            (
                parts[1].trim_matches('"').to_owned(),
                parts[0].to_owned(),
                parts[parts.len() - 1].to_owned(),
            )
        })
        .collect()
}

/// The CLI's sources, to find which methods it calls.
fn sources() -> String {
    let mut text = String::new();
    let mut dirs = vec![root().join("crates/cli/src")];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
                text.push_str(&std::fs::read_to_string(path).unwrap());
            }
        }
    }
    text
}

fn has_command(path: &str) -> bool {
    let mut command = rivulet_cli::command();
    for name in path.split(' ') {
        match command.find_subcommand(name) {
            Some(sub) => command = sub.clone(),
            None => return false,
        }
    }
    true
}

#[test]
fn every_read_only_method_has_a_command_or_a_reason() {
    let methods = methods();
    assert!(methods.len() > 50, "parsed {} methods", methods.len());
    let read_only: BTreeMap<&str, &str> = methods
        .iter()
        .filter(|(_, _, level)| level == "ReadOnly")
        .map(|(name, marker, _)| (name.as_str(), marker.as_str()))
        .collect();
    let entries: BTreeMap<&str, &Entry> = ENTRIES.iter().map(|(m, e)| (*m, e)).collect();
    assert_eq!(entries.len(), ENTRIES.len(), "a method is listed twice");
    let sources = sources();
    let mut problems = Vec::new();
    for (name, marker) in &read_only {
        let Some(entry) = entries.get(name) else {
            problems.push(format!("{name}: no command and no reason"));
            continue;
        };
        match entry {
            Command(path) => {
                if !has_command(path) {
                    problems.push(format!("{name}: `rivulet {path}` does not exist"));
                }
                // Some are read through a function of `Client`.
                let through = match *name {
                    "events.subscribe" => ".subscribe(",
                    "config.get" => ".config(None)",
                    "config.facts" => ".config_facts(",
                    _ => "\0",
                };
                let called = sources.contains(&format!("{marker}>"))
                    || sources.contains(&format!("{marker}::"))
                    || sources.contains(through);
                if !called {
                    problems.push(format!("{name}: the CLI never calls {marker}"));
                }
            }
            Local(path) => {
                if !has_command(path) {
                    problems.push(format!("{name}: `rivulet {path}` does not exist"));
                }
            }
            Within(view) => {
                if !matches!(entries.get(view), Some(Command(_))) {
                    problems.push(format!("{name}: {view} has no command"));
                }
            }
            Exempt(reason) => assert!(!reason.is_empty()),
        }
    }
    for name in entries.keys() {
        if !read_only.contains_key(name) {
            problems.push(format!("{name}: listed here but not a read-only method"));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}
