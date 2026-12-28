//! Every component type the kernel accepts has a definition in the
//! configuration schema and a mention in its reference page; every outbound
//! and endpoint type has a display name and a role in the schema; and every
//! file of the panel and the apps that branches on a specific outbound type
//! says why.

use rivulet_core::component::ComponentKind;
use rivulet_doccheck::repo_root;
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// Client files that branch on component types by name, and why the schema's
/// roles and display names cannot serve there. Prefer deriving from the schema
/// to adding a file.
const UI_BRANCHES: [(&str, &str); 5] = [
    (
        "apps/android/app/src/main/kotlin/dev/rivulet/app/logic/Endpoints.kt",
        "each endpoint type has its own page and import format",
    ),
    (
        "apps/android/app/src/main/kotlin/dev/rivulet/app/logic/Profile.kt",
        "the built-in direct and block need no declaration",
    ),
    (
        "apps/macos/Sources/RivuletKit/Logic/Endpoints.swift",
        "each endpoint type has its own page and import format",
    ),
    (
        "apps/macos/Sources/RivuletKit/Logic/Home.swift",
        "names the built-in direct and block in words",
    ),
    ("panel/src/lib/share.ts", "share links are import formats"),
];

fn read(root: &Path, rel: &str) -> String {
    fs::read_to_string(root.join(rel)).unwrap_or_else(|e| panic!("cannot read {rel}: {e}"))
}

fn report(problems: Vec<String>, what: &str) {
    assert!(
        problems.is_empty(),
        "{what}: {} problem(s)\n\n{}\n",
        problems.len(),
        problems.join("\n")
    );
}

/// One kind of component: where its types come from and where they must
/// be described.
struct Kind {
    /// What the kind is called in the reports.
    name: &'static str,
    /// The reference pages describing the types.
    docs: &'static [&'static str],
    /// The kernel's registry for this kind, when there is one; otherwise
    /// the schema's values are the list of types.
    registry: Option<ComponentKind>,
}

const KINDS: [Kind; 7] = [
    Kind {
        name: "outbound",
        docs: &[
            "docs/reference/config/nodes/index.md",
            "docs/reference/config/groups.md",
        ],
        registry: Some(ComponentKind::Outbound),
    },
    Kind {
        name: "endpoint",
        docs: &["docs/reference/config/endpoints/index.md"],
        registry: Some(ComponentKind::Endpoint),
    },
    Kind {
        name: "inbound",
        docs: &["docs/reference/listeners.md"],
        registry: Some(ComponentKind::Inbound),
    },
    Kind {
        name: "DNS server",
        docs: &["docs/reference/config/dns/servers.md"],
        registry: Some(ComponentKind::DnsServer),
    },
    Kind {
        name: "rule set",
        docs: &["docs/reference/config/rule-sets.md"],
        registry: None,
    },
    Kind {
        name: "transport",
        docs: &["docs/reference/config/nodes/transport.md"],
        registry: None,
    },
    Kind {
        name: "plugin",
        docs: &["docs/reference/config/nodes/shadowsocks.md"],
        registry: None,
    },
];

/// The types the configuration schema defines for a kind: the `type`
/// constants of the alternatives of its `$defs` entry, or for plugins the
/// values Shadowsocks' `plugin` accepts.
fn schema_types(schema: &Value, kind: &Kind) -> BTreeSet<String> {
    let defs = &schema["$defs"];
    let consts = |def: &str| -> BTreeSet<String> {
        defs[def]["oneOf"]
            .as_array()
            .unwrap_or_else(|| panic!("schema: `$defs.{def}` has no `oneOf`"))
            .iter()
            .filter_map(|branch| branch["properties"]["type"]["const"].as_str())
            .map(str::to_owned)
            .collect()
    };
    match kind.name {
        "outbound" => consts("node").union(&consts("group")).cloned().collect(),
        "endpoint" => consts("endpoint"),
        "inbound" => consts("inbound"),
        "DNS server" => consts("dns_server"),
        "rule set" => consts("rule_set"),
        "transport" => consts("transport"),
        "plugin" => defs["node"]["oneOf"]
            .as_array()
            .expect("schema: `$defs.node` has a `oneOf`")
            .iter()
            .find(|b| b["properties"]["type"]["const"] == "shadowsocks")
            .and_then(|b| b["properties"]["plugin"]["enum"].as_array())
            .expect("schema: the shadowsocks outbound lists its `plugin` values")
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        other => unreachable!("no schema source for {other}"),
    }
}

/// Whether `word` appears in `text` with no identifier character on
/// either side.
fn mentions(text: &str, word: &str) -> bool {
    let ident = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    text.match_indices(word).any(|(i, _)| {
        !text[..i].chars().next_back().is_some_and(ident)
            && !text[i + word.len()..].chars().next().is_some_and(ident)
    })
}

#[test]
fn every_component_type_has_schema_and_docs() {
    let root = repo_root();
    let registry = rivulet_cli::registry();
    let schema = rivulet_config::schema::schema();
    let mut problems = Vec::new();

    for kind in &KINDS {
        let in_schema = schema_types(&schema, kind);
        let types: BTreeSet<String> = match kind.registry {
            Some(k) => {
                let registered: BTreeSet<String> = registry
                    .type_names(k)
                    .into_iter()
                    .map(str::to_owned)
                    .collect();
                for t in registered.difference(&in_schema) {
                    problems.push(format!(
                        "crates/config/src/schema.rs: the registry accepts {} type `{t}`, but the schema does not define it; add it to the schema",
                        kind.name
                    ));
                }
                for t in in_schema.difference(&registered) {
                    problems.push(format!(
                        "crates/config/src/schema.rs: the schema defines {} type `{t}`, which the registry (`rivulet_cli::registry()`) does not accept; remove it or register it",
                        kind.name
                    ));
                }
                registered
            }
            None => in_schema,
        };

        let pages: String = kind.docs.iter().map(|page| read(&root, page)).collect();
        for ty in &types {
            if !mentions(&pages, ty) {
                problems.push(format!(
                    "{}: document the {} type `{ty}`",
                    kind.docs.join(", "),
                    kind.name
                ));
            }
        }
    }
    report(
        problems,
        "component types missing from the schema or the reference",
    );
}

/// Roles an outbound or endpoint type can have (`x-rivulet-role`, see
/// `crates/config/src/schema.rs`).
const ROLES: [&str; 5] = ["node", "group", "direct", "block", "endpoint"];

#[test]
fn every_outbound_type_has_a_display_name_and_role() {
    let registry = rivulet_cli::registry();
    let schema = rivulet_config::schema::schema();
    let mut problems = Vec::new();
    for (kind, def) in [
        (ComponentKind::Outbound, "node"),
        (ComponentKind::Outbound, "group"),
        (ComponentKind::Endpoint, "endpoint"),
    ] {
        let branches = schema["$defs"][def]["oneOf"]
            .as_array()
            .unwrap_or_else(|| panic!("schema: `$defs.{def}` has no `oneOf`"));
        for t in registry.type_names(kind) {
            // A type missing from the schema is reported by the test above.
            let Some(branch) = branches
                .iter()
                .find(|b| b["properties"]["type"]["const"] == t)
            else {
                continue;
            };
            if !branch["title"].as_str().is_some_and(|s| !s.is_empty()) {
                problems.push(format!(
                    "crates/config/src/schema.rs: {def} type `{t}` has no display name; give its `component(...)` a title, which the panel and the App show"
                ));
            }
            let role = branch["x-rivulet-role"].as_str();
            if !role.is_some_and(|r| ROLES.contains(&r)) {
                problems.push(format!(
                    "crates/config/src/schema.rs: {def} type `{t}` has role {role:?}; wrap it in `node(...)` or `role(...)` with one of {ROLES:?}, which the panel and the App use instead of the type name"
                ));
            }
        }
    }
    report(
        problems,
        "outbound and endpoint types without what user interfaces need",
    );
}

/// Whether `schema`, with its references followed, has a property `name`.
fn offers(root: &Value, schema: &Value, name: &str) -> bool {
    match schema {
        Value::Object(map) => {
            let target = map
                .get("$ref")
                .and_then(Value::as_str)
                .and_then(|r| r.strip_prefix("#/$defs/"))
                .map(|def| &root["$defs"][def]);
            map.get("properties").is_some_and(|p| p.get(name).is_some())
                || target.is_some_and(|t| offers(root, t, name))
                || map.values().any(|v| offers(root, v, name))
        }
        Value::Array(items) => items.iter().any(|v| offers(root, v, name)),
        _ => false,
    }
}

/// Providers often serve nodes with certificates of their own making, and say
/// so. Naive is Chrome's network stack, which only pins a certificate, and
/// Tailscale's is that of its control server.
#[test]
fn nodes_of_providers_may_skip_certificate_verification() {
    let schema = rivulet_config::schema::schema();
    let branches = || {
        ["node", "endpoint"]
            .iter()
            .flat_map(|def| schema["$defs"][def]["oneOf"].as_array().unwrap())
            .filter_map(|branch| {
                let kind = branch["properties"]["type"]["const"].as_str()?;
                Some((kind, &branch["properties"]["tls"]))
            })
            .filter(|(_, tls)| !tls.is_null())
    };
    let strict: BTreeSet<&str> = branches()
        .filter(|(_, tls)| !offers(&schema, tls, "insecure"))
        .map(|(kind, _)| kind)
        .collect();
    assert!(branches().count() > 1);
    assert_eq!(strict, BTreeSet::from(["naive", "tailscale"]));
}

/// Source files of the panel and the Apps (macOS and Android), without tests,
/// generated code, preview and sample data and the helper executables.
fn ui_sources(root: &Path) -> Vec<PathBuf> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) {
        let entries = fs::read_dir(root.join(dir))
            .unwrap_or_else(|e| panic!("cannot list {}: {e}", dir.display()));
        for entry in entries {
            let entry = entry.expect("readable directory entry");
            let name = entry.file_name().to_string_lossy().into_owned();
            let rel = dir.join(&name);
            if name.starts_with('.') {
                continue;
            }
            if entry.path().is_dir() {
                if !matches!(
                    name.as_str(),
                    "Preview"
                        | "rivulet-screenshots"
                        | "rivulet-schema-gen"
                        | "node_modules"
                        | "sample"
                        | "test"
                        | "build"
                ) {
                    walk(root, &rel, out);
                }
                continue;
            }
            let source = [".ts", ".svelte", ".swift", ".kt"]
                .iter()
                .any(|ext| name.ends_with(ext));
            let skipped =
                name.ends_with(".test.ts") || name == "test-setup.ts" || name.contains(".gen.");
            if source && !skipped {
                out.push(rel);
            }
        }
    }
    let mut out = Vec::new();
    for dir in [
        "panel/src",
        "apps/macos/Sources",
        "apps/ios/App",
        "apps/ios/Controls",
        "apps/ios/Share",
        "apps/ios/Shared",
        "apps/ios/Tunnel",
        "apps/android/app/src/main",
        "apps/android/control/src/main",
    ] {
        walk(root, Path::new(dir), &mut out);
    }
    out.sort();
    out
}

/// Whether a line of UI code branches on (or builds) a component of type
/// `name`: compares something with the literal (`type === 'naive'`,
/// `types[tag] == "direct"` on a line that mentions a type), sets a `type`
/// to it (`{ type: 'naive' }`, `out.type = 'snell'`), offers it as a
/// choice (`value: 'naive'`), or names a constant after it
/// (`const val TAILSCALE = "tailscale"`) for other code to branch through.
fn branches_on(line: &str, name: &str) -> bool {
    let mentions_type = line.to_ascii_lowercase().contains("type");
    ["'", "\""].iter().any(|q| {
        let literal = format!("{q}{name}{q}");
        line.match_indices(&literal).any(|(i, _)| {
            let before = line[..i].trim_end();
            if before.ends_with("==") || before.ends_with("!=") {
                return mentions_type;
            }
            let Some(head) = before
                .strip_suffix(':')
                .or_else(|| before.strip_suffix('='))
                .map(str::trim_end)
            else {
                return false;
            };
            let head = head.to_ascii_lowercase();
            head.ends_with("type") || head.ends_with("value") || names_constant(&head, name)
        })
    })
}

/// Whether `head` (lowercased, before `=` or `:`) declares a constant
/// (`const val`, `static let`, `const`) whose name is exactly `name`.
fn names_constant(head: &str, name: &str) -> bool {
    let words: Vec<&str> = head.split_whitespace().collect();
    let constant = words.contains(&"const") || words.windows(2).any(|w| w == ["static", "let"]);
    constant && words.last() == Some(&name)
}

/// Whether a line is an entry of a map keyed by type name: `naive: 'Naive'`
/// or `naive: [` in TypeScript, `"naive": "Naive"` in Swift, `"naive" to "Naive"` in
/// Kotlin.
fn map_key(line: &str, name: &str) -> bool {
    let t = line.trim_start();
    let swift = format!("\"{name}\"");
    t.strip_prefix(name)
        .or_else(|| t.strip_prefix(&swift))
        .and_then(|rest| rest.trim_start().strip_prefix(':'))
        .is_some_and(|rest| matches!(rest.trim_start().chars().next(), Some('\'' | '"' | '[')))
        || line.match_indices(&format!("{swift}:")).next().is_some()
        || line.match_indices(&format!("{swift} to ")).next().is_some()
}

/// The type names a UI file branches on. A map keyed by type names counts
/// only when at least two of its keys are type names, so that a map of
/// something else with one key that happens to be a type name (`http` for
/// an error kind) does not.
fn branched_types(text: &str, names: &BTreeSet<String>) -> BTreeSet<String> {
    let mut branched = BTreeSet::new();
    let mut keyed = BTreeSet::new();
    for line in text.lines() {
        for name in names {
            if branches_on(line, name) {
                branched.insert(name.clone());
            }
            if map_key(line, name) {
                keyed.insert(name.clone());
            }
        }
    }
    if keyed.len() >= 2 {
        branched.extend(keyed);
    }
    branched
}

#[test]
fn ui_files_branching_on_types_say_why() {
    let root = repo_root();
    let registry = rivulet_cli::registry();
    let names: BTreeSet<String> = [ComponentKind::Outbound, ComponentKind::Endpoint]
        .into_iter()
        .flat_map(|k| registry.type_names(k))
        .map(str::to_owned)
        .collect();
    let listed: BTreeSet<String> = UI_BRANCHES.iter().map(|(p, _)| (*p).to_owned()).collect();
    let mut problems = Vec::new();
    let mut found = BTreeSet::new();
    for file in ui_sources(&root) {
        let text = fs::read_to_string(root.join(&file))
            .unwrap_or_else(|e| panic!("cannot read {}: {e}", file.display()));
        let types = branched_types(&text, &names);
        if types.is_empty() {
            continue;
        }
        let path = file.to_string_lossy().replace('\\', "/");
        if !listed.contains(&path) {
            problems.push(format!(
                "{path} branches on the types {}; derive it from the schema's role or title, or add the file to UI_BRANCHES with the reason",
                types.iter().map(|t| format!("`{t}`")).collect::<Vec<_>>().join(", ")
            ));
        }
        found.insert(path);
    }
    for path in listed.difference(&found) {
        problems.push(format!(
            "UI_BRANCHES lists `{path}`, which no longer branches on a component type; remove it"
        ));
    }
    report(problems, "type-specific code in the panel and the apps");
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn ui_branch_detection_behaves() {
    let names = set(&["naive", "snell", "selector", "direct", "http"]);
    let has = |text: &str| branched_types(text, &names);
    assert_eq!(has("if (o.type === 'selector') {"), set(&["selector"]));
    assert_eq!(has("if types[o.tag] == \"direct\" {"), set(&["direct"]));
    assert_eq!(has("{ type: 'naive', tag }"), set(&["naive"]));
    assert_eq!(has("out.type = 'snell';"), set(&["snell"]));
    assert_eq!(has("{ value: 'naive', label: 'Naive' },"), set(&["naive"]));
    assert_eq!(
        has("const L = {\n  naive: 'Naive',\n  snell: 'Snell',\n};"),
        set(&["naive", "snell"])
    );
    assert_eq!(
        has("[\"naive\": \"Naive\", \"direct\": \"直连\"][t]"),
        set(&["direct", "naive"])
    );
    assert_eq!(
        has("mapOf(\"naive\" to \"Naive\", \"snell\" to \"Snell\")"),
        set(&["naive", "snell"])
    );
    assert_eq!(has("    const val SNELL = \"snell\""), set(&["snell"]));
    assert_eq!(
        has("    public static let naive = \"naive\""),
        set(&["naive"])
    );
    // Not branches: one key that is a type name, a page name, example JSON,
    // a mode compared without any mention of a type, a constant named
    // something else, or a field that ends in a type name.
    assert!(has("const val DEFAULT_GROUP = \"selector\"").is_empty());
    assert!(has("val viaHttp = \"http\"").is_empty());
    assert!(has("o.http = \"http\"").is_empty());
    assert!(has("private var direct = \"direct\"").is_empty());
    assert!(has("const E = {\n  http: 'HTTP 出错',\n  tls: 'TLS',\n};").is_empty());
    assert!(has("router.page === 'tailscale'").is_empty());
    assert!(has("\"value\": { \"type\": \"naive\" }").is_empty());
    assert!(has("if (mode === 'direct') {").is_empty());
}

#[test]
fn mentions_are_whole_words() {
    assert!(mentions("用 `http`。", "http"));
    assert!(!mentions("httpupgrade", "http"));
    assert!(mentions("（simple-obfs）", "simple-obfs"));
}
