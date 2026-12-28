//! What a paired device that may manage this one can do here: choose a node,
//! change the route rules, switch between the configurations there are.
//!
//! This is the only list of it. What it does not name is refused, so a new
//! method or patch operation is until somebody adds it here.
use crate::{
    ErrorCode, Handler, Origin, Requester, RpcError,
    access::{actor_slot, shown},
    methods::{OperationLevel, Request},
};
use rivulet_config::{PatchOp, RuleSection, control::REDACTED};
use rivulet_core::reason::Reason;
use serde_json::Value;

/// A change a paired device makes, and what it is based on. The engine checks
/// it again where the change is made, with nobody else changing anything.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FromDevice {
    /// The device's `id`.
    pub id: String,
    /// Who asked on that device, as the client there named itself.
    pub viewer: Option<String>,
    /// The generation it saw.
    pub base_generation: u64,
    /// The member it saw in use, of a group it chooses another of.
    pub base_member: Option<String>,
    /// What the device calls this change, to confirm it.
    pub change: String,
    /// The kernel takes the change back, rather than the device making it.
    pub taken_back: bool,
}

/// What a request the list names does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Manageable {
    /// It reads what there is to choose from.
    Reads,
    /// It changes something.
    Changes,
}

/// Whether a device that may manage this one can ask this of `method`.
pub fn manageable(method: &str, request: &Request) -> Result<Manageable, RpcError> {
    match request {
        Request::ProfileList(_) => Ok(Manageable::Reads),
        Request::SelectorSelect(_)
        | Request::ProfileSwitch(_)
        // Only one all of whose operations are of rules, and only what the
        // device itself did last: the engine sees to both.
        | Request::OverlayRemove(_)
        | Request::AgentUndo(_) => Ok(Manageable::Changes),
        Request::OverlayAdd(add) => {
            if !add.replaces_overlays.is_empty() {
                return Err(beyond_rules());
            }
            if add.note.as_deref().is_some_and(misleads) {
                return Err(misleading());
            }
            rules_only(&add.patch)
        }
        Request::ConfigWrite(write) => match &write.patch {
            Some(patch)
                if write.config.is_none()
                    && write.profile.is_none()
                    && write.base_path.is_none()
                    && write.base_sha256.is_none()
                    && write.replaces_overlays.is_empty() =>
            {
                rules_only(patch)
            }
            _ => Err(beyond_rules()),
        },
        _ => Err(crate::not_from_a_device(method)),
    }
}

/// Whether an operation changes a route rule.
pub fn changes_rules(op: &PatchOp) -> bool {
    match op {
        PatchOp::InsertRule { section, .. }
        | PatchOp::ReplaceRule { section, .. }
        | PatchOp::RemoveRule { section, .. }
        | PatchOp::SetRuleBlock { section, .. } => *section == RuleSection::Rules,
        _ => false,
    }
}

/// Whether every operation of a patch changes a route rule, and says what it
/// means: a value that was hidden stands for one the device must not have.
fn rules_only(patch: &str) -> Result<Manageable, RpcError> {
    let ops = rivulet_config::parse_patch(patch).map_err(|e| RpcError::invalid_config(&e))?;
    if !ops.iter().all(changes_rules) {
        return Err(beyond_rules());
    }
    // As they were read, however they were written.
    let read = serde_json::to_value(&ops)
        .map_err(|e| RpcError::new(ErrorCode::Internal, e.to_string()))?;
    if misleads_in(&read) {
        return Err(misleading());
    }
    if read.to_string().contains(REDACTED) {
        return Err(RpcError::new(
            ErrorCode::Forbidden,
            format!("{REDACTED} stands for a value that is hidden from other devices"),
        )
        .with_reason(Reason::link_hidden_value()));
    }
    Ok(Manageable::Changes)
}

/// Whether text would steer the terminal it is shown in, or look like other
/// text than it is: it is a stranger's, in the configuration somebody here
/// reads. What joins emoji and letters is fine.
fn misleads(text: &str) -> bool {
    text.contains(|c: char| {
        c.is_control() && !matches!(c, '\n' | '\t')
            || matches!(c, '\u{61c}' | '\u{200b}' | '\u{200e}' | '\u{200f}'
                | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
                | '\u{fff9}'..='\u{fffb}')
    })
}

/// [`misleads`] for all a patch writes but the names of what there is
/// already, which are as whoever sits here has them.
fn misleads_in(value: &Value) -> bool {
    match value {
        Value::String(text) => misleads(text),
        Value::Array(items) => items.iter().any(misleads_in),
        Value::Object(map) => map
            .iter()
            .any(|(key, value)| misleads(key) || key != "to" && misleads_in(value)),
        _ => false,
    }
}

fn misleading() -> RpcError {
    RpcError::new(
        ErrorCode::InvalidParams,
        "names, notes and comments cannot have control characters or ones that do not show",
    )
}

fn beyond_rules() -> RpcError {
    RpcError::new(
        ErrorCode::Forbidden,
        "another device can only change the route rules of the configuration in use, rule by rule",
    )
    .with_reason(Reason::link_rules_only())
}

/// Makes a change for a device that may manage this one, called `name` here:
/// what the list names, as an account below `destructive` is answered, with every
/// credential hidden.
pub async fn manage(
    handler: &impl Handler,
    name: &str,
    from: FromDevice,
    method: &str,
    params: Value,
) -> Result<Value, RpcError> {
    let mut request = Request::parse(method, params)?;
    if manageable(method, &request)? == Manageable::Reads {
        return Err(crate::not_from_a_device(method));
    }
    if let Some((actor, account)) = actor_slot(&mut request) {
        (*actor, *account) = (Some(name.to_owned()), None);
    }
    let requester = Requester {
        actor: Some(name.to_owned()),
        account: None,
        agent: false,
        device: Some(Box::new(from)),
    };
    let reply = requester.scope(handler.handle_from(request, Origin::Account));
    shown(reply.await, method, OperationLevel::ReadOnly)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ReasonCode, methods::NAMES};
    use rivulet_config::{ComponentSection, RemoveSectionPatch, RuleRef, Section};
    use rivulet_core::tag::Tag;
    use serde_json::json;

    /// The least a schema takes: what is required, and nothing else.
    fn least(schema: &Value, defs: &Value) -> Value {
        if let Some(name) = schema["$ref"].as_str() {
            return least(&defs[name.trim_start_matches("#/$defs/")], defs);
        }
        if let Some(value) = schema.get("const") {
            return value.clone();
        }
        if let Some(value) = schema["enum"].get(0) {
            return value.clone();
        }
        for choice in ["anyOf", "oneOf"] {
            if let Some(first) = schema[choice].get(0) {
                // A choice can say no more than which fields it needs.
                let mut first = first.clone();
                if schema.get("properties").is_some() && first.get("properties").is_none() {
                    first["properties"] = schema["properties"].clone();
                }
                let mut value = least(&first, defs);
                if let (Some(value), Value::Object(rest)) =
                    (value.as_object_mut(), with_required(schema, defs))
                {
                    value.extend(rest);
                }
                return value;
            }
        }
        let kind = match &schema["type"] {
            Value::Array(kinds) => kinds[0].as_str(),
            kind => kind.as_str(),
        };
        match kind {
            Some("string") => json!("a"),
            Some("integer" | "number") => json!(1),
            Some("boolean") => json!(false),
            Some("array") => json!([]),
            _ => with_required(schema, defs),
        }
    }

    fn with_required(schema: &Value, defs: &Value) -> Value {
        let required = schema["required"].as_array().into_iter().flatten();
        let field = |name: &Value| {
            let name = name.as_str().unwrap();
            (name.to_owned(), least(&schema["properties"][name], defs))
        };
        required
            .map(field)
            .collect::<serde_json::Map<_, _>>()
            .into()
    }

    fn refused(of: Result<Manageable, RpcError>) -> Option<ReasonCode> {
        of.err().map(|e| e.reason_code.expect("a reason"))
    }

    /// Every method there is, with parameters it takes: a new one is
    /// refused until it is named here and in the list.
    #[test]
    fn a_device_can_manage_what_is_listed_and_nothing_else() {
        let schema = crate::protocol_schema();
        let mut allowed = Vec::new();
        for (name, method) in NAMES.iter().zip(schema["x-methods"].as_array().unwrap()) {
            assert_eq!(method["name"], *name);
            let mut params = least(&method["params"], &schema["$defs"]);
            match *name {
                "overlay.add" => params["patch"] = json!("[]"),
                "config.import" => params["text"] = json!("{}"),
                _ => {}
            }
            let request = Request::parse(name, params.clone());
            let request = request.unwrap_or_else(|e| panic!("{name} {params}: {e:?}"));
            match manageable(name, &request) {
                Ok(what) => allowed.push((*name, what)),
                Err(e) => {
                    let reason = match *name {
                        "config.write" => ReasonCode::LinkRulesOnly,
                        _ => ReasonCode::LinkReadOnly,
                    };
                    assert_eq!(e.reason_code, Some(reason), "{name}");
                }
            }
        }
        use Manageable::*;
        let expected = [
            ("agent.undo", Changes),
            ("overlay.add", Changes),
            ("overlay.remove", Changes),
            ("profile.list", Reads),
            ("profile.switch", Changes),
            ("selector.select", Changes),
        ];
        allowed.sort_by_key(|(name, _)| *name);
        assert_eq!(allowed, expected);
    }

    /// One of each operation on each section it can name.
    fn operations() -> Vec<PatchOp> {
        let tag = |name: &str| Tag::new(name).unwrap();
        let mut ops = vec![
            PatchOp::SetManaged {
                value: json!({"url": "https://a.test"}),
                replace_sections: false,
            },
            PatchOp::RemoveManaged {},
        ];
        for section in ["nodes", "groups", "subscriptions", "inbounds"] {
            let Ok(section) = serde_json::from_value::<ComponentSection>(json!(section)) else {
                continue;
            };
            ops.push(PatchOp::Upsert {
                section,
                name: tag("a"),
                value: json!({"name": "a", "type": "direct"}),
            });
            ops.push(PatchOp::Remove {
                section,
                name: tag("a"),
            });
            ops.push(PatchOp::Rename {
                section,
                name: tag("a"),
                to: tag("b"),
            });
        }
        for section in ["rules", "final", "dns", "rule_sets", "capture", "network"] {
            let Ok(section) = serde_json::from_value::<Section>(json!(section)) else {
                continue;
            };
            ops.push(PatchOp::Set {
                section,
                value: json!([]),
            });
        }
        let remove = json!({"op": "remove_section", "section": "rules"});
        let remove: RemoveSectionPatch = serde_json::from_value(remove).unwrap();
        ops.push(PatchOp::RemoveSection(remove));
        for section in [RuleSection::Rules, RuleSection::DnsRules] {
            ops.extend([
                PatchOp::InsertRule {
                    section,
                    before: Some(RuleRef::Index(0)),
                    after: None,
                    value: json!({"port": 1, "to": "a"}),
                    comment: None,
                },
                PatchOp::ReplaceRule {
                    section,
                    rule: RuleRef::Index(0),
                    value: json!({"port": 1, "to": "a"}),
                    comment: None,
                },
                PatchOp::RemoveRule {
                    section,
                    rule: RuleRef::Index(0),
                },
                PatchOp::SetRuleBlock {
                    section,
                    first: RuleRef::Index(0),
                    last: None,
                    above: Some("a".into()),
                    below: None,
                },
            ]);
        }
        ops
    }

    /// Exhaustive on purpose: a new operation must say what it is.
    fn of_route_rules(op: &PatchOp) -> bool {
        match op {
            PatchOp::InsertRule { section, .. }
            | PatchOp::ReplaceRule { section, .. }
            | PatchOp::RemoveRule { section, .. }
            | PatchOp::SetRuleBlock { section, .. } => *section == RuleSection::Rules,
            PatchOp::Upsert { .. }
            | PatchOp::Remove { .. }
            | PatchOp::Rename { .. }
            | PatchOp::SetManaged { .. }
            | PatchOp::RemoveManaged {}
            | PatchOp::Set { .. }
            | PatchOp::RemoveSection(_) => false,
        }
    }

    #[test]
    fn a_patch_of_a_device_is_of_route_rules_alone() {
        let ops = operations();
        let kinds: std::collections::HashSet<_> = ops.iter().map(std::mem::discriminant).collect();
        assert_eq!(kinds.len(), 11, "one of each");
        let ask = |method: &str, ops: &[&PatchOp]| {
            let patch = serde_json::to_string(ops).unwrap();
            let request = Request::parse(method, json!({"patch": patch})).unwrap();
            refused(manageable(method, &request))
        };
        let rule = ops.iter().find(|op| of_route_rules(op)).unwrap();
        for method in ["config.write", "overlay.add"] {
            for op in &ops {
                let expected = (!of_route_rules(op)).then_some(ReasonCode::LinkRulesOnly);
                assert_eq!(ask(method, &[op]), expected, "{method} {op:?}");
                // One out of bounds refuses them all, wherever it stands.
                assert_eq!(ask(method, &[rule, op, rule]), expected, "{method} {op:?}");
            }
        }
    }

    #[test]
    fn a_device_cannot_replace_an_arbitrary_overlay() {
        let rule = json!([{"op": "remove_rule", "section": "rules", "rule": 0}]).to_string();
        let request = Request::parse(
            "overlay.add",
            json!({"patch": rule, "replaces_overlays": [1]}),
        )
        .unwrap();
        assert_eq!(
            refused(manageable("overlay.add", &request)),
            Some(ReasonCode::LinkRulesOnly)
        );
    }

    #[test]
    fn writing_the_file_any_other_way_is_not_for_a_device() {
        let rule = json!([{"op": "remove_rule", "section": "rules", "rule": 0}]).to_string();
        let ask = |params: Value| {
            let request = Request::parse("config.write", params).unwrap();
            refused(manageable("config.write", &request))
        };
        assert_eq!(ask(json!({"patch": rule})), None);
        for more in [
            json!({"config": "{}"}),
            json!({"patch": rule, "profile": "other"}),
            json!({"patch": rule, "base_path": "/etc/passwd"}),
            json!({"patch": rule, "base_sha256": "00"}),
            json!({"patch": rule, "replaces_overlays": [1]}),
        ] {
            assert_eq!(ask(more.clone()), Some(ReasonCode::LinkRulesOnly), "{more}");
        }
    }

    /// The placeholder of a hidden value would be made that value again.
    #[test]
    fn a_hidden_value_is_not_written_back_blind() {
        for written in ["(redacted)", r"\u0028redacted)"] {
            let patch = format!(
                r#"[{{"op": "insert_rule", "section": "rules",
                    "value": {{"domain": ["{written}"], "to": "a"}}}}]"#
            );
            let request = Request::parse("config.write", json!({"patch": patch})).unwrap();
            assert_eq!(
                refused(manageable("config.write", &request)),
                Some(ReasonCode::LinkHiddenValue)
            );
        }
    }

    /// Fails with what the configuration has.
    struct Failing;
    impl Handler for Failing {
        async fn handle(&self, _: Request) -> Result<crate::methods::Reply, RpcError> {
            let mut error = RpcError::new(
                ErrorCode::InvalidConfig,
                "redirected to 'https://sub.test/hunter2/clash'",
            );
            error.data = Some(json!({"message": "{\"password\": \"hunter2\"}",
                "value": {"password": "hunter2"}}));
            Err(error)
        }
    }

    #[tokio::test]
    async fn a_failure_told_to_a_device_has_no_secrets() {
        let from = FromDevice {
            id: "a".into(),
            viewer: None,
            base_generation: 1,
            base_member: None,
            change: "a".into(),
            taken_back: false,
        };
        let switch = json!({"name": "other"});
        let changed = manage(&Failing, "laptop", from, "profile.switch", switch).await;
        let looked = crate::view(&Failing, "laptop", false, "state.get", json!({})).await;
        for error in [changed.unwrap_err(), looked.unwrap_err()] {
            assert_eq!(error.code, ErrorCode::InvalidConfig as i32);
            let text = serde_json::to_string(&error).unwrap();
            assert!(
                text.contains("sub.test") && !text.contains("hunter2"),
                "{text}"
            );
        }
    }
}
