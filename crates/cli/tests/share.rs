//! `rivulet share` as a person and as an app use it.
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Output, Stdio},
};

const CONFIG: &str = "{\n  // 注释\n  \"nodes\": []\n}\n";

fn rivulet(args: &[&str], input: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_rivulet"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn json(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn an_app_seals_and_opens() {
    let sealed = json(&rivulet(
        &["share", "seal", "--json", "--name", "日常", "-"],
        CONFIG,
    ));
    let open = |passphrase: &Value| {
        let input = json!({ "text": sealed["text"], "passphrase": passphrase });
        rivulet(&["share", "open", "--json", "-"], &input.to_string())
    };
    let opened = open(&sealed["passphrase"]);
    assert!(opened.status.success());
    assert_eq!(json(&opened), json!({ "name": "日常", "text": CONFIG }));
    let refused = open(&json!("nope"));
    assert!(!refused.status.success() && refused.stdout.is_empty());
    let failure: Value = serde_json::from_slice(&refused.stderr).unwrap();
    assert_eq!(failure["error"]["data"]["unopened"], "passphrase");
}

#[test]
fn a_person_tells_the_passphrase_apart_from_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("work.jsonc");
    std::fs::write(&file, CONFIG).unwrap();
    let sealed = rivulet(&["share", "seal", file.to_str().unwrap()], "");
    let told = String::from_utf8(sealed.stderr).unwrap();
    let passphrase = told.trim().rsplit(' ').next().unwrap();
    assert!(!String::from_utf8_lossy(&sealed.stdout).contains(passphrase));
    let sent = dir.path().join("work.rivulet");
    std::fs::write(&sent, &sealed.stdout).unwrap();
    let opened = rivulet(
        &["share", "open", sent.to_str().unwrap()],
        &format!("{passphrase}\n"),
    );
    assert_eq!(String::from_utf8(opened.stdout).unwrap(), CONFIG);
}

/// Nothing is shown on the network here, so nothing leaves this machine.
#[test]
fn an_app_talks_to_nearby_in_lines() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_rivulet"))
        .args(["share", "nearby", "--name", "Desk"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    writeln!(
        input,
        "{}",
        json!({ "do": "send", "to": "nobody", "name": "a", "text": "{}" })
    )
    .unwrap();
    let mut line = String::new();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    output.read_line(&mut line).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&line).unwrap(),
        json!({ "event": "failed", "why": "unreachable" })
    );
    drop(input);
    assert!(child.wait().unwrap().success());
}
