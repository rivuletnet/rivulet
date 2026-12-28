//! A script should only have to inspect the exit status to choose its stream.
use std::process::Command;
#[test]
fn usage_local_and_configuration_failures() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("bad.jsonc");
    let check = |args: &[&str], status, code| {
        let output = Command::new(env!("CARGO_BIN_EXE_rivulet"))
            .arg("--state-dir")
            .arg(dir.path())
            .args(args)
            .arg("--json")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(status));
        assert!(output.stdout.is_empty());
        let error =
            serde_json::from_slice::<serde_json::Value>(&output.stderr).unwrap()["error"].clone();
        assert_eq!(error["code"], serde_json::json!(code));
        error
    };
    check(&["config", "typo"], 2, -32602);
    let args = ["config", "check", file.to_str().unwrap()];
    assert!(check(&args, 1, -32000).get("reason_code").is_none());
    std::fs::write(&file, r#"{"nodse":[]}"#).unwrap();
    let error = check(&args, 1, -32002);
    assert_eq!(error["reason_code"], "rpc.invalid_config");
    assert_eq!(error["data"]["diagnostics"][0]["path"], "/nodse");
}
