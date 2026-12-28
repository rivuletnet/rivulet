//! Temporary modifications (`rivulet overlays`) and edits written back to the
//! configuration file (`rivulet config edit`) from the command line.
mod support;
use serde_json::{Value, json};
use std::{fs, net::SocketAddr};
use support::*;

/// A patch that rejects every flow to `target`'s port.
fn reject(target: SocketAddr) -> String {
    json!([{"op":"set","section":"rules","value":[{"name":"blocked","port":[target.port()],"action":"reject"}]}])
    .to_string()
}

fn last_actor(daemon: &Daemon) -> Value {
    let history = daemon.json(&["config", "history"]);
    history.as_array().unwrap().last().unwrap()["actor"].clone()
}

#[test]
fn why_uses_the_same_complete_ip_as_the_site_filter() {
    let daemon = start_listening(&standard_profile(json!([])));
    let echo = echo_server();
    let mut stream = socks5(daemon.ports().socks(), echo).unwrap();
    roundtrip(&mut stream, b"ip");
    let ip = echo.ip().to_string();
    let recent = daemon.ok(&["why", &ip]);
    assert!(
        recent.contains(&format!("recent flows to {ip}")) && !recent.contains("no recent flows"),
        "{recent}"
    );
    assert_eq!(daemon.json(&["flows", "list", "--site", &ip])["total"], 1);
    let v6 = daemon.ok(&["why", "[2001:db8::1]:443"]);
    assert!(v6.contains("no recent flows to 2001:db8::1"), "{v6}");
}

#[test]
fn overlays_change_routing_until_removed_or_expired() {
    let echo = echo_server();
    let daemon = start_listening(&standard_profile(json!([])));
    let ports = daemon.ports();
    assert!(socks5(ports.socks(), echo).is_ok());
    assert!(!daemon.ok(&["status"]).contains("temporary modification"));

    let out = daemon.ok(&[
        "overlays",
        "add",
        "--inline",
        &reject(echo),
        "--note",
        "debugging",
        "--actor",
        "agent",
    ]);
    assert_eq!(
        out,
        format!(
            "added temporary modification 1; applied generation 2\n\
             to keep it for good:\n  rivulet config edit --inline '{}' --replace-overlay 1\n",
            reject(echo)
        )
    );
    assert!(socks5(ports.socks(), echo).is_err(), "the overlay rejects");
    assert!(
        daemon
            .ok(&["status"])
            .contains(", 1 temporary modification\n")
    );
    let list = daemon.ok(&["overlays", "list"]);
    assert!(
        list.contains("set rules") && list.contains("debugging"),
        "{list}"
    );
    assert!(list.contains("agent"), "{list}");
    let history = daemon.ok(&["config", "history"]);
    assert!(history.contains("OVERLAYS"), "{history}");
    let row = history.lines().find(|l| l.starts_with("2 ")).unwrap();
    assert!(row.contains("agent") && row.ends_with("  1"), "{row}");

    assert_eq!(
        daemon.ok(&["overlays", "rm", "1"]),
        "removed temporary modification 1; applied generation 3\n"
    );
    assert!(socks5(ports.socks(), echo).is_ok());
    assert_eq!(daemon.json(&["overlays", "list"]), json!([]));
    assert!(!daemon.cli(&["overlays", "rm", "1"]).status.success());

    // One that expires by itself.
    let out = daemon.ok(&["overlays", "add", "--inline", &reject(echo), "--for", "1s"]);
    assert!(out.contains("expires") && out.contains("(in 1s)"), "{out}");
    assert!(daemon.ok(&["status"]).contains("next ends in"));
    assert!(socks5(ports.socks(), echo).is_err());
    wait_until("the overlay to expire", || {
        !daemon.ok(&["status"]).contains("temporary modification")
    });
    assert!(socks5(ports.socks(), echo).is_ok());
    assert_eq!(last_actor(&daemon), "overlay expired");
    assert_eq!(daemon.generation(), 5);
}

/// A provider's rules commonly end in one on addresses (`GEOIP,CN`), which
/// takes a lookup that a flow sent direct by name never made. The next flow
/// must go by the node again all the same, once the change is taken back or
/// ends by itself.
#[test]
fn a_new_flow_goes_back_to_the_node_when_a_direct_change_ends() {
    let echo = echo_server();
    let dns = dns_server(std::net::Ipv4Addr::LOCALHOST);
    let dns = json!({
        "servers": [{"type": "udp", "name": "local", "server": "127.0.0.1", "port": dns.port()}],
        "final": "local",
    });
    let mut other = standard_profile(json!([]));
    other["dns"] = dns.clone();
    let node = start_listening(&other);
    let daemon = start_listening(&json!({
        "nodes": [{"type": "socks", "name": "node", "server": node.ports().socks().to_string()}],
        "groups": [{"name": "proxy", "members": ["node", "direct"]}],
        "rules": [{"name": "GEOIP,CN", "ip_cidr": ["10.0.0.0/8"], "resolve": true, "to": "direct"}],
        "final": "proxy",
        "dns": dns,
    }));
    let socks = daemon.ports().socks();
    // Those of the site, without the DNS queries.
    let closed = |daemon: &Daemon| {
        let page = daemon.json(&["flows", "closed", "--site", "site.test"]);
        page["flows"].as_array().unwrap().clone()
    };
    // The outbound of a new flow, by its record, and whether the node saw it.
    let visit = || {
        let (known, carried) = (closed(&daemon).len(), closed(&node).len());
        let mut stream = socks5_domain(socks, "www.site.test", echo.port()).unwrap();
        roundtrip(&mut stream, b"where does this go");
        drop(stream);
        wait_until("the flow to close", || closed(&daemon).len() > known);
        let newest = closed(&daemon)[0].clone();
        let outbound = newest["route"]["outbound"].as_str().unwrap().to_owned();
        if outbound == "node" {
            wait_until("the node to carry it", || closed(&node).len() > carried);
        } else {
            assert_eq!(closed(&node).len(), carried, "{newest}");
        }
        outbound
    };
    let direct = json!([{"op": "insert_rule", "section": "rules", "before": 0, "value":
        {"domain_suffix": "site.test", "to": "direct"}}])
    .to_string();
    // Reading the current choice must not require another visit.
    let expect_way = |outbound: &str| {
        let services = daemon.rpc("insight.services", json!({}));
        // Without a network identity there are no per-network aggregates.
        if services["network"].is_string() {
            assert!(
                services["ways"].as_array().is_some_and(|ways| ways
                    .iter()
                    .any(|way| way["domain"] == "site.test" && way["outbound"] == outbound)),
                "{services}"
            );
        }
        let site = daemon.rpc("insight.site", json!({"site":"site.test"}));
        assert!(
            site["outbounds"]
                .as_array()
                .unwrap()
                .iter()
                .any(|o| o["current"] == true && o["outbound"] == outbound),
            "{site}"
        );
    };
    assert_eq!(visit(), "node");
    daemon.ok(&["overlays", "add", "--inline", &direct, "--for", "1h"]);
    assert_eq!(visit(), "direct");
    expect_way("direct");
    daemon.ok(&["overlays", "rm", "1"]);
    expect_way("node");
    assert_eq!(visit(), "node");

    daemon.ok(&["overlays", "add", "--inline", &direct, "--for", "3s"]);
    assert_eq!(visit(), "direct");
    expect_way("direct");
    wait_until("the overlay to expire", || {
        daemon.json(&["overlays", "list"]) == json!([])
    });
    expect_way("node");
    assert_eq!(visit(), "node");
}

#[test]
fn overlay_previews_and_refusals_change_nothing() {
    let echo = echo_server();
    let daemon = start_listening(&standard_profile(json!([])));
    let preview = daemon.ok(&["overlays", "add", "--inline", &reject(echo), "--dry-run"]);
    assert!(preview.contains("route rules"), "{preview}");
    assert!(
        preview.contains(" more settings unchanged; `rivulet config facts` lists them"),
        "{preview}"
    );
    let missing = r#"[{"op": "remove", "section": "nodes", "name": "nope"}]"#;
    let out = daemon.cli(&["overlays", "add", "--inline", missing]);
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("does not exist"),
        "{out:?}"
    );
    // The selector still needs `b`.
    let breaking = r#"[{"op": "remove", "section": "nodes", "name": "b"}]"#;
    let out = daemon.cli(&["overlays", "add", "--inline", breaking]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("<configuration with the overlay>") && stderr.contains("unknown"),
        "{stderr}"
    );
    // Patch syntax errors are found before the daemon is asked.
    let out = daemon.cli(&["overlays", "add", "--inline", r#"[{"op": "bogus"}]"#]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("<inline patch>:1:"), "{stderr}");
    assert!(
        !daemon
            .cli(&["overlays", "add", "--inline", "[]", "--for", "10"])
            .status
            .success()
    );
    assert_eq!(daemon.generation(), 1);
    assert_eq!(daemon.json(&["overlays", "list"]), json!([]));
}

#[test]
fn overlays_survive_restarts() {
    let echo = echo_server();
    let config = standard_profile(json!([]));
    let mut daemon = start_listening(&config);
    daemon.ok(&["overlays", "add", "--inline", &reject(echo)]);
    daemon.ok(&["overlays", "add", "--inline", "[]", "--for", "1h"]);
    daemon.signal(Signal::TERM);
    assert!(daemon.wait_exit(WAIT).success());
    let dir = std::mem::replace(&mut daemon.dir, tempfile::tempdir().unwrap());
    drop(daemon);
    let mut daemon = Daemon::spawn_in(dir, &config.to_string(), &[]);
    daemon.wait_ready();
    let list = daemon.json(&["overlays", "list"]);
    let ids: Vec<_> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["id"].clone())
        .collect();
    assert_eq!(ids, [json!(1), json!(2)]);
    assert!(socks5(daemon.ports().socks(), echo).is_err());
}

const COMMENTED: &str = r#"{
  // Portable policy.
  "groups": [
    {"name":"proxy","members":["a","b"]},
  ],

  "nodes": [
    {"type":"direct","name":"a"}, // the default exit
    {"type":"direct","name":"b"},
    {"type":"block","name":"block"},
  ],
  /* Routing. */
  "rules": [],
  "final": "a",
}
"#;

fn commented() -> Daemon {
    let mut daemon = {
        let dir = FixtureConfig {
            profile: json!({}),
            device: standard_device(),
        }
        .directory();
        Daemon::spawn_in(dir, COMMENTED, &[])
    };
    daemon.wait_ready();
    daemon
}

#[test]
fn patches_edit_the_file_in_place_and_apply_it() {
    let echo = echo_server();
    let daemon = commented();
    let ports = daemon.ports();
    let file = daemon.config_file();

    let preview = daemon.ok(&["config", "edit", "--inline", &reject(echo), "--dry-run"]);
    assert!(preview.contains("configuration file changes:"), "{preview}");
    assert!(
        preview.contains(" - ") && preview.contains(" + "),
        "{preview}"
    );
    assert!(preview.contains(r#""action": "reject""#), "{preview}");
    assert_eq!(fs::read_to_string(&file).unwrap(), COMMENTED);

    assert_eq!(
        daemon.ok(&["config", "edit", "--inline", &reject(echo)]),
        "configuration file updated; applied generation 2\n"
    );
    assert!(socks5(ports.socks(), echo).is_err());
    let text = fs::read_to_string(&file).unwrap();
    for kept in [
        "// Portable policy.",
        "// the default exit",
        "/* Routing. */",
        "  ],\n\n  \"nodes\"",
    ] {
        assert!(text.contains(kept), "lost {kept:?}:\n{text}");
    }
    assert!(text.contains(r#""action": "reject""#), "{text}");
    // Everything before the route section is byte for byte the same.
    let route = COMMENTED.find("  \"rules\"").unwrap();
    assert_eq!(text[..route], COMMENTED[..route]);
    assert_eq!(last_actor(&daemon), "rivulet config edit");

    // A patch read from a file, and SIGHUP still reloads the written file.
    let patch = daemon.path("patch.jsonc");
    fs::write(
        &patch,
        r#"[{"op": "set", "section": "rules", "value": []}] // undo"#,
    )
    .unwrap();
    daemon.ok(&[
        "config",
        "edit",
        patch.to_str().unwrap(),
        "--actor",
        "person",
    ]);
    assert!(socks5(ports.socks(), echo).is_ok());
    assert_eq!(last_actor(&daemon), "person");
    daemon.signal(Signal::HUP);
    wait_until("the reload", || daemon.generation() == 4);
    assert!(
        fs::read_to_string(&file)
            .unwrap()
            .contains("// the default exit")
    );
}

#[test]
fn subscription_patches_preserve_comments_in_the_file() {
    let source = COMMENTED.replace(
        "  /* Routing. */",
        r#"  "subscriptions": [
    // First source.
    {"name": "first", "path": "first-nodes", "type": "local"},
  ],
  /* Routing. */"#,
    );
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    fs::create_dir(dir.path().join("config")).unwrap();
    fs::write(
        dir.path().join("config/first-nodes"),
        "http://127.0.0.1:10001#A",
    )
    .unwrap();
    fs::write(
        dir.path().join("config/second-nodes"),
        "http://127.0.0.1:10002#B",
    )
    .unwrap();
    let mut daemon = Daemon::spawn_in(dir, &source, &[]);
    daemon.wait_ready();
    let patch = r#"[
        {"op":"upsert", "section":"subscriptions","name":"second","value":{"name":"second","path":"second-nodes","type":"local"}},
        {"op":"upsert", "section":"subscriptions","name":"first","value":{"type":"local","name":"first","path":"first-nodes","process":[{"exclude":"^A$"}]}}
    ]"#;
    daemon.ok(&["config", "edit", "--inline", patch]);
    let text = fs::read_to_string(daemon.config_file()).unwrap();
    assert!(
        text.contains(
            r#"// First source.
    {"name": "first", "path": "first-nodes", "type": "local", "process":"#
        ),
        "{text}"
    );
    for comment in ["// the default exit", "/* Routing. */"] {
        assert!(text.contains(comment), "{text}");
    }
    assert!(text.find("first-nodes").unwrap() < text.find("second-nodes").unwrap());
    let status = daemon.json(&["subscriptions", "list"]);
    assert_eq!(status[0]["process"], json!([{"exclude":1}]));
    assert_eq!(status[1]["nodes"], 1);
}

#[test]
fn managed_source_patches_switch_between_local_and_provider_configuration() {
    let provider = http_server("rules: ['MATCH,DIRECT']");
    let daemon = commented();
    let manage = json!([{
        "op":"set_managed",
        "value":{"url":format!("http://{provider}/profile")},
        "replace_sections":true
    }])
    .to_string();
    daemon.ok(&["config", "edit", "--inline", &manage]);
    wait_until("the managed profile to apply", || {
        daemon.json(&["managed", "status"])["format"] == "clash"
    });
    let text = fs::read_to_string(daemon.config_file()).unwrap();
    assert!(!text.contains(r#""nodes""#), "{text}");

    let local = r#"[
        {"op":"remove_managed"},
        {"op":"upsert","section":"nodes","name":"a","value":{"type":"direct","name":"a"}},
        {"op":"set","section":"final","value":"a"}
    ]"#;
    daemon.ok(&["config", "edit", "--inline", local]);
    assert!(daemon.json(&["managed", "status"]).is_null());
    let text = fs::read_to_string(daemon.config_file()).unwrap();
    assert!(!text.contains(r#""managed""#), "{text}");
    assert!(socks5(daemon.ports().socks(), echo_server()).is_ok());
}

#[test]
fn patches_refuse_files_changed_by_hand() {
    let echo = echo_server();
    let daemon = commented();
    let file = daemon.config_file();
    let by_hand = COMMENTED.replace("// the default exit", "// changed by hand");
    fs::write(&file, &by_hand).unwrap();
    let out = daemon.cli(&["config", "edit", "--inline", &reject(echo)]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("changed since it was last read")
            && stderr.contains("rivulet config apply"),
        "{stderr}"
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), by_hand);
    assert_eq!(daemon.generation(), 1);
    daemon.ok(&["config", "apply"]);
    daemon.ok(&["config", "edit", "--inline", &reject(echo)]);
    let text = fs::read_to_string(&file).unwrap();
    assert!(
        text.contains("// changed by hand") && text.contains("reject"),
        "{text}"
    );
}

#[test]
fn failed_patches_leave_the_file_and_the_configuration() {
    let echo = echo_server();
    let daemon = commented();
    let ports = daemon.ports();
    let file = daemon.config_file();
    // The temporary file cannot be created where a directory is.
    let tmp = daemon.path("config/config.jsonc.tmp");
    fs::create_dir(&tmp).unwrap();
    let out = daemon.cli(&["config", "edit", "--inline", &reject(echo)]);
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("cannot write"),
        "{out:?}"
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), COMMENTED);
    assert_eq!(daemon.generation(), 1);
    assert!(socks5(ports.socks(), echo).is_ok());
    fs::remove_dir(&tmp).unwrap();

    // A patch that leaves the configuration invalid.
    let breaking = r#"[{"op": "remove", "section": "nodes", "name": "b"}]"#;
    let out = daemon.cli(&["config", "edit", "--inline", breaking]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("<configuration file after the patch>") && stderr.contains("unknown"),
        "{stderr}"
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), COMMENTED);
    assert_eq!(daemon.generation(), 1);
    // The daemon keeps working, and a good patch still goes through.
    daemon.ok(&["config", "edit", "--inline", &reject(echo)]);
    assert!(socks5(ports.socks(), echo).is_err());
}

#[test]
fn profile_files_follow_switches_reload_and_restart() {
    let original = standard_profile(json!([])).to_string();
    let mut daemon = Daemon::spawn(&original, &[]);
    daemon.wait_ready();
    let root = daemon.path("config/profiles");
    assert_eq!(daemon.json(&["profiles", "list"])[0]["name"], "默认");
    assert!(!root.exists());
    for bad in ["../escape", ".secret", "a/b", ""] {
        assert!(!daemon.cli(&["profiles", "add", bad]).status.success());
    }
    daemon.ok(&["profiles", "add", "工作"]);
    let saved = root.join("工作.jsonc");
    assert_eq!(fs::read_to_string(&saved).unwrap(), original);
    let edited = format!("// edited inactive\n{original}");
    daemon.rpc("profile.write", json!({"name":"工作","config":edited}));
    assert_eq!(daemon.rpc("profile.read", json!({"name":"工作"})), edited);
    assert_eq!(daemon.generation(), 1);

    daemon.ok(&["overlays", "add", "--inline", "[]"]);
    fs::write(&saved, "{broken").unwrap();
    assert!(!daemon.cli(&["profiles", "select", "工作"]).status.success());
    assert_eq!(daemon.generation(), 2);
    assert_eq!(
        daemon.json(&["overlays", "list"]).as_array().unwrap().len(),
        1
    );
    fs::write(&saved, &edited).unwrap();
    let capture = daemon.json(&["capture", "status"])["desired"].clone();
    daemon.ok(&["profiles", "select", "工作"]);
    assert_eq!(daemon.json(&["capture", "status"])["desired"], capture);
    assert_eq!(daemon.json(&["overlays", "list"]), json!([]));
    assert_eq!(
        daemon.json(&["config", "history"])[2]["source"],
        "profile_switch"
    );
    assert!(!daemon.cli(&["profiles", "rm", "工作"]).status.success());
    daemon.ok(&["profiles", "rename", "工作", "日常"]);
    assert!(!saved.exists());
    let active = root.join("日常.jsonc");
    let external = format!("// external\n{original}");
    fs::write(&active, &external).unwrap();
    daemon.ok(&["config", "apply"]);
    assert_eq!(daemon.config()["file"]["text"], external);
    let sighup = format!("// SIGHUP\n{original}");
    fs::write(&active, &sighup).unwrap();
    daemon.signal(Signal::HUP);
    wait_until("SIGHUP to read the selected profile", || {
        daemon.config()["file"]["text"] == sighup
    });
    // Another configuration was in use then.
    daemon.ok(&["config", "rollback", "1"]);
    assert_eq!(daemon.config()["file"]["profile"], "默认");
    assert_eq!(fs::read_to_string(&active).unwrap(), sighup);
    daemon.ok(&["profiles", "select", "日常"]);
    daemon.ok(&["config", "edit", "--inline", &reject(echo_server())]);
    assert_ne!(fs::read_to_string(&active).unwrap(), sighup);
    daemon.rpc("config.write", json!({"config": edited}));
    assert_eq!(fs::read_to_string(&active).unwrap(), edited);
    assert_eq!(fs::read_to_string(daemon.config_file()).unwrap(), original);
    daemon.signal(Signal::TERM);
    assert!(daemon.wait_exit(WAIT).success());
    let dir = std::mem::replace(&mut daemon.dir, tempfile::tempdir().unwrap());
    drop(daemon);
    let mut daemon = Daemon::spawn_in(dir, &original, &[]);
    daemon.wait_ready();
    let view = daemon.config();
    assert_eq!(view["file"]["profile"], "日常");
    assert_eq!(view["file"]["text"], edited);
    daemon.ok(&["profiles", "select", "默认"]);
    daemon.ok(&["profiles", "rm", "日常"]);
    assert_eq!(
        daemon.json(&["profiles", "list"]).as_array().unwrap().len(),
        1
    );
}

#[test]
fn startup_falls_back_when_the_saved_profile_cannot_be_restored() {
    let original = standard_profile(json!([])).to_string();
    let work = format!("// work profile\n{original}");
    for (corrupt, expected_warning) in [
        (true, "cannot decode the saved profile selection"),
        (false, "saved profile 'work' is missing"),
    ] {
        let mut daemon = Daemon::spawn(&original, &[]);
        daemon.wait_ready();
        daemon.ok(&["profiles", "add", "work"]);
        daemon.rpc("profile.write", json!({"name":"work","config":work}));
        daemon.ok(&["profiles", "select", "work"]);
        assert_eq!(daemon.json(&["status"])["profile"]["name"], "work");
        assert_eq!(daemon.config()["file"]["text"], work);

        let profiles = daemon.path("config/profiles");
        let marker = fs::read_dir(&profiles)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .starts_with(".current-")
            })
            .unwrap();
        daemon.signal(Signal::TERM);
        assert!(daemon.wait_exit(WAIT).success());
        let dir = std::mem::replace(&mut daemon.dir, tempfile::tempdir().unwrap());
        drop(daemon);

        if corrupt {
            fs::write(&marker, "{broken").unwrap();
        } else {
            fs::remove_file(profiles.join("work.jsonc")).unwrap();
        }
        let mut daemon = Daemon::spawn_in(dir, &original, &[]);
        daemon.wait_ready();
        assert_eq!(daemon.config()["file"]["text"], original);
        let profiles = daemon.json(&["profiles", "list"]);
        let current: Vec<_> = profiles
            .as_array()
            .unwrap()
            .iter()
            .filter(|profile| profile["current"] == true)
            .map(|profile| profile["name"].as_str().unwrap())
            .collect();
        assert_eq!(current, ["默认"]);
        assert_eq!(daemon.json(&["status"])["profile"]["name"], "默认");
        assert!(!marker.exists());

        let warnings = daemon.ok(&["logs", "--level", "warn"]);
        assert!(warnings.contains(expected_warning), "{warnings}");
        assert!(warnings.contains("using the default profile"), "{warnings}");
    }
}

#[test]
fn managed_profiles_update_and_take_over_the_selected_file() {
    let provider = http_server("rules: ['MATCH,DIRECT']");
    let url = format!("http://{provider}/profile");
    let daemon = commented();
    let file = daemon.path("managed.jsonc");
    fs::write(&file, json!({"managed":{"url":url}}).to_string()).unwrap();
    daemon.ok(&["profiles", "add", "机场", "--file", file.to_str().unwrap()]);
    daemon.ok(&["profiles", "select", "机场"]);
    wait_until("the selected managed profile to update", || {
        daemon.json(&["managed", "status"])["format"] == "clash"
    });
    daemon.ok(&["profiles", "select", "默认"]);
    assert!(daemon.json(&["managed", "status"]).is_null());
    let row = &daemon.json(&["profiles", "list", "--show-secrets"])[1];
    assert_eq!(row["source"], url);
    assert!(row["updated_at_ms"].is_number());
    daemon.ok(&["profiles", "select", "机场"]);
    let patch = r#"[{"op":"insert_rule","section":"rules","before":0,"value":{"domain_suffix":"example.com","to":"direct"}}]"#;
    let added = daemon.ok(&["overlays", "add", "--inline", patch]);
    assert!(
        added.contains("managed takeover") && !added.contains("overlays rm"),
        "{added}"
    );
    let id = daemon.json(&["overlays", "list"])[0]["id"].to_string();
    let keep = [
        "config",
        "edit",
        "--inline",
        patch,
        "--replace-overlay",
        &id,
    ];
    assert!(!daemon.cli(&keep).status.success());
    assert_eq!(daemon.json(&["overlays", "list"])[0]["id"].to_string(), id);
    daemon.ok(&["managed", "takeover", "--yes"]);
    let before = daemon.json(&["status"])["generation"].as_u64().unwrap();
    daemon.ok(&keep);
    assert_eq!(daemon.json(&["status"])["generation"], before + 1);
    assert_eq!(daemon.json(&["overlays", "list"]), json!([]));
    let row = &daemon.json(&["profiles", "list"])[1];
    assert!(row["source"].is_null());
    assert_eq!(fs::read_to_string(daemon.config_file()).unwrap(), COMMENTED);
}

#[test]
fn profile_notifications_only_announce_committed_changes() {
    use std::{
        io::{BufRead, BufReader, Write},
        os::unix::net::UnixStream,
    };
    let daemon = commented();
    let mut socket = BufReader::new(UnixStream::connect(daemon.socket()).unwrap());
    socket.get_ref().set_read_timeout(Some(WAIT)).unwrap();
    writeln!(
        socket.get_mut(),
        "{}",
        json!({
            "jsonrpc":"2.0", "id":1, "method":"events.subscribe",
            "params":{"kinds":["profile_changed", "profile_list_changed"]}
        })
    )
    .unwrap();
    let mut next = || {
        let mut line = String::new();
        socket.read_line(&mut line).unwrap();
        serde_json::from_str::<Value>(&line).unwrap()
    };
    assert!(next().get("result").is_some());
    daemon.ok(&["profiles", "add", "copy", "--from", "默认"]);
    assert_eq!(next()["params"]["event"]["kind"], "profile_list_changed");

    let duplicate = daemon.cli(&["--json", "profiles", "add", "copy"]);
    let error: Value = serde_json::from_slice(&duplicate.stderr).unwrap();
    assert_eq!(error["error"]["reason_code"], "profile.exists");
    let rules = daemon.path("config/pending.json");
    fs::write(&rules, r#"{"version":3,"rules":[]}"#).unwrap();
    let mut candidate = standard_profile(json!([]));
    candidate["rule_sets"] = json!([{"name":"missing","format":"source","path":"pending.json"}]);
    let text = candidate.to_string();
    daemon.rpc("profile.write", json!({"name":"copy","config":text}));
    assert_eq!(next()["params"]["event"]["kind"], "profile_list_changed");
    fs::remove_file(&rules).unwrap();
    let before = daemon.generation();
    assert!(!daemon.cli(&["profiles", "select", "copy"]).status.success());
    assert_eq!(daemon.generation(), before);
    assert_eq!(daemon.json(&["profiles", "list"])[0]["current"], true);
    fs::write(
        daemon.path("config/pending.json"),
        r#"{"version":3,"rules":[]}"#,
    )
    .unwrap();
    daemon.ok(&["profiles", "select", "copy"]);
    let changed = &next()["params"]["event"];
    assert_eq!(changed["kind"], "profile_changed");
    assert_eq!(changed["data"]["name"], "copy");
    assert_eq!(next()["params"]["event"]["kind"], "profile_list_changed");
}

/// Nothing the command line prints has a credential in it, a hidden one is
/// never written back, and the control interface still gives the whole text.
#[test]
fn credentials_stay_out_of_what_commands_print() {
    let mut profile = standard_profile(json!([]));
    profile["nodes"].as_array_mut().unwrap().extend([
        json!({"name": "t", "type": "trojan", "server": "127.0.0.1:1", "password": "s3cret"}),
        json!({"name": "w", "type": "vless", "server": "127.0.0.1:1",
               "uuid": "5e2e7c1e-0000-4000-8000-0000005ec4e7",
               "transport": {"type": "ws", "headers": {"X-Token": "s3cret"}}}),
    ]);
    // Refused at once, so the failure and its address are in the log.
    profile["subscriptions"] =
        json!([{"name": "sub", "type": "remote", "url": "http://127.0.0.1:1/s3cret?token=s3cret"}]);
    let daemon = start_listening(&profile);
    let text = |args: &[&str]| {
        let out = daemon.cli(args);
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    };
    let secret = |text: &str| text.contains("s3cret") || text.contains("5ec4e7");
    wait_until("the subscription to fail", || {
        !daemon.json(&["subscriptions", "list"])[0]["error"].is_null()
    });
    let patch = r#"[{"op": "upsert", "section": "nodes", "name": "t", "value": {"name": "t", "type": "trojan", "server": "127.0.0.1:1", "password": "s3cret-2"}}]"#;
    // Refused with the value in the problem.
    let broken = r#"[{"op": "upsert", "section": "nodes", "name": "t", "value": {"name": "t", "type": "vless", "server": "127.0.0.1:1", "uuid": "s3cret"}}]"#;
    for args in [
        &["config", "show"][..],
        &["config", "history"],
        &["config", "edit", "--inline", patch, "--dry-run"],
        &["config", "edit", "--inline", broken],
        &["overlays", "add", "--inline", patch],
        &["overlays", "add", "--inline", broken],
        &["overlays", "list"],
        &["config", "edit", "--inline", patch],
        &["config", "history"],
        &["profiles", "list"],
        &["device", "show"],
        &["subscriptions", "list"],
        &["subscriptions", "update", "sub"],
        &["nodes", "list"],
        &["groups", "list"],
        &["logs"],
        &["status", "--all"],
    ] {
        for json in [false, true] {
            let mut args = args.to_vec();
            if json {
                args.push("--json");
            }
            let out = text(&args);
            assert!(!secret(&out), "rivulet {args:?}: {out}");
            assert!(!out.contains("not a valid patch"), "{out}");
        }
    }
    // A changed password still shows as a changed line.
    let again = patch.replace("s3cret-2", "s3cret-3");
    let preview = daemon.ok(&["config", "edit", "--inline", &again, "--dry-run"]);
    assert!(preview.contains("(redacted)"), "{preview}");

    // What was shown cannot be applied, whole or as a patch.
    let shown = daemon.json(&["config", "show"]);
    let file = daemon.path("shown.jsonc");
    fs::write(&file, shown["file"]["text"].as_str().unwrap()).unwrap();
    let generation = daemon.generation();
    for args in [
        &["config", "apply", file.to_str().unwrap()][..],
        &["config", "plan", file.to_str().unwrap()],
        &["config", "check", file.to_str().unwrap()],
        &[
            "overlays",
            "add",
            "--inline",
            &patch.replace("s3cret-2", "(redacted)"),
        ],
    ] {
        let out = daemon.cli(args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "rivulet {args:?}");
        assert!(
            stderr.contains("password") && stderr.contains("(redacted)"),
            "rivulet {args:?}: {stderr}"
        );
    }
    assert_eq!(daemon.generation(), generation);

    // Asked for, and for the App, all of it.
    assert!(secret(&daemon.ok(&["config", "show", "--show-secrets"])));
    let view = daemon.config();
    assert!(view["file"]["text"].as_str().unwrap().contains("s3cret"));
}

/// Every change to the network or the configuration says who made it.
#[test]
fn changes_say_who_made_them() {
    let daemon = start_listening(&standard_profile(json!([])));
    let (_events, lines) = daemon.stream(&["events"]);
    wait_until("the subscription", || {
        daemon.ok(&["groups", "select", "proxy", "b"]);
        daemon.ok(&["groups", "select", "proxy", "a"]);
        lines.try_recv().is_ok()
    });
    // Whichever of those it saw, it sees these.
    daemon.ok(&["groups", "select", "proxy", "b"]);
    daemon.ok(&["groups", "select", "proxy", "a"]);
    let agent = |args: &[&str]| {
        let out = daemon
            .command()
            .args(args)
            .env("AI_AGENT", "claude-code_2-1-357_agent")
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
    };
    agent(&["groups", "select", "proxy", "b"]);
    // Device settings are no version of the configuration; the timeline has
    // every generation.
    let versions = || {
        daemon
            .json(&["config", "history"])
            .as_array()
            .unwrap()
            .len()
    };
    let before = versions();
    let applied_by = |actor: &str| {
        wait_until("the generation in the timeline", || {
            let timeline = daemon.json(&["insight", "timeline"]);
            let entries = timeline["entries"].as_array().unwrap();
            let last = entries
                .iter()
                .rfind(|e| e["event"]["kind"] == "config_applied");
            last.is_some_and(|e| e["event"]["data"]["actor"] == actor)
        });
    };
    agent(&["standby", "on"]);
    applied_by("claude-code");
    daemon.ok(&["standby", "off"]);
    applied_by("rivulet standby off");
    let changes = daemon.path("device.json");
    let mut device = daemon.json(&["device", "show"])["settings"].clone();
    device["inbounds"].as_array_mut().unwrap().pop();
    fs::write(
        &changes,
        json!({"inbounds": device["inbounds"]}).to_string(),
    )
    .unwrap();
    agent(&["device", "set", changes.to_str().unwrap()]);
    applied_by("claude-code");
    assert_eq!(versions(), before);
    // Profiles kept beside it make none; they are in the events and the log.
    agent(&["profiles", "add", "one"]);
    agent(&["profiles", "rename", "one", "two"]);
    agent(&["profiles", "rm", "two"]);
    // --actor says otherwise, and a program on the socket may name itself.
    daemon
        .command()
        .args(["mode", "global", "--actor", "me"])
        .env("AI_AGENT", "x")
        .output()
        .unwrap();
    let mut seen = Vec::new();
    wait_until("the events", || {
        seen.extend(lines.try_iter());
        seen.iter().any(|l| l.contains("mode_changed"))
    });
    let with = |text: &str| -> Vec<&String> { seen.iter().filter(|l| l.contains(text)).collect() };
    assert!(
        with("selector_changed proxy -> b by claude-code").len() == 1
            && !with("selector_changed proxy -> a by rivulet groups select").is_empty(),
        "{seen:#?}"
    );
    assert_eq!(
        with("configuration profile list changed by claude-code").len(),
        3,
        "{seen:#?}"
    );
    assert_eq!(
        with("mode_changed rule -> global by me").len(),
        1,
        "{seen:#?}"
    );
    let log = daemon.ok(&["logs"]);
    assert!(
        log.contains("selector proxy selects b by claude-code"),
        "{log}"
    );
    let timeline = daemon.json(&["insight", "timeline"]);
    let picked = timeline["entries"]
        .as_array()
        .unwrap()
        .iter()
        .rfind(|e| e["event"]["kind"] == "selector_changed")
        .unwrap();
    assert_eq!(picked["actor"], "claude-code", "{picked}");
}
