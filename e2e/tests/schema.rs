//! `rivulet config schema` prints the configuration schema the daemon also serves
//! (`config.schema`); every example configuration validates against it,
//! and a configuration naming it in `$schema` still checks.
mod support;
use serde_json::{Value, json};
use std::path::Path;
use support::*;

fn printed() -> Value {
    let out = std::process::Command::new(BIN)
        .args(["config", "schema"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn the_printed_schema_validates_every_example() {
    let schema = printed();
    let validator = jsonschema::validator_for(&schema).unwrap();
    let examples = Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").expect("run by cargo"))
        .join("../examples");
    let mut checked = 0;
    for entry in std::fs::read_dir(&examples).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "jsonc") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let config = rivulet_config::parse_config(&text, &rivulet_cli::registry())
            .unwrap_or_else(|e| panic!("{}: {e:?}", path.display()))
            .value()
            .clone();
        let errors: Vec<String> = validator
            .iter_errors(&config)
            .map(|e| format!("{e} at {}", e.instance_path()))
            .collect();
        assert!(errors.is_empty(), "{}: {errors:#?}", path.display());
        checked += 1;
    }
    assert!(checked >= 3, "only {checked} examples");
    // An invalid configuration does not validate.
    assert!(!validator.is_valid(&json!({"final": "d", "extra": 1})));
}

#[test]
fn the_daemon_serves_the_same_schema_and_ignores_the_field() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.json");
    let config = json!({
        "$schema": "./config.schema.json",
        "nodes": [{"type": "direct", "name": "d"}],
        "final": "d",
    });
    std::fs::write(&file, config.to_string()).unwrap();
    let out = std::process::Command::new(BIN)
        .args(["config", "check"])
        .arg(&file)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let daemon = Daemon::start(&config);
    assert_eq!(daemon.rpc("config.schema", json!({})), printed());
}
