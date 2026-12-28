//! Every read-only command's default output fits a terminal of 100 columns on
//! sample data, and is whole when a program reads it.
//!
//! A fake control server answers each request with a recorded reply: first
//! from `tests/fixtures/replies/`, then from the apps' samples in
//! `apps/fixtures/insight-vm/` and `apps/fixtures/insight-statistics/`.
//! Requests that differ by a parameter (the flow scope, the grouping, the
//! resolution) read `<method>.<value>.json`. No kernel runs.
//!
//! The output is the same on Windows, whose control pipe this server does
//! not speak.
#![cfg(unix)]

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};
use unicode_width::UnicodeWidthStr;

const WIDTH: u16 = 100;

/// The commands run, each as its words after `rivulet`. Every leaf command
/// is here or in [`NOT_RUN`].
const RUNS: &[&str] = &[
    "status",
    "status --all",
    "update",
    "update --download",
    "update --automatic off",
    "why apple.com",
    "why github.com:22 --transport udp",
    "config show",
    "config facts",
    "config history",
    "managed status",
    "overlays list",
    "changes list",
    "mode",
    "groups list",
    "nodes list",
    "nodes show vm-naive",
    "flows list",
    "flows list --timing",
    "flows list --transfer",
    "flows closed",
    "flows closed --timing",
    "flows closed --transfer",
    "flows rejected",
    "flows show 2445",
    "flows count",
    "flows count --by target",
    "networks list",
    "networks conclusions",
    "insight status",
    "insight problems",
    "insight problems 12",
    "insight sites",
    "insight sites youtube.com",
    "insight targets",
    "insight targets wikipedia.org",
    "insight origins",
    "insight outbounds",
    "insight outbounds vm-naive",
    "insight networks",
    "insight timeline",
    "insight review",
    "insight incidents",
    "insight traffic",
    "insight traffic --since 24h",
    "rules list",
    "why -v apple.com",
    "rule-sets list",
    "rule-sets match apple.com",
    "subscriptions list",
    "tailscale status",
    "device show",
    "capture status",
    "standby status",
    "profiles list",
    "devices list",
    "follow status",
];

/// Runs that only have to succeed: the stage and transfer columns together
/// and `--wide` ask for more than fits, `licenses` preserves the original
/// notices, and `logs` keeps each entry on one line so grep finds whole entries.
const WIDE_RUNS: &[&str] = &[
    "licenses",
    "logs",
    "flows list --timing --transfer",
    "flows closed --wide",
    "networks list --wide",
    "networks conclusions --wide",
];

/// Runs `command` with its standard output on a terminal `width` columns
/// wide, and returns what it wrote there as well as its exit.
fn on_terminal(command: &mut Command, width: u16) -> std::process::Output {
    use rustix::{fs::OFlags, pty, termios};
    let ours = pty::openpt(pty::OpenptFlags::RDWR | pty::OpenptFlags::NOCTTY).unwrap();
    pty::grantpt(&ours).unwrap();
    pty::unlockpt(&ours).unwrap();
    let name = pty::ptsname(&ours, Vec::new()).unwrap();
    let theirs = rustix::fs::open(
        &name,
        OFlags::RDWR | OFlags::NOCTTY,
        rustix::fs::Mode::empty(),
    )
    .unwrap();
    termios::tcsetwinsize(
        &theirs,
        termios::Winsize {
            ws_row: 24,
            ws_col: width,
            ws_xpixel: 0,
            ws_ypixel: 0,
        },
    )
    .unwrap();
    // Taken while the command runs: a terminal keeps only some.
    let (text, taken) = std::sync::mpsc::channel();
    let mut child = command
        .stdout(theirs)
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // The command holds the terminal's last end once this one is gone.
    command.stdout(std::process::Stdio::null());
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let mut part = [0; 4096];
        // Ends with an error on Linux when the command is gone.
        while let Ok(n @ 1..) = rustix::io::read(&ours, &mut part) {
            out.extend_from_slice(&part[..n]);
        }
        let _ = text.send(out);
    });
    let mut stderr = Vec::new();
    std::io::Read::read_to_end(&mut child.stderr.take().unwrap(), &mut stderr).unwrap();
    let status = child.wait().unwrap();
    let stdout = taken.recv().unwrap();
    std::process::Output {
        status,
        stdout: String::from_utf8(stdout)
            .unwrap()
            .replace("\r\n", "\n")
            .into(),
        stderr,
    }
}

/// Leaf commands not run here, and why.
const NOT_RUN: &[(&str, &str)] = &[
    ("run", "runs the kernel"),
    ("supervise", "runs the kernel"),
    ("upgrade", "changes the kernel"),
    ("cleanup", "changes the system"),
    ("version", "one line from the build"),
    ("paths", "one path a line"),
    ("service install", "changes the system"),
    ("service uninstall", "changes the system"),
    ("service status", "asks the system's service manager"),
    ("config check", "reads a file and prints its diagnostics"),
    ("config plan", "plans a file; its lines are the plan's"),
    ("config apply", "changes the configuration"),
    ("config edit", "changes the configuration"),
    ("config rollback", "changes the configuration"),
    ("config schema", "prints JSON"),
    ("config import", "writes a configuration"),
    ("config convert", "prints a configuration"),
    ("profiles select", "changes the configuration"),
    ("profiles add", "changes the configuration"),
    ("profiles rename", "changes the configuration"),
    ("profiles rm", "changes the configuration"),
    ("devices pair", "waits for a device"),
    ("devices join", "pairs with a device"),
    ("devices rename", "names a device"),
    ("devices rm", "removes a device"),
    ("devices allow", "lets a device in"),
    ("devices allow-manage", "lets a device in"),
    ("devices disallow", "keeps a device out"),
    ("devices allow-follow", "lets a device follow"),
    ("devices disallow-follow", "stops a device following"),
    ("devices profiles", "asks another device"),
    ("follow start", "changes the configuration"),
    ("follow update", "changes the configuration"),
    ("follow stop", "changes the configuration"),
    ("managed update", "changes the configuration"),
    ("managed takeover", "changes the configuration"),
    ("managed hand-back", "changes the configuration"),
    ("changes undo", "changes the configuration"),
    ("overlays add", "changes the configuration"),
    ("overlays rm", "changes the configuration"),
    ("groups select", "changes a selection"),
    ("nodes test", "sends test traffic"),
    ("flows close", "closes flows"),
    ("networks rename", "names a network"),
    ("networks clear", "clears a conclusion"),
    ("networks bypass-portal", "changes routing"),
    ("insight export", "prints JSON lines"),
    ("insight report", "writes a file"),
    ("rules preview", "reads a file"),
    ("rule-sets update", "downloads rule sets"),
    ("subscriptions update", "downloads a subscription"),
    ("dns query", "sends DNS queries"),
    ("diagnose", "sends test traffic"),
    ("tailscale login", "signs in"),
    ("tailscale ping", "sends test traffic"),
    ("tailscale exit-node", "changes routing"),
    ("tailscale file cp", "sends a file"),
    ("tailscale file get", "receives files"),
    ("device set", "changes the configuration"),
    ("capture set", "changes the system"),
    ("standby on", "changes the kernel"),
    ("standby off", "changes the kernel"),
    ("logs level", "changes the kernel"),
    ("events", "follows the kernel until stopped"),
    ("passwd", "reads a password"),
    ("share seal", "covered by tests/share.rs"),
    ("share open", "covered by tests/share.rs"),
    ("share nearby", "covered by tests/share.rs"),
];

fn root() -> PathBuf {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").expect("run by cargo");
    Path::new(&manifest).join("../..")
}

fn read(name: &str) -> Option<Value> {
    let root = root();
    [
        "crates/cli/tests/fixtures/replies",
        "apps/fixtures/insight-vm",
        "apps/fixtures/insight-statistics",
    ]
    .iter()
    .map(|dir| root.join(dir).join(format!("{name}.json")))
    .find(|path| path.exists())
    .map(|path| serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap())
}

/// The recorded reply to a request, or why there is none.
fn reply(method: &str, params: &Value) -> Result<Value, String> {
    let text = |key: &str, default: &str| {
        params[key]
            .as_str()
            .map_or_else(|| default.to_owned(), str::to_owned)
    };
    match method {
        "stats.get" if params["memory"] == true => {
            let mut stats = read(method).ok_or(method)?;
            stats["memory_estimates"] = json!({
                "process":{"allocator_used":1000000},
                "dns_answers":0, "dns_reverse":0, "fakeip":0, "rule_sets":0,
                "history":0, "flow_records":0, "tailscale":0,
            });
            Ok(stats)
        }
        #[cfg(target_os = "linux")]
        "daemon.update" if params["binary"] == read("update.download").unwrap()["path"] => {
            Ok(json!({"installed": "/test/rivulet", "restart": params["restart"]}))
        }
        "flows.list" => {
            let name = format!("flows.list.{}", text("scope", "active"));
            let mut list = read(&name).ok_or(name)?;
            // The filters the commands use, and the page.
            let filter = &params["filter"];
            let flows = list["flows"].as_array_mut().unwrap();
            if let Some(id) = filter["id"].as_u64() {
                flows.retain(|f| f["id"] == id);
            }
            if let Some(site) = filter["service"].as_str() {
                flows.retain(|f| f["service"] == site || f["registrable_domain"] == site);
            }
            let total = flows.len();
            flows.truncate(params["limit"].as_u64().unwrap_or(100) as usize);
            list["total"] = json!(total);
            Ok(list)
        }
        "flows.groups" => {
            let name = format!("flows.groups.{}", text("by", "origin"));
            read(&name).ok_or(name)
        }
        "conclusions.list" => {
            // Record-only conclusions only with `all`, as the kernel does.
            let mut list = read("conclusions.list").ok_or("conclusions.list")?;
            if params["all"] != json!(true) {
                list.as_array_mut()
                    .unwrap()
                    .retain(|c| c["level"] != "record_only");
            }
            Ok(list)
        }
        "traffic.history" => {
            let name = format!("traffic.history.{}", text("resolution", "second"));
            read(&name).ok_or(name)
        }
        "insight.targets" if params.get("target").is_some_and(|t| !t.is_null()) => {
            let all = read("insight.targets.outbounds").ok_or("insight.targets.outbounds")?;
            let key = params["target"]["key"].as_str().unwrap_or_default();
            all.get(key)
                .or_else(|| all.as_object().and_then(|m| m.values().next()))
                .cloned()
                .ok_or_else(|| "insight.targets.outbounds is empty".into())
        }
        _ => read(method).ok_or_else(|| method.to_owned()),
    }
}

/// Serves recorded replies on `socket` until the test ends, recording the
/// requests no reply was recorded for. `plant` changes each reply first.
fn serve(
    socket: &Path,
    plant: fn(&mut Value),
) -> std::sync::Arc<std::sync::Mutex<BTreeSet<String>>> {
    let missing = std::sync::Arc::new(std::sync::Mutex::new(BTreeSet::new()));
    let listener = UnixListener::bind(socket).unwrap();
    let seen = missing.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { break };
            let seen = seen.clone();
            std::thread::spawn(move || {
                let mut write = stream.try_clone().unwrap();
                for line in BufReader::new(stream).lines() {
                    let Ok(line) = line else { break };
                    let request: Value = serde_json::from_str(&line).unwrap();
                    let method = request["method"].as_str().unwrap_or_default();
                    let answer = match reply(method, &request["params"]) {
                        Ok(mut result) => {
                            plant(&mut result);
                            if method == "config.get" {
                                // Sent in pages of its text; one is enough here.
                                result = json!({"generation": result["generation"],
                                    "revision": "", "text": result.to_string()});
                            }
                            json!({"jsonrpc": "2.0", "id": request["id"], "result": result})
                        }
                        Err(name) => {
                            seen.lock().unwrap().insert(name);
                            json!({"jsonrpc": "2.0", "id": request["id"],
                                "error": {"code": -32601, "message": "not recorded"}})
                        }
                    };
                    let mut bytes = serde_json::to_vec(&answer).unwrap();
                    bytes.push(b'\n');
                    if write.write_all(&bytes).is_err() {
                        break;
                    }
                }
            });
        }
    });
    missing
}

#[test]
fn large_lists_retry_the_same_page_and_print_one_result() {
    for action in ["list", "closed", "rejected", "logs"] {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("control");
        let listener = UnixListener::bind(&socket).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            for line in BufReader::new(stream.try_clone().unwrap()).lines() {
                let request: Value = serde_json::from_str(&line.unwrap()).unwrap();
                let p = &request["params"];
                let n = p["limit"].as_u64().unwrap();
                let mut reply = json!({"jsonrpc":"2.0", "id":request["id"]});
                if n > 200 {
                    reply["error"] = json!({"code":-32005,"message":"Message too large"});
                } else if action == "logs" {
                    let to = p["before_seq"].as_u64().unwrap_or(1200);
                    let entries: Vec<_> = (to - n..to).map(|seq| json!({"seq":seq})).collect();
                    reply["result"] = json!({"entries":entries,"level":"info","capacity":1200});
                } else {
                    let from = p["offset"].as_u64().unwrap();
                    let flows: Vec<_> = (from..from + n).map(|id| json!({"id":id})).collect();
                    reply["result"] = json!({"flows":flows,"total":1200,"extra":from});
                }
                writeln!(stream, "{reply}").unwrap();
            }
        });
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_rivulet"));
        cmd.arg("--socket").arg(&socket).arg("--json");
        if action == "logs" {
            cmd.args(["logs", "--lines", "1000"]);
        } else {
            cmd.args(["flows", action, "--offset", "15", "--limit", "1000"]);
        }
        let output = cmd.output().unwrap();
        server.join().unwrap();
        assert!(output.status.success(), "{output:?}");
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        let (rows, key, start) = if action == "logs" {
            (&result["entries"], "seq", 200)
        } else {
            assert_eq!(result["extra"], 15);
            assert_eq!(result["total"], 1200);
            (&result["flows"], "id", 15)
        };
        assert_eq!(rows.as_array().unwrap().len(), 1000);
        for (i, row) in rows.as_array().unwrap().iter().enumerate() {
            assert_eq!(row[key], start + i);
        }
    }
}

fn leaves(command: &clap::Command, path: &str, out: &mut Vec<String>) {
    let subs: Vec<_> = command
        .get_subcommands()
        .filter(|s| s.get_name() != "help")
        .collect();
    // A group that also runs on its own (`logs`, `mode`) counts as a leaf.
    if (subs.is_empty() || !command.is_subcommand_required_set()) && !path.is_empty() {
        out.push(path.to_owned());
    }
    for sub in subs {
        let name = if path.is_empty() {
            sub.get_name().to_owned()
        } else {
            format!("{path} {}", sub.get_name())
        };
        leaves(sub, &name, out);
    }
}

#[test]
fn every_leaf_command_is_run_or_has_a_reason() {
    let mut all = Vec::new();
    leaves(&rivulet_cli::command(), "", &mut all);
    let listed: BTreeSet<String> = RUNS
        .iter()
        .chain(WIDE_RUNS)
        .map(|run| {
            let words: Vec<&str> = run.split(' ').collect();
            // The command is the words before the first argument.
            let mut command = rivulet_cli::command();
            let mut path = Vec::new();
            for word in words {
                match command.find_subcommand(word) {
                    Some(sub) => {
                        command = sub.clone();
                        path.push(word);
                    }
                    None => break,
                }
            }
            path.join(" ")
        })
        .chain(NOT_RUN.iter().map(|(c, _)| (*c).to_owned()))
        .collect();
    let unlisted: Vec<_> = all.iter().filter(|c| !listed.contains(*c)).collect();
    assert!(unlisted.is_empty(), "neither run nor exempt: {unlisted:?}");
    let stale: Vec<_> = listed.iter().filter(|c| !all.contains(c)).collect();
    assert!(stale.is_empty(), "not commands: {stale:?}");
}

#[test]
fn read_only_commands_fit_100_columns() {
    let dir = tempfile::Builder::new()
        .prefix("rv")
        .tempdir_in("/tmp")
        .unwrap();
    let socket = dir.path().join("s");
    let missing = serve(&socket, |_| {});
    let mut problems = Vec::new();
    for (run, narrow) in RUNS
        .iter()
        .map(|r| (r, true))
        .chain(WIDE_RUNS.iter().map(|r| (r, false)))
    {
        let mut command = Command::new(env!("CARGO_BIN_EXE_rivulet"));
        command
            .arg("--socket")
            .arg(&socket)
            .args(run.split(' '))
            .env("TZ", "UTC")
            .env("NO_COLOR", "1");
        let output = on_terminal(&mut command, WIDTH);
        let stdout = String::from_utf8(output.stdout).unwrap();
        if !output.status.success() {
            problems.push(format!(
                "rivulet {run} failed: {}{}",
                String::from_utf8_lossy(&output.stderr),
                stdout
            ));
            continue;
        }
        if matches!(*run, "status" | "status --all") {
            assert_eq!(stdout.contains("allocator in use "), *run == "status --all");
            assert!(!stdout.contains("allocator unused"));
        }
        if stdout.trim().is_empty() {
            problems.push(format!("rivulet {run} printed nothing"));
        }
        for line in stdout.lines().filter(|_| narrow) {
            if line.width() > usize::from(WIDTH) {
                problems.push(format!("rivulet {run}: {} columns: {line}", line.width()));
            }
        }
        if std::env::var_os("RIVULET_SHOW_OUTPUTS").is_some() {
            println!("$ rivulet {run}\n{stdout}");
        }
    }
    let missing = missing.lock().unwrap();
    assert!(
        missing.is_empty(),
        "no recorded reply for {missing:?}; record one in crates/cli/tests/fixtures/replies"
    );
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[cfg(target_os = "linux")]
#[test]
fn ready_download_is_announced_and_restart_requires_consent() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let socket = dir.path().join("s");
    let missing = serve(&socket, |reply| {
        if reply["phase"] == "available" {
            *reply = read("update.download").unwrap();
        }
    });
    let run = |args: &[&str]| {
        let result = Command::new(env!("CARGO_BIN_EXE_rivulet"))
            .arg("--socket")
            .arg(&socket)
            .args(args)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        String::from_utf8(result.stdout).unwrap()
    };
    for command in ["status", "update"] {
        let output = run(&[command]);
        assert!(
            output.contains("1.2.3") && output.contains("rivulet update --install"),
            "{output}"
        );
    }
    assert!(run(&["update", "--install"]).contains("rivulet update --install --restart"));
    let result = run(&["update", "--install", "--restart", "--json"]);
    let value: Value = serde_json::from_str(&result).unwrap();
    assert_eq!(value["restart"], true);
    assert_eq!(value["restart_required"], false);
    assert!(missing.lock().unwrap().is_empty());
}

/// `--json` prints the result alone, wherever it is given; a failure leaves
/// standard output empty and says why on standard error.
#[test]
fn json_is_the_result_and_failures_go_to_standard_error() {
    let dir = tempfile::Builder::new()
        .prefix("rv")
        .tempdir_in("/tmp")
        .unwrap();
    let socket = dir.path().join("s");
    let _missing = serve(&socket, |_| {});
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_rivulet"))
            .args(args)
            .arg("--socket")
            .arg(&socket)
            .output()
            .unwrap()
    };
    let out = run(&["update", "--download", "--json"]);
    assert!(out.status.success(), "{out:?}");
    let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(reply, read("update.download").unwrap());
    let expected = read("rule_set.list").unwrap();
    for args in [
        &["rule-sets", "list", "--json"][..],
        &["--json", "rule-sets", "list"],
    ] {
        let out = run(args);
        assert!(out.status.success(), "{out:?}");
        let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(reply, expected);
    }
    // One the server refuses, and one this command finds out by itself.
    for (args, message) in [
        (
            &["dns", "query", "example.com", "--json"][..],
            "not recorded",
        ),
        (&["flows", "show", "999999", "--json"], "no flow 999999"),
    ] {
        let out = run(args);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(out.stdout.is_empty(), "{out:?}");
        let reply: Value = serde_json::from_slice(&out.stderr).unwrap();
        let text = reply["error"]["message"].as_str().unwrap();
        assert!(text.contains(message), "{reply}");
    }
}

/// What may be over, but is not known to be, lasted until it was last seen:
/// the time since then is not counted.
#[test]
fn a_running_problem_lasts_until_it_was_last_seen() {
    let dir = tempfile::Builder::new()
        .prefix("rv")
        .tempdir_in("/tmp")
        .unwrap();
    let socket = dir.path().join("s");
    let _missing = serve(&socket, |_| {});
    let reply = read("insight.problems").unwrap();
    let running = &reply["problems"][0];
    let ms = |value: &Value| value.as_u64().unwrap();
    let lasted = ms(&running["last_ms"]) - ms(&running["started_ms"]);
    let since = ms(&reply["at_ms"]) - ms(&running["started_ms"]);
    assert!(running["ended_ms"].is_null() && since > lasted + 60_000);
    let out = Command::new(env!("CARGO_BIN_EXE_rivulet"))
        .args(["insight", "problems", "--socket"])
        .arg(&socket)
        .output()
        .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    let expected = format!("{}m, still", lasted / 60_000);
    assert!(text.contains(&expected), "{expected} in {text}");
}

/// Makes every name longer than any terminal, ending in `the-end`.
fn lengthen_names(value: &mut Value) {
    match value {
        Value::Object(map) => {
            if let Some(Value::String(to)) = map.get_mut("destination") {
                *to = format!("{}the-end:443", "long-name.".repeat(30));
            }
            map.values_mut().for_each(lengthen_names);
        }
        Value::Array(items) => items.iter_mut().for_each(lengthen_names),
        _ => {}
    }
}

#[test]
fn tables_are_cut_only_to_the_terminal() {
    let dir = tempfile::Builder::new()
        .prefix("rv")
        .tempdir_in("/tmp")
        .unwrap();
    let socket = dir.path().join("s");
    let _missing = serve(&socket, lengthen_names);
    let command = |more: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_rivulet"));
        command.arg("--socket").arg(&socket);
        command.args(["flows", "list"]).args(more);
        command
    };
    // For `grep` and files, whole.
    let piped = String::from_utf8(command(&[]).output().unwrap().stdout).unwrap();
    assert!(piped.contains("the-end") && !piped.contains('…'), "{piped}");
    let widest = |width: u16| {
        let output = on_terminal(&mut command(&[]), width);
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(text.contains('…') && !text.contains("the-end"), "{text}");
        text.lines().map(UnicodeWidthStr::width).max().unwrap()
    };
    // As wide as the terminal is, not a fixed width.
    assert!((101..=160).contains(&widest(160)));
    assert!(widest(100) <= 100);
    let wide = on_terminal(&mut command(&["--wide"]), 100);
    assert!(String::from_utf8(wide.stdout).unwrap().contains("the-end"));
}

/// Puts a credential in every node and every address of a reply, and in
/// the errors and notes that quote an address.
fn plant_secrets(value: &mut Value) {
    match value {
        Value::String(text) if text.contains("://") && !text.contains(' ') => {
            *text = text.replace("://", "://me:s3cret@") + "?token=s3cret";
        }
        Value::Object(map) => {
            if map.contains_key("server") && map.contains_key("type") {
                map.insert("password".into(), json!("s3cret"));
            }
            if let Some(Value::Array(list)) = map.get_mut("subscriptions")
                && list.iter().any(Value::is_object)
            {
                list.push(json!({"name": "planted", "type": "remote",
                    "url": "https://sub.example/s3cret/clash"}));
            }
            for key in ["error", "reason", "note"] {
                // Sentences, not words that name a kind.
                if let Some(Value::String(text)) = map.get_mut(key)
                    && text.contains(' ')
                {
                    text.push_str(" (https://sub.example/s3cret: refused)");
                }
            }
            // The file as text, as the kernel read it.
            if let Some(Value::String(text)) = map.get_mut("text")
                && text.contains('{')
            {
                *text = "{\"nodes\": [\n  {\"psk\": \"s3cret\"} // psk: s3cret\n]}".into();
            }
            map.values_mut().for_each(plant_secrets);
        }
        Value::Array(items) => items.iter_mut().for_each(plant_secrets),
        _ => {}
    }
}

#[test]
fn no_command_prints_a_credential_unless_asked() {
    let dir = tempfile::Builder::new()
        .prefix("rv")
        .tempdir_in("/tmp")
        .unwrap();
    let socket = dir.path().join("s");
    let _missing = serve(&socket, plant_secrets);
    let run = |words: &str, more: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_rivulet"))
            .arg("--socket")
            .arg(&socket)
            .args(words.split(' '))
            .args(more)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "rivulet {words} {more:?}: {output:?}"
        );
        String::from_utf8(output.stdout).unwrap() + &String::from_utf8(output.stderr).unwrap()
    };
    let mut shown = Vec::new();
    let mut asked = 0;
    for words in RUNS.iter().chain(WIDE_RUNS) {
        for more in [&[][..], &["--json"]] {
            if run(words, more).contains("s3cret") {
                shown.push(format!("rivulet {words} {more:?}"));
            }
        }
        asked += usize::from(run(words, &["--json", "--show-secrets"]).contains("s3cret"));
    }
    assert!(shown.is_empty(), "print a credential: {shown:#?}");
    assert!(
        asked > 3,
        "the replies carried credentials in {asked} commands"
    );
}
