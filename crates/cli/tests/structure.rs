//! Conversion goldens deliberately keep the original JSONC, including its comments.
use rivulet_config::{
    ComponentSettings, parse_config, parse_config_with_device, structure::convert,
};
use serde_json::{Value, json};
use std::path::Path;

#[test]
fn converts_repository_profiles_without_exporting_device_settings() {
    let root =
        Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").expect("run by cargo")).join("../..");
    let registry = rivulet_cli::registry();
    for file in [
        "examples/minimal.jsonc",
        "examples/selector.jsonc",
        "examples/daily.jsonc",
        "crates/cli/tests/fixtures/every-object.jsonc",
        "crates/cli/tests/fixtures/managed.jsonc",
        "apps/android/e2e/tailscale.jsonc",
        "apps/android/e2e/app.jsonc",
        "apps/android/e2e/proxy.jsonc",
        "apps/macos/Tests/e2e-kernel.jsonc",
    ] {
        let original =
            std::fs::read_to_string(root.join("crates/cli/tests/fixtures/legacy").join(file))
                .unwrap();
        let expected_root = if file.starts_with("examples/") {
            root.join("crates/cli/tests/fixtures/converted")
        } else {
            root.clone()
        };
        let shared = std::fs::read_to_string(expected_root.join(file)).unwrap();
        let path = Path::new(file);
        let device_file = if file.contains("/fixtures/") {
            path.parent()
                .unwrap()
                .join("device-fixtures")
                .join(path.file_name().unwrap())
        } else {
            path.with_extension("device.json")
        };
        let device = match std::fs::read_to_string(expected_root.join(device_file)) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => "{}".to_owned(),
            Err(e) => panic!("{e}"),
        };
        let split = convert(&original, &registry).unwrap_or_else(|e| panic!("{file}: {e:?}"));
        let profile = parse_config_with_device(&shared, &device, &registry)
            .unwrap_or_else(|e| panic!("{file}: {e:?}"));
        let mut expected = profile.value().clone();
        if file.starts_with("examples/") {
            for group in expected
                .get_mut("groups")
                .and_then(Value::as_array_mut)
                .into_iter()
                .flatten()
            {
                assert!(group.get("default").is_none(), "{file}");
                group["default"] = group["members"][0].clone();
            }
        }
        assert_eq!(split.config, expected, "{file}");
        assert_eq!(
            rivulet_config::structure::document(&split.config_text).unwrap(),
            split.config,
            "{file}"
        );
        assert_eq!(&split.device, profile.device(), "{file}");
        if file.ends_with("/daily.jsonc") {
            assert_eq!(
                profile.execution_value()["route"]["rules"][2]["outbound"],
                "udp"
            );
            assert_eq!(
                profile.execution_value()["endpoints"][0]["hostname"],
                "rivulet"
            );
            assert_eq!(profile.device()["proxy"]["port"], 7890);
        }
    }
}

#[test]
fn device_identity_can_be_missing_but_invalid_peer_settings_still_fail() {
    let registry = rivulet_cli::registry();
    let mut config = json!({"endpoints":[{"name":"work","type":"wireguard","peers":[{
        "public_key":"HIgo9xNzJMWLKASShiTqIybxZ0U3wGLiUeJ1PKf8ykw=", "allowed_ips":["10.0.0.0/24"]
    }]}],"final":"work"});
    let c = parse_config(&config.to_string(), &registry).unwrap();
    let endpoint = c
        .components()
        .iter()
        .find(|(id, _)| id.tag.as_str() == "work")
        .unwrap()
        .1;
    assert!(
        matches!(&endpoint.settings,ComponentSettings::Unavailable(fields) if fields==&["private_key","address"])
    );
    config["endpoints"][0]["peers"][0]["allowed_ips"][0] = json!("not a prefix");
    assert!(parse_config(&config.to_string(), &registry).is_err());
}

#[test]
fn source_positions_use_the_portable_jsonc() {
    let registry = rivulet_cli::registry();
    let invalid = r#"{
  "nodes": [
    {"name":"x","type":"snell","server":"[2001:db8::1]","version":6,"psk":"example-password"}
  ],
  "final":"x"
}"#;
    let errors = parse_config(invalid, &registry).unwrap_err();
    assert!(
        errors
            .iter()
            .any(|e| e.path == "/nodes/0/server" && e.line == 3 && e.message.contains("port"))
    );
    let old = parse_config(r#"{"route":{"final":"direct"}}"#, &registry).unwrap_err();
    assert!(
        old.iter()
            .any(|e| e.path == "/route" && e.message.contains("rivulet config convert"))
    );
    // Names other clients use are answered with the one to write.
    let foreign = r#"{
  "nodes": [{"tag":"x","type":"vless","server":"a.example","server_port":443,"uuid":"u","reality":{}}],
  "groups": [{"name":"g","outbounds":["x"]}],
  "rules": [{"domain":["a.example"],"outbound":"g"}],
  "outbounds": [],
  "inbounds": [],
  "final":"g"
}"#;
    let errors = parse_config(foreign, &registry).unwrap_err();
    for (path, instead) in [
        ("/nodes/0/tag", "write `name`"),
        ("/nodes/0/server_port", "host:port"),
        ("/nodes/0/reality", "inside `tls`"),
        ("/groups/0/outbounds", "write `members`"),
        ("/rules/0/outbound", "write `to`"),
        ("/outbounds", "nodes in `nodes`"),
        ("/inbounds", "rivulet device set"),
    ] {
        assert!(
            errors
                .iter()
                .any(|e| e.path == path && e.message.contains(instead)),
            "{path}: {errors:?}"
        );
    }
    // How to convert a whole file is said once.
    let converts = errors
        .iter()
        .filter(|e| e.message.contains("rivulet config import"));
    assert_eq!(converts.count(), 1, "{errors:?}");
    let mut node: Value = serde_json::from_str(invalid).unwrap();
    node["nodes"][0]["server"] = json!("[2001:db8::1]:443");
    let c = parse_config(&node.to_string(), &registry).unwrap();
    assert_eq!(c.execution_value()["outbounds"][0]["server"], "2001:db8::1");
    assert_eq!(c.value(), &node);
}

#[test]
fn commented_conversion_preserves_shared_text_and_reports_local_notes() {
    let split = convert(
        include_str!("fixtures/legacy/commented.jsonc"),
        &rivulet_cli::registry(),
    )
    .unwrap();
    assert_eq!(
        split.config_text,
        include_str!("fixtures/commented-profile.jsonc")
    );
    assert_eq!(
        rivulet_config::structure::document(&split.config_text).unwrap(),
        split.config
    );
    let notes: Vec<_> = split
        .report
        .items
        .iter()
        .filter(|item| item.kind == rivulet_config::structure::DEVICE_COMMENT)
        .map(|item| (item.location.as_str(), item.reason.as_str()))
        .collect();
    assert_eq!(
        notes,
        [
            ("/control", "// Access to the local controller."),
            ("/endpoints/0/auth_key", "// Device registration."),
            ("/endpoints/0/auth_key", "/* local secret */"),
            ("/endpoints/0/auth_key", "// Rotate on reinstall."),
        ]
    );
}

#[test]
fn offline_conversion_separates_profile_report_and_json() {
    let fixture = Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").expect("run by cargo"))
        .join("tests/fixtures/legacy/commented.jsonc");
    let expected = include_str!("fixtures/commented-profile.jsonc");
    let run = |args: &[&str]| {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_rivulet"))
            .args(["config", "convert"])
            .arg(&fixture)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        output
    };
    let plain = run(&[]);
    assert_eq!(plain.stdout, expected.as_bytes());
    assert!(
        String::from_utf8(plain.stderr)
            .unwrap()
            .contains("device_comment /endpoints/0/auth_key: // Device registration.")
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("portable.jsonc");
    let saved = run(&["--output", path.to_str().unwrap()]);
    assert!(saved.stdout.is_empty());
    assert_eq!(std::fs::read_to_string(path).unwrap(), expected);
    let machine = run(&["--json"]);
    assert!(machine.stderr.is_empty());
    let fields: Value = serde_json::from_slice(&machine.stdout).unwrap();
    assert_eq!(fields.as_object().unwrap().len(), 4);
    assert_eq!(fields["config_text"], expected);
    assert_eq!(
        fields["config"],
        rivulet_config::structure::document(expected).unwrap()
    );
    assert_eq!(
        fields["device"]["endpoints"]["mesh"]["auth_key"],
        "example-device-key"
    );
    assert!(
        fields["report"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["kind"] == "device_comment")
    );
}

#[test]
fn disabled_listeners_keep_their_settings_but_have_no_runtime_resources() {
    let registry = rivulet_cli::registry();
    let parse = |device: Value| {
        parse_config_with_device(r#"{"final":"direct"}"#, &device.to_string(), &registry)
    };
    let device = json!({
        "proxy":{"enabled":false,"name":"local","port":7890},
        "control":{"http":{"enabled":false,"listen":"::","listen_port":9091,
            "tls":{"certificate_path":"absent.pem","key_path":"absent.key"}}},
        "inbounds":[{"name":"local","type":"http","listen":"127.0.0.1","listen_port":7890}]
    });
    let config = parse(device.clone()).unwrap();
    assert_eq!(config.device(), &device);
    assert!(config.control().http.is_none());
    assert!(config.control_files().is_empty());
    let absent = parse(json!({"inbounds":device["inbounds"]})).unwrap();
    assert!(rivulet_config::diff(&config, &absent).is_empty());
    for (enabled, port) in [
        (json!(false), None),
        (json!(false), Some(65536)),
        (json!("false"), Some(1)),
    ] {
        let mut proxy = json!({"enabled":enabled});
        let mut http = proxy.clone();
        if let Some(port) = port {
            proxy["port"] = json!(port);
            http["listen_port"] = json!(port);
        }
        assert!(parse(json!({"proxy":proxy})).is_err());
        assert!(parse(json!({"control":{"http":http}})).is_err());
    }
}
