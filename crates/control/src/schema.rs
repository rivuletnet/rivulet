//! Machine-readable method metadata and JSON Schema for NDJSON payloads.
use crate::{ErrorCode, RpcError, Update, methods};
use schemars::SchemaGenerator;
use serde_json::{Value, json};

/// Generates the protocol's draft 2020-12 schema, including the method catalogue.
pub fn protocol_schema() -> Value {
    let mut generator = SchemaGenerator::default();
    let methods = methods::schemas(&mut generator);
    let id = json!({"type":["number","string","null"]});
    let mut messages = Vec::new();
    for method in &methods {
        let mut request = json!({
            "type":"object", "required":["jsonrpc","method"],
            "properties":{"jsonrpc":{"const":"2.0"},"id":id,"method":{"const":method["name"]},"params":method["params"]}
        });
        // Older daemons ignore the member.
        if method["level"] == "modify_state" || method["level"] == "destructive" {
            request["properties"]["actor"] = json!({"type":"string",
                "description":"Who makes the change, for its record: the events, the timeline and the history. An account logged in over HTTP is recorded as itself."});
            request["properties"]["agent"] = json!({"type":"boolean",
                "description":"A coding agent, not a person, makes the change: `agent.changes` then lists it."});
        }
        // Only methods whose parameters accept an empty object may omit params.
        if methods::Request::parse(method["name"].as_str().unwrap(), json!({})).is_err() {
            request["required"]
                .as_array_mut()
                .unwrap()
                .push(json!("params"));
        }
        messages.push(request);
        messages.push(json!({"type":"object","required":["jsonrpc","id","result"],"not":{"required":["error"]},
            "properties":{"jsonrpc":{"const":"2.0"},"id":id,"result":method["result"]}}));
    }

    let mut errors = Vec::new();
    for code in [
        ErrorCode::Parse,
        ErrorCode::InvalidRequest,
        ErrorCode::MethodNotFound,
        ErrorCode::InvalidParams,
        ErrorCode::Internal,
        ErrorCode::InvalidConfig,
        ErrorCode::GenerationConflict,
        ErrorCode::NotFound,
        ErrorCode::Unsupported,
        ErrorCode::MessageTooLarge,
        ErrorCode::FileChanged,
        ErrorCode::Forbidden,
        ErrorCode::Unreachable,
    ] {
        let mut variant = json!({"properties":{"code":{"const":code as i32}}});
        let data = match code {
            ErrorCode::GenerationConflict => {
                Some(generator.subschema_for::<crate::GenerationConflict>())
            }
            ErrorCode::InvalidConfig => Some(generator.subschema_for::<crate::InvalidConfig>()),
            _ => None,
        };
        if let Some(data) = data {
            variant["required"] = json!(["data"]);
            variant["properties"]["data"] = data.to_value();
        }
        errors.push(variant);
    }
    messages.push(json!({"type":"object","required":["jsonrpc","id","error"],"not":{"required":["result"]},
        "properties":{"jsonrpc":{"const":"2.0"},"id":id,"error":{"allOf":[generator.subschema_for::<RpcError>(),{"oneOf":errors}]}}}));
    messages.push(json!({"type":"object","required":["jsonrpc","method","params"],"not":{"required":["id"]},
        "properties":{"jsonrpc":{"const":"2.0"},"method":{"const":"events.notification"},"params":generator.subschema_for::<Update>()}}));
    // Patch requests carry JSONC strings. Export the typed section operation
    // as well so bindings can construct and encode its object.
    generator.subschema_for::<rivulet_config::RemoveSectionPatch>();
    // The text `config.get` returns in pages.
    generator.subschema_for::<crate::types::ConfigView>();
    // Local CLI responses share types with control clients.
    generator.subschema_for::<crate::types::BuildInfo>();
    let mut defs = generator.take_definitions(true);
    defs.insert("Message".into(), json!({"anyOf":messages}));
    json!({"$schema":"https://json-schema.org/draft/2020-12/schema","title":"Rivulet control protocol",
        "anyOf":[{"$ref":"#/$defs/Message"},{"type":"array","minItems":1,"items":{"$ref":"#/$defs/Message"}}],
        "$defs":defs, "x-methods":methods})
}

/// The strings a value of the protocol may take from a fixed set: every
/// `enum` member and `const` of `schema` ([`protocol_schema`]), one per
/// line, sorted. Diagnostic reports keep a string of no known category
/// only when it is one of these (`crates/control/schema/words.txt`).
pub fn schema_words(schema: &Value) -> String {
    fn walk(v: &Value, words: &mut std::collections::BTreeSet<String>) {
        match v {
            Value::Object(m) => {
                if let Some(Value::Array(members)) = m.get("enum") {
                    words.extend(members.iter().filter_map(|m| m.as_str().map(str::to_owned)));
                }
                if let Some(Value::String(c)) = m.get("const") {
                    words.insert(c.clone());
                }
                m.values().for_each(|v| walk(v, words));
            }
            Value::Array(a) => a.iter().for_each(|v| walk(v, words)),
            _ => {}
        }
    }
    let mut words = std::collections::BTreeSet::new();
    walk(schema, &mut words);
    words.into_iter().map(|w| w + "\n").collect()
}
