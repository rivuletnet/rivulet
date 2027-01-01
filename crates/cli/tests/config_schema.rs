//! The configuration schema (`rivulet_config::schema`) agrees with the
//! parser and the protocol factories the `rivulet` command registers:
//!
//! - every example and test configuration validates against it;
//! - at every object of those configurations, the parser accepts each field
//!   the schema lists there and rejects as unknown each field name the
//!   schema uses anywhere else (and a few sing-box names Rivulet does not
//!   take);
//! - the fields a serde-based factory names in its "expected one of"
//!   message are all in the schema at that object.
use rivulet_config::{Diagnostic, parse_config, schema::schema};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

fn root() -> PathBuf {
    Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").expect("run by cargo")).join("../..")
}

/// Every configuration file the repository keeps for people and for these
/// tests. (`crates/config/tests/fixtures` is written for that crate's test
/// factories, not for the real protocols.)
fn configurations() -> Vec<(PathBuf, String)> {
    let mut files = Vec::new();
    for dir in ["examples", "crates/cli/tests/fixtures"] {
        let mut entries: Vec<_> = std::fs::read_dir(root().join(dir))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "jsonc"))
            .collect();
        entries.sort();
        files.extend(entries);
    }
    assert!(files.len() >= 3, "found {files:?}");
    files
        .into_iter()
        .map(|p| {
            let text = std::fs::read_to_string(&p).unwrap();
            (p, text)
        })
        .collect()
}

fn parse(text: &str) -> Result<Value, Vec<Diagnostic>> {
    parse_config(text, &rivulet_cli::registry()).map(|c| c.value().clone())
}

#[test]
fn guide_examples_pass_the_offline_cli_check() {
    let mut pending = vec![root().join("docs")];
    let mut checked = 0;
    let mut failures = Vec::new();
    let schema = schema();
    let objects = object_schemas(&schema);
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() && !path.file_name().unwrap().to_string_lossy().starts_with('.') {
                pending.push(path);
            } else if path.extension().is_some_and(|e| e == "md") {
                checked += check_document_examples(&path, &objects, &mut failures);
            }
        }
    }
    assert!(checked > 0, "no JSONC examples in docs");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The `properties` of every object the schema describes.
fn object_schemas(schema: &Value) -> Vec<&Map<String, Value>> {
    let mut found = Vec::new();
    let mut pending = vec![schema];
    while let Some(value) = pending.pop() {
        match value {
            Value::Object(map) => {
                found.extend(map.get("properties").and_then(Value::as_object));
                pending.extend(map.values());
            }
            Value::Array(items) => pending.extend(items),
            _ => {}
        }
    }
    found
}

/// Whether one kind of object takes all fields of a piece the manual shows
/// to be added to a configuration.
fn piece_fits(piece: &Map<String, Value>, objects: &[&Map<String, Value>], defs: &Value) -> bool {
    objects.iter().any(|properties| {
        piece.iter().all(|(name, value)| {
            properties.get(name).is_some_and(|field| {
                let mut field = field.clone();
                field["$defs"] = defs.clone();
                jsonschema::validator_for(&field).unwrap().is_valid(value)
            })
        })
    })
}

fn check_document_examples(
    document: &Path,
    objects: &[&Map<String, Value>],
    failures: &mut Vec<String>,
) -> usize {
    let schema = schema();
    let (whole, defs) = (&schema["properties"], &schema["$defs"]);
    let guide = std::fs::read_to_string(document).unwrap();
    let mut lines = guide.lines().enumerate();
    let mut checked = 0;
    while let Some((index, fence)) = lines.next() {
        if fence.split_whitespace().next() != Some("```jsonc") {
            continue;
        }
        let location = format!("{}:{}", document.display(), index + 2);
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.jsonc");
        let mut config = String::new();
        loop {
            let (_, line) = lines
                .next()
                .unwrap_or_else(|| panic!("{location}: unclosed code block"));
            if line.trim() == "```" {
                break;
            }
            config.push_str(line);
            config.push('\n');
        }
        checked += 1;
        // The REALITY key is validated even in a partial node example.
        let key = "A".repeat(43);
        let config = config
            .replace("<服务端的公钥>", &key)
            .replace("<server public key>", &key)
            .replace("<открытый ключ сервера>", &key);
        // A block shows a whole configuration, some fields of one of its
        // objects, or one such object.
        let piece = if config.trim_start().starts_with(['{', '/']) {
            serde_json::from_str::<Map<String, Value>>(&config)
                .ok()
                .filter(|object| object.keys().any(|name| whole.get(name).is_none()))
        } else {
            Some(serde_json::from_str(&format!("{{{config}}}")).unwrap_or_default())
        };
        if let Some(piece) = piece {
            if piece.is_empty() || !piece_fits(&piece, objects, defs) {
                failures.push(format!("{location}: no part of a configuration takes this"));
            }
            continue;
        }
        if fence.contains("[device.jsonc]") {
            std::fs::write(dir.path().join("device.jsonc"), config).unwrap();
            std::fs::write(&file, r#"{"final":"direct"}"#).unwrap();
        } else {
            std::fs::write(&file, config).unwrap();
        }
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_rivulet"))
            .arg("--state-dir")
            .arg(dir.path())
            .args(["config", "check"])
            .arg(&file)
            .output()
            .unwrap();
        if !output.status.success() {
            let error = String::from_utf8_lossy(&output.stderr);
            failures.push(format!("{location}: {error}"));
        }
    }
    checked
}

#[test]
fn proxy_and_wireguard_chains_require_concrete_next_hops() {
    let fixture = include_str!("fixtures/every-object.jsonc");
    let mut config = parse(fixture).unwrap();
    // Naive and WireGuard both accept a direct socket or a concrete next hop.
    for i in ["/nodes/2/detour", "/endpoints/1/detour"] {
        for invalid in ["proxy", "block", "ts"] {
            *config.pointer_mut(i).unwrap() = json!(invalid);
            let errors = parse(&config.to_string()).unwrap_err();
            assert!(
                errors
                    .iter()
                    .any(|e| e.path == i && e.message.contains("only target a node or direct")),
                "{errors:?}"
            );
        }
        for valid in ["socks", "direct"] {
            *config.pointer_mut(i).unwrap() = json!(valid);
            parse(&config.to_string()).unwrap();
        }
    }
}

/// Validators of the schema's subschemas, by JSON Pointer.
struct Schema {
    root: Value,
    validators: std::cell::RefCell<BTreeMap<String, jsonschema::Validator>>,
}
impl Schema {
    fn new() -> Self {
        Self {
            root: schema(),
            validators: Default::default(),
        }
    }
    fn at(&self, pointer: &str) -> &Value {
        self.root
            .pointer(pointer)
            .unwrap_or_else(|| panic!("no schema at {pointer}"))
    }
    /// Whether `value` is valid against the subschema at `pointer`. Every
    /// alternative lives under `$defs`, so a document with the same
    /// `$defs` resolves the pointer.
    fn valid(&self, pointer: &str, value: &Value) -> bool {
        let mut validators = self.validators.borrow_mut();
        let validator = validators.entry(pointer.into()).or_insert_with(|| {
            assert!(pointer.starts_with("/$defs/"), "alternative at {pointer}");
            jsonschema::validator_for(&json!({
                "$schema": "https://json-schema.org/draft/2020-12/schema",
                "$defs": self.root["$defs"],
                "$ref": format!("#{pointer}"),
            }))
            .unwrap()
        });
        validator.is_valid(value)
    }
    /// The subschema at `pointer` that applies to `value`: references
    /// followed, and of alternatives the one `value` is valid against.
    fn resolve(&self, mut pointer: String, value: &Value) -> String {
        loop {
            let s = self.at(&pointer);
            if let Some(r) = s.get("$ref").and_then(Value::as_str) {
                pointer = r.trim_start_matches('#').into();
            } else if let Some(alternatives) = s.get("oneOf").or_else(|| s.get("anyOf")) {
                let count = alternatives.as_array().unwrap().len();
                let key = if s.get("oneOf").is_some() {
                    "oneOf"
                } else {
                    "anyOf"
                };
                let chosen = (0..count)
                    .map(|i| format!("{pointer}/{key}/{i}"))
                    .find(|p| self.valid(p, value));
                pointer =
                    chosen.unwrap_or_else(|| panic!("no alternative of {pointer} fits {value}"));
            } else {
                return pointer;
            }
        }
    }
}

/// An object of a configuration and the schema object that describes it.
#[derive(Debug)]
struct Location {
    /// JSON Pointer in the configuration.
    value: String,
    /// JSON Pointer of the object schema.
    schema: String,
}

fn escape(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

fn walk(schema: &Schema, pointer: String, value: &Value, at: String, out: &mut Vec<Location>) {
    let pointer = schema.resolve(pointer, value);
    let s = schema.at(&pointer);
    match value {
        Value::Object(map) => {
            // Dictionaries such as HTTP headers have arbitrary keys and
            // a common value schema. Only probe closed settings objects.
            if let Some(Value::Object(_)) = s.get("additionalProperties")
                && s.get("properties").is_none()
            {
                for (key, child) in map {
                    walk(
                        schema,
                        format!("{pointer}/additionalProperties"),
                        child,
                        format!("{at}/{}", escape(key)),
                        out,
                    );
                }
                return;
            }
            let properties = s
                .get("properties")
                .and_then(Value::as_object)
                .unwrap_or_else(|| panic!("{pointer} describes {at} without properties"));
            assert_eq!(
                s.get("additionalProperties"),
                Some(&Value::Bool(false)),
                "{pointer} must not allow other fields"
            );
            out.push(Location {
                value: at.clone(),
                schema: pointer.clone(),
            });
            for (key, child) in map {
                assert!(
                    properties.contains_key(key),
                    "{at}: field {key} is not in {pointer}"
                );
                walk(
                    schema,
                    format!("{pointer}/properties/{}", escape(key)),
                    child,
                    format!("{at}/{}", escape(key)),
                    out,
                );
            }
        }
        Value::Array(items) if s.get("items").is_some_and(Value::is_object) => {
            for (i, item) in items.iter().enumerate() {
                walk(
                    schema,
                    format!("{pointer}/items"),
                    item,
                    format!("{at}/{i}"),
                    out,
                );
            }
        }
        _ => {}
    }
}

/// A value of the field's schema for probing: its default, constant or
/// first allowed value, otherwise one of its type.
fn sample(schema: &Schema, field: &Value) -> Value {
    if let Some(r) = field.get("$ref").and_then(Value::as_str) {
        return sample(schema, schema.at(r.trim_start_matches('#')));
    }
    if let Some(v) = field.get("default").or_else(|| field.get("const")) {
        return v.clone();
    }
    if let Some(v) = field.get("enum").and_then(|e| e.get(0)) {
        return v.clone();
    }
    if let Some(first) = field
        .get("anyOf")
        .or_else(|| field.get("oneOf"))
        .and_then(|a| a.get(0))
    {
        return sample(schema, first);
    }
    match field.get("type").and_then(Value::as_str) {
        Some("string") => json!("x"),
        Some("integer") => json!(1),
        Some("boolean") => json!(false),
        Some("array") => json!([]),
        _ => json!({}),
    }
}

/// Messages that mean the parser does not know a field name.
const UNKNOWN: [&str; 9] = [
    "expected an object with all_ips or any_ip",
    "unknown field",
    "belongs to this device, not to a shared configuration",
    "unknown condition field",
    "DNS-only condition",
    "target is invalid for this section",
    "may only use",
    "expected all_ips or any_ip",
    "expected map with a single key",
];

/// Whether `errors` say the field at `field` (a pointer) named `name` is
/// unknown.
fn rejected(errors: &[Diagnostic], field: &str, name: &str) -> bool {
    errors.iter().any(|e| {
        UNKNOWN.iter().any(|u| e.message.contains(u))
            && (e.path == field
                || e.message.contains(&format!("`{name}`"))
                // Single-key objects report the object rather than the extra field.
                || ((e.message.starts_with("expected an object with")
                    || e.message.contains("expected map with a single key"))
                    && field.starts_with(&format!("{}/", e.path))))
    })
}

/// The names serde lists after "expected" in an unknown-field message.
fn expected_names(message: &str) -> Vec<String> {
    let Some((_, rest)) = message.split_once("expected") else {
        return Vec::new();
    };
    rest.split('`')
        .skip(1)
        .step_by(2)
        .map(str::to_owned)
        .collect()
}

/// Every property name the schema uses, and some sing-box names Rivulet
/// does not accept anywhere.
fn all_names(schema: &Value, names: &mut BTreeSet<String>) {
    match schema {
        Value::Object(map) => {
            if let Some(Value::Object(props)) = map.get("properties") {
                names.extend(props.keys().cloned());
            }
            map.values().for_each(|v| all_names(v, names));
        }
        Value::Array(items) => items.iter().for_each(|v| all_names(v, names)),
        _ => {}
    }
}

/// The configuration with field `name` set at `at`; with `alone`, the
/// object holds only that field (for objects of one field, such as a DNS
/// group's `accept`).
fn with_field(config: &Value, at: &str, name: &str, value: Value, alone: bool) -> String {
    let mut config = config.clone();
    let object = config
        .pointer_mut(at)
        .and_then(Value::as_object_mut)
        .unwrap();
    if alone {
        object.clear();
    }
    object.insert(name.into(), value);
    serde_json::to_string(&config).unwrap()
}

#[test]
fn configurations_validate_against_the_schema() {
    let validator = jsonschema::validator_for(&schema()).unwrap();
    for (path, text) in configurations() {
        let value = parse(&text).unwrap_or_else(|e| panic!("{}: {e:?}", path.display()));
        let errors: Vec<String> = validator
            .iter_errors(&value)
            .map(|e| format!("{} at {}", e, e.instance_path()))
            .collect();
        assert!(errors.is_empty(), "{}: {errors:#?}", path.display());
    }
}

#[test]
fn the_parser_accepts_exactly_the_fields_of_the_schema() {
    let schema = Schema::new();
    let mut names = BTreeSet::new();
    all_names(&schema.root, &mut names);
    names.extend(
        [
            "extra_headers",
            "insecure_concurrency",
            "quic",
            "insecure",
            "obfs",
            "invert",
            "logical",
            "via",
            "rules_extra",
        ]
        .map(String::from),
    );
    let mut seen = BTreeSet::new();
    let mut failures = Vec::new();
    for (path, text) in configurations() {
        let config = parse(&text).unwrap();
        let mut locations = Vec::new();
        walk(
            &schema,
            String::new(),
            &config,
            String::new(),
            &mut locations,
        );
        for location in locations {
            // Probing one object of each schema object is enough; the
            // probes do not depend on where the object is.
            if !seen.insert(location.schema.clone()) {
                continue;
            }
            let object = config
                .pointer(&location.value)
                .unwrap()
                .as_object()
                .unwrap();
            let properties: &Map<String, Value> = schema.at(&location.schema)["properties"]
                .as_object()
                .unwrap();
            let file = path.display();
            let alone = schema.at(&location.schema).get("maxProperties") == Some(&json!(1));
            for (name, field) in properties {
                if object.contains_key(name) {
                    continue;
                }
                let probe = with_field(
                    &config,
                    &location.value,
                    name,
                    sample(&schema, field),
                    alone,
                );
                if let Err(errors) = parse(&probe)
                    && rejected(&errors, &format!("{}/{name}", location.value), name)
                {
                    failures.push(format!(
                        "{file} {}: the parser rejects `{name}`, which {} lists: {errors:?}",
                        location.value, location.schema
                    ));
                }
            }
            for name in names.iter().filter(|n| !properties.contains_key(*n)) {
                let probe = with_field(&config, &location.value, name, Value::Null, false);
                let field = format!("{}/{name}", location.value);
                match parse(&probe) {
                    Err(errors) if rejected(&errors, &field, name) => {
                        for e in &errors {
                            for expected in expected_names(&e.message) {
                                if !properties.contains_key(&expected) {
                                    failures.push(format!(
                                        "{file} {}: the parser accepts `{expected}`, which {} lacks",
                                        location.value, location.schema
                                    ));
                                }
                            }
                        }
                    }
                    other => failures.push(format!(
                        "{file} {}: the parser does not reject `{name}`, which {} lacks: {other:?}",
                        location.value, location.schema
                    )),
                }
            }
        }
    }
    failures.sort();
    failures.dedup();
    assert!(failures.is_empty(), "{failures:#?}");
    // Every object schema that a configuration can reach was probed
    // somewhere. A definition nothing references yet (a shared field whose
    // protocols are still to come, such as `transport`) has no place in a
    // configuration; it is probed once an outbound refers to it.
    let mut objects = BTreeSet::new();
    collect_objects(&schema.root, String::new(), &mut objects);
    let reachable = reachable_definitions(&schema.root);
    let missed: Vec<_> = objects
        .difference(&seen)
        .filter(|p| {
            p.strip_prefix("/$defs/")
                .and_then(|rest| rest.split('/').next())
                .is_none_or(|name| reachable.contains(name))
        })
        .collect();
    assert!(
        missed.is_empty(),
        "no configuration has an object of {missed:#?}"
    );
}

/// Names of the `$defs` entries reachable from the root through `$ref`s.
fn reachable_definitions(root: &Value) -> BTreeSet<String> {
    fn refs(value: &Value, out: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                if let Some(r) = map.get("$ref").and_then(Value::as_str) {
                    out.push(r.trim_start_matches("#/$defs/").to_owned());
                }
                map.values().for_each(|v| refs(v, out));
            }
            Value::Array(items) => items.iter().for_each(|v| refs(v, out)),
            _ => {}
        }
    }
    let mut top = root.clone();
    top.as_object_mut().unwrap().remove("$defs");
    let mut pending = Vec::new();
    refs(&top, &mut pending);
    let mut reached = BTreeSet::new();
    while let Some(name) = pending.pop() {
        if reached.insert(name.clone()) {
            refs(&root["$defs"][&name], &mut pending);
        }
    }
    reached
}

/// Pointers of every object schema (with `properties`).
fn collect_objects(schema: &Value, at: String, out: &mut BTreeSet<String>) {
    match schema {
        Value::Object(map) => {
            if map.contains_key("properties") && map.get("additionalProperties").is_some() {
                out.insert(at.clone());
            }
            for (k, v) in map {
                // `if`/`then`/`else` only add constraints to their rule.
                if matches!(k.as_str(), "if" | "then" | "else") {
                    continue;
                }
                collect_objects(v, format!("{at}/{}", escape(k)), out);
            }
        }
        Value::Array(items) => {
            for (i, v) in items.iter().enumerate() {
                collect_objects(v, format!("{at}/{i}"), out);
            }
        }
        _ => {}
    }
}
