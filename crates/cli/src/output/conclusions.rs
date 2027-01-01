//! The kernel's conclusions as `rivulet status`, `rivulet why`,
//! `rivulet networks conclusions` and `rivulet events` show them. Every word for
//! a concept comes from the text table (`apps/text.toml`); only the layout
//! is written here.
use super::{Names, age, cut, fitted, local, plan_bytes, remaining, width, wire_name};
use crate::text;
use rivulet_control::types::{
    AttentionKind, Conclusion, ConclusionButton, ConclusionKind, ConclusionLevel, ConclusionObject,
    ConclusionObjectKind, PathFact, PathObservation,
};
use serde_json::Value;
use std::{collections::BTreeMap, fmt::Write as _};

/// The kinds a path observation makes: the ones `rivulet networks clear` forgets.
pub(crate) const PATH_KINDS: [ConclusionKind; 5] = [
    ConclusionKind::Ipv6Unreachable,
    ConclusionKind::QuicUnreachable,
    ConclusionKind::MtuBlackhole,
    ConclusionKind::CaptivePortal,
    ConclusionKind::SuspectDns,
];

/// The conclusion kind a path observation makes.
pub(crate) fn fact_kind(fact: &PathFact) -> ConclusionKind {
    match fact {
        PathFact::Ipv6Unreachable => ConclusionKind::Ipv6Unreachable,
        PathFact::QuicUnreachable => ConclusionKind::QuicUnreachable,
        PathFact::MtuBlackhole => ConclusionKind::MtuBlackhole,
        PathFact::CaptivePortal { .. } => ConclusionKind::CaptivePortal,
        PathFact::SuspectDns { .. } => ConclusionKind::SuspectDns,
    }
}

/// The placeholder a headline names its object by, by the object's kind.
fn object_arg(kind: ConclusionObjectKind) -> Option<&'static str> {
    Some(match kind {
        ConclusionObjectKind::Network => "network",
        ConclusionObjectKind::Node => "outbound",
        ConclusionObjectKind::Group => "group",
        ConclusionObjectKind::Site => "service",
        ConclusionObjectKind::Subscription => "subscription",
        ConclusionObjectKind::RuleSet => "rule_set",
        ConclusionObjectKind::Endpoint => "endpoint",
        ConclusionObjectKind::App | ConclusionObjectKind::Device => return None,
    })
}

/// The words of a list arg (`a, b`), each looked up as `prefix` + item.
fn words(list: &str, family: &[(&str, &'static str)], prefix: &str) -> String {
    list.split(", ")
        .filter(|item| !item.is_empty())
        .map(|item| {
            text::get(family, &format!("{prefix}{item}"))
                .map_or_else(|| item.replace('_', " "), str::to_owned)
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The values that fill a conclusion's phrases: its args as the kernel
/// gives them, with the ones the client works out (text.toml's header).
fn fill_args(
    given: &BTreeMap<String, String>,
    object: Option<&ConclusionObject>,
    names: &Names,
) -> Vec<(String, String)> {
    let mut args = given.clone();
    if let Some(object) = object
        && let Some(name) = object_arg(object.kind)
        && !object.name.is_empty()
    {
        args.entry(name.to_owned())
            .or_insert_with(|| object.name.clone());
    }
    let number = |name: &str| args.get(name).and_then(|v| v.parse::<f64>().ok());
    let mut out: Vec<(String, String)> = Vec::new();
    if let Some(ms) = number("window_ms") {
        out.push(("window".into(), remaining(ms as u64)));
    }
    for (rate, percent) in [
        ("failure_rate", "failure_percent"),
        ("loss_rate", "loss_percent"),
    ] {
        if let Some(rate) = number(rate) {
            out.push((percent.into(), format!("{:.0}", rate * 100.0)));
        }
    }
    if let Some(list) = args.get("outbounds") {
        let n = list.split(", ").filter(|o| !o.is_empty()).count();
        out.push(("outbound_count".into(), n.to_string()));
    }
    if let Some(ms) = number("expire_ms") {
        let day = local(ms as u64);
        out.push(("expire_day".into(), day[..10.min(day.len())].to_owned()));
    }
    if let (Some(used), Some(total)) = (number("used_bytes"), number("total_bytes")) {
        out.push(("used".into(), plan_bytes(used as u64)));
        out.push(("left".into(), plan_bytes((total - used).max(0.0) as u64)));
    }
    let site = args.get("site_name").cloned();
    for (name, value) in args {
        let value = match name.as_str() {
            "service" => site.clone().unwrap_or(value),
            "network" => names.network(&value),
            "which" => words(&value, text::WORD, "capture_way."),
            "stage" => words(&value, text::STAGE, ""),
            "stores" => words(&value, text::WORD, "state_store."),
            "states" => words(&value, text::WORD, "insight_state."),
            _ => value,
        };
        out.push((name, value));
    }
    out
}

/// `phrase` filled from `args`.
fn filled(phrase: &str, args: &[(String, String)]) -> String {
    let args: Vec<(&str, &str)> = args.iter().map(|(n, v)| (n.as_str(), v.as_str())).collect();
    text::fill(phrase, &args)
}

/// The headline of a conclusion of `kind` (its text key without the
/// family), such as `IPv6 unreachable on network Home`: the object is named
/// after it when the phrase does not name it.
fn headline_of(
    kind: &str,
    given: &BTreeMap<String, String>,
    object: Option<&ConclusionObject>,
    names: &Names,
) -> String {
    let args = fill_args(given, object, names);
    let phrase = text::get(text::CONCLUSION, kind);
    let mut line = phrase
        .map(|p| filled(p, &args))
        .filter(|l| !l.is_empty())
        .unwrap_or_else(|| kind.replace('_', " "));
    let named = object
        .and_then(|o| object_arg(o.kind))
        .is_some_and(|arg| phrase.is_some_and(|p| p.contains(&format!("{{{arg}}}"))));
    if let Some(object) = object
        && !named
        && let Some(on) = object_name(object, names)
    {
        let _ = write!(line, " on {on}");
    }
    line
}

/// An object as `network Home` or `node tokyo`; none for the device.
pub(crate) fn object_name(object: &ConclusionObject, names: &Names) -> Option<String> {
    if object.name.is_empty() || object_arg(object.kind).is_none() {
        return None;
    }
    let name = match object.kind {
        ConclusionObjectKind::Network => names.network(&object.name),
        _ => object.name.clone(),
    };
    let kind = text::get(text::OBJECT_KIND, object.kind.name()).unwrap_or(object.kind.name());
    // The shared labels can be capitalized for the UI. Here they follow "on".
    Some(format!("{} {name}", kind.to_ascii_lowercase()))
}

/// The phrase of `family` a `text` of the kernel names
/// (`conclusion.node_slow/lossy`), or that of its `kind` when the family
/// has none.
fn key<'a>(text: &'a str, kind: &'a str, family: &'static [(&str, &str)]) -> &'a str {
    text.strip_prefix("conclusion.")
        .filter(|key| text::get(family, key).is_some())
        .unwrap_or(kind)
}

/// A conclusion's headline.
pub(crate) fn headline(c: &Conclusion, names: &Names) -> String {
    let key = key(&c.text, c.kind.name(), text::CONCLUSION);
    headline_of(key, &c.args, Some(&c.object), names)
}

/// The numbers under a conclusion's headline, when its kind has them.
pub(crate) fn detail(c: &Conclusion, names: &Names) -> Option<String> {
    let key = key(&c.text, c.kind.name(), text::ATTENTION);
    detail_of(key, &c.args, Some(&c.object), names)
}

fn detail_of(
    key: &str,
    given: &BTreeMap<String, String>,
    object: Option<&ConclusionObject>,
    names: &Names,
) -> Option<String> {
    let phrase = text::get(text::ATTENTION, key)?;
    let line = filled(phrase, &fill_args(given, object, names));
    (!line.is_empty()).then_some(line)
}

/// The scalar fields of an attention item's data, as the kernel turns them
/// into a conclusion's args.
fn attention_args(kind: &AttentionKind) -> BTreeMap<String, String> {
    let mut args = BTreeMap::new();
    let Ok(Value::Object(mut value)) = serde_json::to_value(kind) else {
        return args;
    };
    let Some(Value::Object(data)) = value.remove("data") else {
        return args;
    };
    for (name, value) in data {
        let text = match value {
            Value::String(s) => s,
            Value::Number(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
            Value::Array(items) => items
                .iter()
                .filter_map(|i| match i {
                    Value::String(s) => Some(s.clone()),
                    Value::Number(n) => Some(n.to_string()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join(", "),
            _ => continue,
        };
        args.insert(name, text);
    }
    args
}

/// An attention item as an event line shows it: the headline its `text`
/// names, and its numbers.
pub(crate) fn attention(text: &str, kind: &AttentionKind, names: &Names) -> String {
    let args = attention_args(kind);
    let of = |family| key(text, kind.name(), family);
    let mut line = headline_of(of(text::CONCLUSION), &args, None, names);
    if let Some(detail) = detail_of(of(text::ATTENTION), &args, None, names) {
        let _ = write!(line, " · {detail}");
    }
    line
}

/// A path observation as an event line shows it.
pub(crate) fn observation(o: &PathObservation, names: &Names) -> String {
    let mut args = BTreeMap::new();
    if let PathFact::CaptivePortal { portal: Some(p) } = &o.fact {
        args.insert("portal".to_owned(), p.clone());
    }
    let object = match &o.path {
        rivulet_control::types::ObservationPath::Node { tag, .. } => ConclusionObject {
            kind: ConclusionObjectKind::Node,
            name: tag.clone(),
        },
        rivulet_control::types::ObservationPath::Direct { .. } => ConclusionObject {
            kind: ConclusionObjectKind::Network,
            name: o.network_id.clone().unwrap_or_default(),
        },
    };
    let mut line = headline_of(fact_kind(&o.fact).name(), &args, Some(&object), names);
    if let PathFact::SuspectDns { name } = &o.fact {
        let _ = write!(line, " ({name})");
    }
    format!("#{} {line}", o.id)
}

/// A level's words.
pub(crate) fn level(l: ConclusionLevel) -> String {
    let name = wire_name(l);
    text::get(text::LEVEL, &name).map_or(name, str::to_owned)
}

/// What the kernel does about a conclusion, or `-`.
fn action(c: &Conclusion) -> String {
    c.action.map_or_else(
        || "-".into(),
        |a| text::get(text::ACTION, a.name()).map_or_else(|| a.name().to_owned(), str::to_owned),
    )
}

/// What a conclusion depends on.
fn scope(c: &Conclusion) -> String {
    let name = wire_name(c.scope);
    text::get(text::WORD, &format!("scope.{name}")).map_or(name, str::to_owned)
}

/// Why a conclusion ended.
pub(crate) fn end(e: &rivulet_control::types::ConclusionEnd) -> String {
    let name = wire_name(e);
    text::get(text::CONCLUSION_END, &name).map_or(name, str::to_owned)
}

/// The command or page that does what a conclusion's button does.
pub(crate) fn next_step(c: &Conclusion) -> Option<String> {
    let cmd = super::program();
    let arg = |name: &str| c.args.get(name).filter(|v| !v.is_empty());
    c.buttons.iter().find_map(|button| match button {
        ConclusionButton::OpenGroup => {
            let group = arg("group").or_else(|| {
                (c.object.kind == ConclusionObjectKind::Group).then_some(&c.object.name)
            })?;
            Some(format!(
                "run `{cmd} groups select {} <node>`",
                super::shell_word(group)
            ))
        }
        ConclusionButton::Login => match arg("portal").or_else(|| arg("login_url")) {
            Some(url) => Some(format!("open {url}")),
            None if c.object.kind == ConclusionObjectKind::Endpoint => Some(format!(
                "run `{cmd} tailscale login {}`",
                super::shell_word(&c.object.name)
            )),
            None => None,
        },
        ConclusionButton::TemporaryDirect => Some(format!("run `{cmd} networks bypass-portal`")),
        ConclusionButton::RestoreCapture => Some(format!(
            "run `{cmd} capture set {} on`",
            c.object.name.replace('_', "-")
        )),
        ConclusionButton::OpenRuleSet => Some(match arg("rule_set") {
            Some(name) => format!("run `{cmd} rule-sets update {}`", super::shell_word(name)),
            None => format!("run `{cmd} rule-sets list`"),
        }),
        ConclusionButton::OpenDevice => Some(format!("run `{cmd} devices list`")),
        ConclusionButton::OpenChange => Some(format!("run `{cmd} changes list`")),
        ConclusionButton::RetryManaged => Some(format!("run `{cmd} managed update`")),
        ConclusionButton::OpenSubscription if arg("managed").is_some() => {
            Some(format!("run `{cmd} managed update`"))
        }
        ConclusionButton::OpenSubscription => Some(match arg("subscription") {
            Some(name) => format!(
                "run `{cmd} subscriptions update {}`",
                super::shell_word(name)
            ),
            None => format!("run `{cmd} subscriptions list`"),
        }),
    })
}

/// The numbers under a conclusion's headline, or what the kernel does
/// about it.
fn detail_or_action(c: &Conclusion, names: &Names) -> String {
    detail(c, names).unwrap_or_else(|| action(c))
}

/// The conclusions `rivulet status` and `rivulet why` list: level,
/// headline, numbers or what the kernel does, and age; then what to do
/// about the ones with a button.
pub(crate) fn brief(list: &[&Conclusion], names: &Names, now: u64) -> String {
    let mut out = table(list, names, false, now);
    for c in list {
        if let Some(step) = next_step(c) {
            let _ = writeln!(
                out,
                "{}",
                cut(&format!("{}: {step}", headline(c, names)), width())
            );
        }
    }
    out
}

/// The conclusions as a table; `wide` adds what each depends on and how
/// much evidence it rests on.
fn table(list: &[&Conclusion], names: &Names, wide: bool, now: u64) -> String {
    let rows: Vec<Vec<String>> = list
        .iter()
        .map(|c| {
            let mut row = vec![
                level(c.level),
                headline(c, names),
                detail_or_action(c, names),
                format!("{} ago", age(c.since_ms, now)),
            ];
            if wide {
                let mut evidence = c.evidence.count.to_string();
                if c.remembered {
                    evidence.push_str(", remembered");
                }
                row.extend([scope(c), evidence]);
            }
            row
        })
        .collect();
    if wide {
        super::table(
            &[
                "LEVEL",
                "CONCLUSION",
                "DETAIL",
                "SINCE",
                "SCOPE",
                "EVIDENCE",
            ],
            &rows,
        )
    } else {
        fitted(&["LEVEL", "CONCLUSION", "DETAIL", "SINCE"], &rows, &[1, 2])
    }
}

/// `rivulet networks conclusions`: the conclusions on networks and paths.
pub(crate) fn listing(list: &[Conclusion], names: &Names, wide: bool, now: u64) -> String {
    let shown: Vec<&Conclusion> = list.iter().filter(|c| on_the_network(c)).collect();
    if shown.is_empty() {
        return "no conclusions\n".into();
    }
    table(&shown, names, wide, now)
}

/// `rivulet networks clear`: what was forgotten on `on`.
pub(crate) fn cleared(kinds: &[ConclusionKind], on: &str) -> String {
    let mut out = String::new();
    for kind in kinds {
        let what = text::get(text::CONCLUSION, kind.name())
            .map(|p| text::fill(p, &[]))
            .filter(|w| !w.is_empty())
            .unwrap_or_else(|| kind.name().replace('_', " "));
        let _ = writeln!(out, "cleared {what} on {on}");
    }
    out
}

/// Whether `rivulet networks conclusions` lists a conclusion: one about a
/// network, or one a path observation makes.
pub(crate) fn on_the_network(c: &Conclusion) -> bool {
    c.object.kind == ConclusionObjectKind::Network || PATH_KINDS.contains(&c.kind)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_control::types::NetworkIdentity;

    fn names() -> Names {
        let list: Vec<NetworkIdentity> = serde_json::from_value(serde_json::json!([
            {"id": "n1", "kind": "wifi", "name": "Home"}
        ]))
        .unwrap();
        Names::new(&list)
    }

    fn conclusion(value: Value) -> Conclusion {
        let mut base = serde_json::json!({
            "key": "k", "kind": "ipv6_unreachable",
            "object": {"kind": "network", "name": "n1"},
            "level": "handled", "scope": "local_network",
            "evidence": {"count": 2, "first_ms": 0, "last_ms": 0},
            "action": "dial_ipv4", "buttons": [], "text": "conclusion.ipv6_unreachable",
            "args": {}, "since_ms": 0, "remembered": false, "recheck": false, "quiet": false
        });
        for (k, v) in value.as_object().unwrap() {
            base[k] = v.clone();
        }
        serde_json::from_value(base).unwrap()
    }

    #[test]
    fn headlines_name_the_object_once_by_its_name() {
        let names = names();
        assert_eq!(
            headline(&conclusion(serde_json::json!({})), &names),
            "IPv6 unreachable on network Home"
        );
        for kind in ["node", "group"] {
            let item = conclusion(serde_json::json!({"object": {"kind": kind, "name": "Tokyo"}}));
            assert_eq!(
                headline(&item, &names),
                format!("IPv6 unreachable on {kind} Tokyo")
            );
        }
        let slow = conclusion(serde_json::json!({
            "kind": "local_network_slow", "text": "conclusion.local_network_slow",
            "level": "tells_why",
            "args": {"network": "n1", "stage": "tls", "median_ms": "300",
                     "reference_median_ms": "80"}
        }));
        assert_eq!(headline(&slow, &names), "Home slower");
        assert_eq!(
            detail(&slow, &names).as_deref(),
            Some("handshake 300 ms, usually 80 ms")
        );
    }

    #[test]
    fn a_node_failing_more_takes_the_variant_the_kernel_names() {
        let failing = conclusion(serde_json::json!({
            "kind": "node_slow", "text": "conclusion.node_slow/failing_more",
            "level": "tells_why", "object": {"kind": "node", "name": "hk"},
            "args": {"outbound": "hk", "states": "failing_more", "failure_rate": "0.4"}
        }));
        assert_eq!(headline(&failing, &names()), "hk failing more");
        assert_eq!(detail(&failing, &names()).as_deref(), Some("40% failed"));
    }

    /// Events and problems of the sample the clients share say what the
    /// kernel names: packets lost, more failures, maybe the local network.
    #[test]
    fn the_shared_sentences_are_said() {
        let root = std::env::var_os("CARGO_MANIFEST_DIR").expect("run by cargo");
        let sample =
            std::path::Path::new(&root).join("../../apps/fixtures/sentences/sentences.json");
        let sample: Value = serde_json::from_slice(&std::fs::read(sample).unwrap()).unwrap();
        let rows = |of: &str| sample[of].as_array().unwrap().clone();
        for row in rows("events") {
            let event = serde_json::from_value(row["event"].clone()).unwrap();
            let line = super::super::event_named(&event, &Names::default());
            assert!(line.contains(row["en"].as_str().unwrap()), "{line}: {row}");
        }
        let problems: Vec<Value> = rows("problems")
            .iter()
            .map(|r| r["problem"].clone())
            .collect();
        let listed = serde_json::json!({ "at_ms": 0, "problems": problems });
        let listed = serde_json::from_value(listed).unwrap();
        let table = super::super::insight::problems(&listed, &Names::default());
        for row in rows("problems") {
            assert!(
                table.contains(row["en"].as_str().unwrap()),
                "{table}: {row}"
            );
        }
    }

    #[test]
    fn buttons_become_commands() {
        let down = conclusion(serde_json::json!({
            "kind": "group_down", "text": "conclusion.group_down", "level": "needs_you",
            "object": {"kind": "group", "name": "proxy"}, "buttons": ["open_group"],
            "args": {"group": "proxy", "members": "3", "failed_members": "3"}
        }));
        assert_eq!(
            next_step(&down).as_deref(),
            Some("run `rivulet groups select proxy <node>`")
        );
        assert_eq!(headline(&down, &names()), "every node of proxy unreachable");
        assert_eq!(
            detail(&down, &names()).as_deref(),
            Some("3 of 3 members failed probes")
        );
    }

    /// A provider the configuration follows is no subscription to update.
    #[test]
    fn an_expired_provider_is_asked_again_by_its_command() {
        let expired = |managed: &str| {
            conclusion(serde_json::json!({
                "kind": "subscription_expired", "text": "conclusion.subscription_expired",
                "level": "needs_you", "object": {"kind": "subscription", "name": "air"},
                "buttons": ["open_subscription"],
                "args": {"subscription": "air", "expire_ms": "1", "managed": managed}
            }))
        };
        let step = |managed| next_step(&expired(managed)).unwrap();
        assert_eq!(step("true"), "run `rivulet managed update`");
        assert_eq!(step(""), "run `rivulet subscriptions update air`");
    }

    #[test]
    fn the_client_works_out_percentages_counts_and_words() {
        let service = conclusion(serde_json::json!({
            "kind": "service_down", "text": "conclusion.service_down", "level": "tells_why",
            "object": {"kind": "site", "name": "apple.com"},
            "args": {"service": "apple.com", "outbounds": "a, b", "failure_rate": "0.42"}
        }));
        assert_eq!(
            detail(&service, &names()).as_deref(),
            Some("42% failed through 2 outbounds")
        );
        let capture = conclusion(serde_json::json!({
            "kind": "capture_external", "text": "conclusion.capture_external",
            "level": "needs_you", "object": {"kind": "device", "name": "system_proxy"},
            "buttons": ["restore_capture"], "args": {"which": "system_proxy"}
        }));
        assert_eq!(
            headline(&capture, &names()),
            "system proxy changed by another program"
        );
        assert_eq!(
            next_step(&capture).as_deref(),
            Some("run `rivulet capture set system-proxy on`")
        );
    }
}
