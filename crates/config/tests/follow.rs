//! Profiles that follow another device's.
use rivulet_config::{
    Config, FactoryLookup, edit_source,
    follow::{Added, Cause, files, merge, own_ops, with_files},
    parse_config, parse_config_with_device, parse_patch,
};
use rivulet_core::component::*;
use serde_json::{Value, json};
use std::path::PathBuf;

struct Registry;
impl FactoryLookup for Registry {
    fn lookup(&self, kind: ComponentKind, name: &str) -> Option<&dyn SettingsFactory> {
        matches!(
            (kind, name),
            (ComponentKind::Outbound, "naive")
                | (ComponentKind::Inbound, "mixed")
                | (ComponentKind::Endpoint, "tailscale")
        )
        .then_some(self)
    }
}
impl SettingsFactory for Registry {
    fn type_name(&self) -> &'static str {
        "test"
    }
    fn validate(&self, v: &Value) -> Result<ValidatedSettings, Vec<SettingsError>> {
        match v["server_port"].as_u64() {
            Some(port) if port > 65535 => Err(vec![SettingsError {
                path: "/server_port".into(),
                message: "invalid port".into(),
            }]),
            _ => Ok(Box::new(v.clone())),
        }
    }
    fn capabilities(&self, _: &ValidatedSettings) -> Capabilities {
        Capabilities {
            tcp: true,
            udp: UdpSupport::None,
            multiplexed: false,
            requires_privilege: false,
        }
    }
    fn references(&self, _: &ValidatedSettings) -> Vec<ComponentRef> {
        Vec::new()
    }
    fn files(&self, v: &ValidatedSettings) -> Vec<FileRef> {
        v.downcast_ref::<Value>().unwrap()["ca"]
            .as_str()
            .map(|path| FileRef {
                file: PathBuf::from(path),
                path: "/ca".into(),
            })
            .into_iter()
            .collect()
    }
}

fn node(name: &str) -> Value {
    json!({"name": name, "type": "naive", "server": "proxy.example.org:443"})
}

fn base() -> Value {
    json!({
        "nodes": [node("东京"), node("大阪")],
        "groups": [{"name": "代理", "members": ["东京", "大阪"]}],
        "final": "代理"
    })
}

fn local(rest: Value) -> Value {
    let mut local = json!({"follow": {"device": "a", "profile": "日常"}});
    local
        .as_object_mut()
        .unwrap()
        .extend(rest.as_object().unwrap().clone());
    local
}

fn parse(value: &Value) -> Config {
    parse_config(&value.to_string(), &Registry).unwrap()
}

fn joined(base: &Value, local: &Value) -> rivulet_config::follow::Merged {
    let checked = parse(local);
    assert!(checked.awaits_source());
    assert_eq!(checked.follow().unwrap().profile, "日常");
    merge(parse(base), local, &Registry).unwrap()
}

#[test]
fn additions_stay_whatever_the_other_device_changes() {
    let own = local(json!({
        "nodes": [node("便携")],
        "groups": [{"name": "代理", "members": ["便携"]}]
    }));
    let merged = joined(&base(), &own);
    assert!(merged.left_out.is_empty());
    assert_eq!(
        merged.config.value()["groups"][0]["members"],
        json!(["东京", "大阪", "便携"])
    );

    // The group is gone: the node works all the same.
    let mut changed = base();
    changed["groups"][0]["name"] = json!("线路");
    changed["final"] = json!("线路");
    let merged = joined(&changed, &own);
    assert_eq!(merged.config.value()["nodes"][2]["name"], "便携");
    let [left] = merged.left_out.as_slice() else {
        panic!("{:?}", merged.left_out)
    };
    assert_eq!(
        (left.kind, left.group.as_deref(), left.cause),
        (Added::Node, Some("代理"), Cause::GroupGone)
    );

    // The name is taken, by a group even: theirs is used.
    let mut changed = base();
    changed["groups"][0]["name"] = json!("便携");
    changed["final"] = json!("便携");
    let merged = joined(&changed, &own);
    assert_eq!(*merged.config.value(), changed);
    assert_eq!(merged.left_out[0].cause, Cause::NameTaken);
}

#[test]
fn endpoints_are_added_like_nodes() {
    let endpoint = |name: &str| json!({"name": name, "type": "tailscale"});
    let mut theirs = base();
    theirs["endpoints"] = json!([endpoint("ts")]);
    let edit = |text: &str, patch: Value| {
        let value = parse_config(text, &Registry).unwrap();
        let ops = parse_patch(&patch.to_string()).unwrap();
        let ops = own_ops(&theirs, value.value(), &ops).map_err(|e| e[0].message.clone())?;
        Ok::<_, String>(edit_source(text, &ops, &Registry).unwrap())
    };
    let text = edit(
        &local(json!({})).to_string(),
        json!([
            {"op": "upsert", "section": "endpoints", "name": "公司", "value": endpoint("公司")},
            {"op": "upsert", "section": "groups", "name": "代理",
             "value": {"name": "代理", "members": ["东京", "大阪", "公司"]}},
        ]),
    )
    .unwrap();
    let own: Value = parse_config(&text, &Registry).unwrap().value().clone();
    assert_eq!(own["endpoints"], json!([endpoint("公司")]));
    assert_eq!(
        own["groups"],
        json!([{"name": "代理", "members": ["公司"]}])
    );

    let merged = joined(&theirs, &own);
    assert!(merged.left_out.is_empty(), "{:?}", merged.left_out);
    // Theirs come first, so they win where the two overlap.
    assert_eq!(
        merged.config.value()["endpoints"],
        json!([endpoint("ts"), endpoint("公司")])
    );
    assert_eq!(
        merged.config.value()["groups"][0]["members"],
        json!(["东京", "大阪", "公司"])
    );

    // The other device takes the name, and gives it back.
    let mut taken = theirs.clone();
    taken["endpoints"][0]["name"] = json!("公司");
    let left = joined(&taken, &own).left_out;
    assert_eq!(
        (left[0].kind, left[0].cause),
        (Added::Endpoint, Cause::NameTaken)
    );
    assert!(joined(&theirs, &own).left_out.is_empty());

    let renamed = edit(
        &text,
        json!([{"op": "rename", "section": "endpoints", "name": "公司", "to": "办公室"}]),
    )
    .unwrap();
    let renamed = parse_config(&renamed, &Registry).unwrap().value().clone();
    assert_eq!(renamed["groups"][0]["members"], json!(["办公室"]));
    let removed = edit(
        &text,
        json!([{"op": "remove", "section": "endpoints", "name": "公司"}]),
    )
    .unwrap();
    let removed = parse_config(&removed, &Registry).unwrap().value().clone();
    assert_eq!(
        (&removed["endpoints"], &removed["groups"]),
        (&json!([]), &json!([]))
    );
    let theirs = json!([{"op": "remove", "section": "endpoints", "name": "ts"}]);
    assert!(edit(&text, theirs).unwrap_err().contains("follow"));
}

#[test]
fn only_what_does_not_fit_is_left_out() {
    let mut through = node("经东京");
    through["detour"] = json!("东京");
    let mut twice = node("再经");
    twice["detour"] = json!("经东京");
    let own = local(json!({
        // In the wrong order on purpose.
        "nodes": [twice, through, node("便携")],
        "groups": [{"name": "代理", "members": ["便携", "再经"]}]
    }));
    assert!(joined(&base(), &own).left_out.is_empty());

    let mut changed = base();
    changed["nodes"].as_array_mut().unwrap().remove(0);
    changed["groups"][0]["members"] = json!(["大阪"]);
    let merged = joined(&changed, &own);
    let left: Vec<_> = merged
        .left_out
        .iter()
        .map(|left| (left.name.as_str(), left.cause))
        .collect();
    assert_eq!(left, [("再经", Cause::Invalid), ("经东京", Cause::Invalid)]);
    assert!(
        merged.left_out[1]
            .error
            .as_deref()
            .unwrap()
            .contains("东京")
    );
    assert_eq!(
        merged.config.value()["groups"][0]["members"],
        json!(["大阪", "便携"])
    );
}

#[test]
fn the_file_holds_only_what_is_added_here() {
    for (rest, at) in [
        (json!({"rules": []}), "/rules"),
        (json!({"final": "direct"}), "/final"),
        (
            json!({"groups": [{"name": "代理", "type": "urltest"}]}),
            "/groups/0/type",
        ),
        (
            json!({"groups": [{"name": "代理", "members": ["东京"]}]}),
            "/groups/0/members/0",
        ),
        (json!({"follow": {"device": "a"}}), "/follow/profile"),
        (
            json!({"follow": {"device": "a", "profile": "../x"}}),
            "/follow/profile",
        ),
    ] {
        let errors = parse_config(&local(rest).to_string(), &Registry).unwrap_err();
        assert_eq!(errors[0].path, at, "{errors:?}");
    }
}

#[test]
fn changes_to_what_is_seen_become_changes_to_the_file() {
    let base = base();
    let text = "{\n  // 书房\n  \"follow\": {\"device\": \"a\", \"profile\": \"日常\"}\n}";
    let edit = |text: &str, patch: Value| {
        let value = rivulet_config::parse_config(text, &Registry).unwrap();
        let ops = parse_patch(&patch.to_string()).unwrap();
        let ops = own_ops(&base, value.value(), &ops).map_err(|e| e[0].message.clone())?;
        let text = edit_source(text, &ops, &Registry).unwrap();
        parse_config(&text, &Registry).unwrap();
        Ok::<_, String>(text)
    };
    // A client sends the group as it shows it.
    let text = edit(
        text,
        json!([
            {"op": "upsert", "section": "nodes", "name": "便携", "value": node("便携")},
            {"op": "upsert", "section": "groups", "name": "代理",
             "value": {"name": "代理", "members": ["东京", "大阪", "便携"]}},
        ]),
    )
    .unwrap();
    let value = |text: &str| parse_config(text, &Registry).unwrap().value().clone();
    assert!(text.contains("// 书房"));
    assert_eq!(
        value(&text)["groups"],
        json!([{"name": "代理", "members": ["便携"]}])
    );
    let renamed = edit(
        &text,
        json!([{"op": "rename", "section": "nodes", "name": "便携", "to": "随身"}]),
    )
    .unwrap();
    assert_eq!(
        value(&renamed)["groups"],
        json!([{"name": "代理", "members": ["随身"]}])
    );
    let removed = edit(
        &text,
        json!([{"op": "remove", "section": "nodes", "name": "便携"}]),
    )
    .unwrap();
    assert_eq!(value(&removed)["groups"], json!([]));

    for patch in [
        json!({"op": "remove", "section": "nodes", "name": "东京"}),
        json!({"op": "remove", "section": "groups", "name": "代理"}),
        json!({"op": "upsert", "section": "groups", "name": "代理",
               "value": {"name": "代理", "members": ["东京"]}}),
        json!({"op": "upsert", "section": "groups", "name": "代理",
               "value": {"name": "代理", "type": "urltest", "members": ["东京", "大阪"]}}),
        json!({"op": "upsert", "section": "groups", "name": "新组",
               "value": {"name": "新组", "members": ["便携"]}}),
        json!({"op": "insert_rule", "section": "rules", "value": {}}),
        json!({"op": "set", "section": "final", "value": "direct"}),
    ] {
        let error = edit(&text, json!([patch])).unwrap_err();
        assert!(error.contains("follow"), "{patch}: {error}");
    }
}

/// The other device removed the group: what was added to it here can be
/// taken back, but nothing added.
#[test]
fn what_was_added_to_a_group_that_is_gone_can_be_taken_back() {
    let text = local(json!({
        "nodes": [node("便携"), node("随身")],
        "groups": [{"name": "没了", "members": ["便携", "随身"]}],
    }))
    .to_string();
    let edit = |op: Value| {
        let value = parse_config(&text, &Registry).unwrap();
        let ops = parse_patch(&json!([op]).to_string()).unwrap();
        let ops = own_ops(&base(), value.value(), &ops).map_err(|e| e[0].message.clone())?;
        let text = edit_source(&text, &ops, &Registry).unwrap();
        let value = parse_config(&text, &Registry).unwrap();
        Ok::<_, String>(value.value()["groups"].clone())
    };
    let group = |name: &str, value: Value| {
        edit(json!({"op": "upsert", "section": "groups", "name": name, "value": value}))
    };
    let kept = json!([{"name": "没了", "members": ["便携", "随身"]}]);
    assert_eq!(group("没了", json!({"name": "没了"})), Ok(json!([])));
    assert_eq!(
        group("没了", json!({"name": "没了", "members": ["随身"]})),
        Ok(json!([{"name": "没了", "members": ["随身"]}]))
    );
    let remove = json!({"op": "remove", "section": "groups", "name": "没了"});
    assert_eq!(edit(remove), Ok(json!([])));
    // Taken back already.
    assert_eq!(group("从来没有", json!({"name": "从来没有"})), Ok(kept));
    for value in [
        json!({"name": "没了", "members": ["便携", "随身", "东京"]}),
        json!({"name": "没了", "type": "urltest"}),
    ] {
        assert!(group("没了", value).unwrap_err().contains("follow"));
    }
}

#[test]
fn every_local_file_the_shared_part_names_is_found_and_can_be_moved() {
    let mut config = base();
    config["nodes"][1]["ca"] = json!("ca.pem");
    config["subscriptions"] = json!([{"name": "机场", "type": "local", "path": "nodes.txt"}]);
    config["rule_sets"] = json!([
        {"name": "公司", "type": "local", "format": "source", "path": "rules/work.json"},
        {"name": "远程", "type": "remote", "format": "binary", "url": "https://example.test/x.srs"},
    ]);
    let device = json!({"inbounds": [
        {"type": "mixed", "name": "in", "listen": "127.0.0.1", "listen_port": 1, "ca": "own.pem"}
    ]});
    let text = config.to_string();
    let parsed = parse_config_with_device(&text, &device.to_string(), &Registry).unwrap();
    let mut found = files(&parsed);
    assert_eq!(
        found
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect::<Vec<_>>(),
        [
            ("/nodes/1/ca", "ca.pem"),
            ("/rule_sets/0/path", "rules/work.json"),
            ("/subscriptions/0/path", "nodes.txt"),
        ]
    );
    for path in found.values_mut() {
        *path = format!("/state/{path}");
    }
    let moved: Value = serde_json::from_str(&with_files(&text, &found).unwrap()).unwrap();
    assert_eq!(moved["rule_sets"][0]["path"], "/state/rules/work.json");
    assert_eq!(moved["nodes"][1]["ca"], "/state/ca.pem");
}

#[test]
fn followed_nodes_cannot_override_or_silently_bypass_a_hop() {
    let text = json!({
        "nodes":[{"name":"block","type":"naive"},{"name":"direct","type":"direct","detour":"block"},
                 {"name":"chain","type":"naive","detour":"direct","ca":"unused.pem"},
                 {"name":"valid","type":"naive","ca":"kept.pem"}],
        "groups":[{"name":"pick","members":["direct","block"]}],
        "final":"chain"
    })
    .to_string();
    let mut paths = std::collections::BTreeMap::from([
        ("/nodes/2/ca".to_owned(), "unused.pem".to_owned()),
        ("/nodes/3/ca".to_owned(), "kept.pem".to_owned()),
    ]);
    let (text, skipped) =
        rivulet_config::follow::provider_nodes(&text, &json!({}), &Registry, &mut paths).unwrap();
    let cfg = parse_config(&text, &Registry).unwrap();
    assert_eq!(files(&cfg), paths);
    assert_eq!(paths["/nodes/1/ca"], "kept.pem");
    assert_eq!(skipped.len(), 2);
    assert_eq!(skipped[1].name, "chain");
    assert_eq!(skipped[0].name, "direct");
    assert_eq!(skipped[0].cause, Cause::Invalid);
    assert_eq!(
        cfg.value()["groups"][0]["members"],
        json!(["block", "block (2)"])
    );
    assert_eq!(cfg.value()["final"], "block");
}
