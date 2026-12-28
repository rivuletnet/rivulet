//! What makes a rule the same rule however it is written.
use super::{Action, Condition, Matcher, Rule};
use rivulet_core::tag::Tag;
use serde::Serialize;
use serde_json::{Value, json};

impl Rule {
    /// The conditions and the action as one text, equal for rules that are
    /// only written differently: a value alone or in a list, the order of
    /// alternatives, a default spelled out. The name and whether the rule is
    /// turned off are not part of it. `name` gives the name to use for each
    /// component the rule refers to.
    pub fn identity(&self, name: impl Fn(&Tag) -> Tag) -> String {
        let action = match &self.action {
            Action::Route(tag) => Action::Route(name(tag)),
            Action::Server(tag) => Action::Server(name(tag)),
            Action::Reject(method) => Action::Reject(*method),
        };
        // Objects are ordered by key, so the text is canonical.
        json!([condition(&self.condition, &name), action, self.resolve]).to_string()
    }
}

fn condition(of: &Condition, name: &dyn Fn(&Tag) -> Tag) -> Value {
    match of {
        Condition::Field(matcher) => json!({ matcher.field(): operands(matcher, name) }),
        Condition::Not(inner) => json!({ "not": condition(inner, name) }),
        Condition::All(parts) => group("all", parts, name),
        Condition::Any(parts) => group("any", parts, name),
    }
}

/// One condition stands for itself, a group within one of its kind is part
/// of that, and one field given several times in `any` has all the values.
fn group(kind: &str, parts: &[Condition], name: &dyn Fn(&Tag) -> Tag) -> Value {
    let mut flat = Vec::new();
    for part in parts {
        match condition(part, name) {
            Value::Object(mut same) if same.contains_key(kind) => {
                if let Some(Value::Array(parts)) = same.remove(kind) {
                    flat.extend(parts);
                }
            }
            other => flat.push(other),
        }
    }
    if kind == "any" {
        flat = one_each(flat);
    }
    match <[Value; 1]>::try_from(flat) {
        Ok([only]) => only,
        Err(parts) => json!({ kind: set(parts) }),
    }
}

/// The alternatives with those for the same field as one.
fn one_each(parts: Vec<Value>) -> Vec<Value> {
    let (mut fields, mut rest) = (serde_json::Map::new(), Vec::new());
    for part in parts {
        match part {
            Value::Object(field)
                if field.values().all(Value::is_array) && !field.contains_key("all") =>
            {
                for (field, more) in field {
                    match (fields.get_mut(&field), more) {
                        (Some(Value::Array(values)), Value::Array(more)) => values.extend(more),
                        (_, values) => _ = fields.insert(field, values),
                    }
                }
            }
            other => rest.push(other),
        }
    }
    let fields = fields.into_iter().map(|(field, mut values)| {
        if let Value::Array(all) = &mut values {
            values = set(std::mem::take(all));
        }
        json!({ field: values })
    });
    rest.extend(fields);
    rest
}

fn operands(matcher: &Matcher, name: &dyn Fn(&Tag) -> Tag) -> Value {
    fn values<T: Serialize>(of: impl IntoIterator<Item = T>) -> Value {
        set(of.into_iter().map(|value| json!(value)).collect())
    }
    match matcher {
        Matcher::Domain(names) => values(names.iter().map(|n| n.as_str())),
        // A leading dot makes no difference to what matches.
        Matcher::DomainSuffix(names) => values(
            names
                .iter()
                .map(|n| n.trim_matches('.').to_ascii_lowercase()),
        ),
        Matcher::SourceIpCidr(nets) | Matcher::IpCidr(nets) => {
            values(nets.iter().map(|net| net.trunc().to_string()))
        }
        Matcher::SourceIpIsPrivate(is) | Matcher::IpIsPrivate(is) => json!(is),
        Matcher::SourcePort(ports) | Matcher::Port(ports) => values(ports),
        Matcher::SourcePortRange(ranges) | Matcher::PortRange(ranges) => {
            values(ranges.iter().map(|r| (r.start(), r.end())))
        }
        Matcher::QueryType(types) => values(types),
        Matcher::Origin(origins) => values(origins),
        Matcher::Network(networks) => values(networks),
        Matcher::Protocol(protocols) => values(protocols),
        Matcher::IpProtocol(protocols) => values(protocols),
        Matcher::NetworkType(types) => values(types),
        Matcher::ProcessName(process)
        | Matcher::ProcessPath(process)
        | Matcher::PackageName(process) => values(&process.values),
        Matcher::Inbound(tags) | Matcher::PreferredBy(tags) => {
            values(tags.iter().map(|tag| name(tag).as_str().to_owned()))
        }
        Matcher::RuleSet(tags) => values(tags.iter().map(Tag::as_str)),
        Matcher::DomainKeyword(texts)
        | Matcher::DomainRegex(texts)
        | Matcher::DomainWildcard(texts)
        | Matcher::AuthUser(texts)
        | Matcher::Mode(texts)
        | Matcher::WifiSsid(texts) => values(texts),
    }
}

/// `items`, whose order and repetition mean nothing, in one order.
fn set(mut items: Vec<Value>) -> Value {
    items.sort_by_cached_key(Value::to_string);
    items.dedup();
    items.into()
}
