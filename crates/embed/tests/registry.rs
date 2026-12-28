//! With its default features the library accepts the same component types
//! as the `rivulet` command, so a configuration that runs on one runs on
//! the other.
use rivulet_core::component::ComponentKind;

#[test]
fn offers_what_the_command_offers() {
    let (embedded, command) = (rivulet_embed::registry(), rivulet_cli::registry());
    for kind in [
        ComponentKind::Inbound,
        ComponentKind::Outbound,
        ComponentKind::Endpoint,
        ComponentKind::DnsServer,
    ] {
        assert_eq!(
            embedded.type_names(kind),
            command.type_names(kind),
            "{kind:?}: add the protocol to rivulet_embed::registry() behind a feature"
        );
    }
}

#[test]
fn config_import_without_started_engine() {
    let result = rivulet_embed::config_import(
        serde_json::json!({"text": "rules: ['MATCH,DIRECT']"}).to_string(),
    )
    .unwrap();
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(result["fragment"]["final"], "direct");
    assert_eq!(result["report"]["items"][0]["location"], "/rules/0");
}

fn first_profile(text: &str) -> serde_json::Value {
    let json = rivulet_embed::first_profile(serde_json::json!({"text":text}).to_string()).unwrap();
    serde_json::from_str(&json).unwrap()
}

#[test]
fn first_profile_preserves_native_examples_before_startup() {
    let examples = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap())
        .join("../../examples");
    let mut count = 0;
    for entry in std::fs::read_dir(examples).unwrap() {
        let file = entry.unwrap().path();
        if file.extension().is_none_or(|ext| ext != "jsonc") {
            continue;
        }
        let text = std::fs::read_to_string(file).unwrap();
        let result = first_profile(&text);
        assert_eq!(result["config_text"], text);
        assert_eq!(result["preview"]["format"], "rivulet");
        assert_eq!(result["nodes_only"], false);
        count += 1;
    }
    assert!(count >= 8);
}

#[test]
fn first_profile_distinguishes_complete_profiles_from_lists() {
    let proxies = "proxies: [{name: 节点选择, type: http, server: host.example, port: 8080}]";
    let clash = first_profile(&format!("{proxies}\nrules: ['MATCH,节点选择']"));
    assert_eq!(clash["nodes_only"], false);
    assert_eq!(clash["preview"]["fragment"]["final"], "节点选择");
    let sing = first_profile(
        r#"{"outbounds":[{"type":"http","server":"host.example","server_port":8080,"tag":"A"}],"route":{"final":"A"}}"#,
    );
    assert_eq!(sing["nodes_only"], false);
    assert_eq!(sing["preview"]["fragment"]["final"], "A");
    let surge = first_profile("[Rule]\nFINAL,DIRECT");
    assert_eq!(surge["preview"]["format"], "surge");
    assert_eq!(surge["nodes_only"], false);
    for input in [
        proxies,
        "http://host.example:8080#节点选择",
        r#"{"outbounds":[{"type":"http","server":"host.example","server_port":8080,"tag":"节点选择"}]}"#,
    ] {
        let result = first_profile(input);
        assert_eq!(result["nodes_only"], true);
        let source: serde_json::Value =
            serde_json::from_str(result["config_text"].as_str().unwrap()).unwrap();
        assert_eq!(source["groups"][0]["members"][0], "节点选择");
        assert_eq!(source["groups"][0]["name"], source["final"]);
        assert_ne!(source["final"], "节点选择");
    }
    let mixed = first_profile(
        "http://user:fixture-password@host.example:8080#direct\nunknown://fixture-token@host.example",
    );
    assert_eq!(
        mixed["preview"]["report"]["items"][0]["location"],
        "/nodes/1"
    );
    assert!(!mixed["preview"]["report"].to_string().contains("fixture-"));
    assert_eq!(
        mixed["preview"]["fragment"]["nodes"][0]["password"],
        "fixture-password"
    );
}

#[test]
fn first_profile_rejects_bad_profiles_instead_of_silently_discarding_routes() {
    for input in [
        r#"{"nodes":[],"rules":[],"final":"fixture-secret"}"#,
        "proxy-providers: {airport: {type: http, url: https://example.org/fixture-secret, interval: 600}}",
        "proxies: []",
        "not a configuration: fixture-secret",
    ] {
        let error = rivulet_embed::first_profile(serde_json::json!({"text":input}).to_string())
            .unwrap_err();
        assert!(!error.to_string().contains("fixture-secret"));
    }
    // The apps have the reason from the error's text.
    let error = rivulet_embed::first_profile(serde_json::json!({"text":""}).to_string());
    let error: serde_json::Value = serde_json::from_str(&error.unwrap_err().to_string()).unwrap();
    assert_eq!(error["reason_code"], "import.empty", "{error}");
    // What the last rule sends to a missing group is blocked, and said to be.
    let blocked = first_profile(
        "proxies: [{name: A, type: http, server: host.example, port: 8080}]\nrules: ['MATCH,missing']",
    );
    assert_eq!(blocked["preview"]["fragment"]["final"], "block");
    let items = blocked["preview"]["report"]["items"].as_array().unwrap();
    assert!(
        items
            .iter()
            .any(|item| item["kind"] == "rule" && item["status"] == "skipped"),
        "{items:?}"
    );
}
