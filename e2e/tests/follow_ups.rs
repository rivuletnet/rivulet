//! Listen addresses, dropped flows, explanation and rollback options,
//! rule-set base directories, static checks (including files components
//! read and their content), DNS queries, inbound type changes and engine
//! rebuilds (in plans and events) from the
//! command line.
mod support;
use serde_json::json;
use std::{
    io::{Read, Write},
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream},
    time::{Duration, Instant},
};
use support::*;

#[test]
fn status_lists_the_bound_addresses() {
    let daemon = start_listening(&standard_profile(json!([])));
    let ports = daemon.ports();
    assert!(ports.mixed != 0 && ports.socks != 0 && ports.http != 0);
    let text = daemon.ok(&["status"]);
    let inbounds = text.lines().find(|l| l.starts_with("inbounds ")).unwrap();
    assert!(
        inbounds.contains(&format!("socks-in 127.0.0.1:{}", ports.socks)),
        "{text}"
    );
}

#[test]
fn dropped_flows_get_no_answer_and_are_visible() {
    let echo = echo_server();
    let config = standard_profile(json!([
        {"name": "silent", "port": [echo.port()], "action": "reject", "method": "drop"},
    ]));
    let mut device = standard_device();
    device["inbounds"][1]["handshake_timeout"] = json!("1500ms");
    let daemon = FixtureConfig {
        profile: config,
        device,
    }
    .start();
    let ports = daemon.ports();
    let SocketAddr::V4(target) = echo else {
        unreachable!()
    };
    let started = Instant::now();
    let mut s = TcpStream::connect(ports.socks()).unwrap();
    s.set_read_timeout(Some(WAIT)).unwrap();
    s.write_all(&[5, 1, 0]).unwrap();
    let mut choice = [0; 2];
    s.read_exact(&mut choice).unwrap();
    let mut request = vec![5, 1, 0, 1];
    request.extend_from_slice(&target.ip().octets());
    request.extend_from_slice(&target.port().to_be_bytes());
    s.write_all(&request).unwrap();
    wait_until("the dropped flow to be listed", || {
        daemon.ok(&["flows", "list", "--wide"]).contains("dropped")
    });
    let mut rest = Vec::new();
    let _ = s.read_to_end(&mut rest);
    assert!(rest.is_empty(), "a dropped request got {rest:?}");
    assert!(started.elapsed() >= Duration::from_millis(1300));
    let stats = daemon.json(&["insight", "traffic"]);
    assert_eq!(stats["dropped_flows"], 1, "{stats}");
    let text = daemon.ok(&["insight", "traffic", "--wide"]);
    assert!(
        text.lines()
            .any(|l| l.split_whitespace().eq(["dropped", "1"])),
        "{text}"
    );
}

#[test]
fn explain_takes_network_inbound_and_resolve_options() {
    let daemon = start_listening(&standard_profile(json!([
        {"name": "udp from socks", "network": ["udp"], "inbound": ["socks-in"], "to": "b"},
    ])));
    let tcp = daemon.json(&["why", "-v", "192.0.2.1:53"]);
    assert_eq!(tcp["route"]["outbound"], "a");
    let udp = daemon.json(&[
        "why",
        "-v",
        "192.0.2.1:53",
        "--transport",
        "udp",
        "--inbound",
        "socks-in",
    ]);
    assert_eq!(udp["route"]["outbound"], "b", "{udp}");
    let text = daemon.ok(&[
        "why",
        "-v",
        "192.0.2.1:53",
        "--transport",
        "udp",
        "--inbound",
        "socks-in",
        "--resolve",
    ]);
    assert!(text.contains("over udp from socks-in"), "{text}");
    assert!(
        text.contains("=> outbound b (rule 1 \"udp from socks\")"),
        "{text}"
    );
    assert!(
        !daemon
            .cli(&["why", "--flow", "1", "--transport", "udp"])
            .status
            .success()
    );
    let ended = daemon.cli(&["why", "--flow", "999"]);
    assert!(!ended.status.success());
    let ended = String::from_utf8_lossy(&ended.stderr).into_owned();
    assert!(ended.contains("rivulet flows show 999"), "{ended}");
}

#[test]
fn rollback_takes_a_connection_policy() {
    let echo = echo_server();
    let rules = json!([{"port": [echo.port()], "to": "proxy"}]);
    let daemon = start_listening(&standard_profile(rules.clone()));
    let ports = daemon.ports();
    let mut changed = standard_profile(rules);
    changed["groups"][0]["default"] = json!("b");
    let file = daemon.write_file("changed.jsonc", &changed);
    daemon.ok(&["config", "apply", file.to_str().unwrap()]);
    let mut flow = socks5(ports.socks(), echo).unwrap();
    roundtrip(&mut flow, b"on generation 2");
    daemon.ok(&["config", "rollback", "1", "--policy", "disconnect"]);
    assert!(
        closed(&mut flow),
        "the flow through the replaced selector survived"
    );
}

#[test]
fn apply_resolves_rule_sets_next_to_the_configuration_file() {
    let echo = echo_server();
    let daemon = start_listening(&standard_profile(json!([])));
    let ports = daemon.ports();
    let elsewhere = daemon.path("elsewhere");
    std::fs::create_dir_all(elsewhere.join("rules")).unwrap();
    std::fs::write(
        elsewhere.join("rules/blocked.json"),
        json!({"version": 3, "rules": [{"port": [echo.port()]}]}).to_string(),
    )
    .unwrap();
    let mut blocking = standard_profile(json!([{"rule_set": "blocked", "action": "reject"}]));
    blocking["rule_sets"] =
        json!([{"name": "blocked", "format": "source", "path": "rules/blocked.json"}]);
    let file = elsewhere.join("config.jsonc");
    std::fs::write(&file, blocking.to_string()).unwrap();
    let file = file.to_str().unwrap();
    assert!(daemon.ok(&["config", "plan", file]).contains("route rules"));
    daemon.ok(&["config", "apply", file]);
    assert!(socks5(ports.socks(), echo).is_err());
    assert!(
        daemon
            .ok(&["config", "check", file])
            .contains("1 rule set(s)")
    );
}

#[test]
fn check_counts_dns_servers_and_locates_unknown_rule_sets() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("dns.jsonc");
    let text = |set: &str| {
        format!(
            r#"{{
  "nodes": [{{"type": "direct", "name": "d"}}],
  "final": "d",
  "dns": {{
    "servers": [
      {{"type": "udp", "name": "a", "server": "192.0.2.53"}},
      {{"type": "group", "name": "g", "servers": ["a"],
        "accept": {{"any_ip": {{"rule_set": "{set}"}}}}}}
    ],
    "final": "g"
  }}
}}"#
        )
    };
    std::fs::write(&file, text("missing")).unwrap();
    let out = std::process::Command::new(BIN)
        .args(["config", "check"])
        .arg(&file)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(":8:") && stderr.contains("/dns/servers/1/accept/any_ip/rule_set"),
        "{stderr}"
    );
    assert!(stderr.contains("unknown rule set 'missing'"), "{stderr}");
    std::fs::write(dir.path().join("ok.json"), r#"{"version": 3, "rules": []}"#).unwrap();
    std::fs::write(
        &file,
        text("ok").replace(
            r#""final": "d""#,
            r#""final": "d", "rule_sets": [{"name": "ok", "format": "source", "path": "ok.json"}]"#,
        ),
    )
    .unwrap();
    let out = std::process::Command::new(BIN)
        .args(["config", "check"])
        .arg(&file)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("2 DNS server(s)"), "{stdout}");
}

#[test]
fn dns_command_summarizes_a_query() {
    let upstream = dns_server(Ipv4Addr::new(192, 0, 2, 7));
    let mut config = standard_profile(json!([]));
    config["dns"] = json!({
        "servers": [{"type": "udp", "name": "local", "server": "127.0.0.1", "port": upstream.port()}],
        "rules": [{"name": "no ads", "domain_suffix": ["ads.test"], "action": "reject"}],
        "final": "local",
    });
    let daemon = start_listening(&config);
    let first = daemon.ok(&["dns", "query", "www.example.test"]);
    assert!(
        first.contains("www.example.test A (origin route"),
        "{first}"
    );
    assert!(first.contains("rule    final"), "{first}");
    assert!(first.contains("server  local (udp, via direct)"), "{first}");
    assert!(first.contains("cache   miss"), "{first}");
    assert!(
        first.contains("result  NOERROR 192.0.2.7 (ttl 300)"),
        "{first}"
    );
    let second = daemon.ok(&["dns", "query", "www.example.test"]);
    assert!(second.contains("cache   hit"), "{second}");
    let rejected = daemon.ok(&["dns", "query", "x.ads.test"]);
    assert!(rejected.contains("rule    rule 1 \"no ads\""), "{rejected}");
    assert!(
        rejected.contains("server  rejected (refused)"),
        "{rejected}"
    );
    let record = daemon.json(&[
        "dns", "query", "svc.test", "--type", "HTTPS", "--origin", "hijack",
    ]);
    assert_eq!(record["origin"], "hijack");
    assert_eq!(record["shortcut"], "https_rejected");
    assert_eq!(record["fact_key"], "dns.suppress_https_records");
    let answer = daemon.json(&["dns", "query", "www.example.test"]);
    assert_eq!(answer["fact_key"], "dns.final");
    assert_eq!(answer["reason"]["code"], "dns.fact_selected");
    assert_eq!(answer["answer_server"], "local");
    assert_eq!(answer["result"]["kind"], "real");
    let rejected = daemon.json(&["dns", "query", "x.ads.test"]);
    assert_eq!(rejected["reason"]["code"], "dns.rule_selected");
}

#[test]
fn fixed_hosts_take_precedence_for_socks_and_dns_inbound() {
    let echo = echo_server();
    let mut settings = standard_profile(json!([]));
    let mut device = standard_device();
    device["inbounds"].as_array_mut().unwrap().push(json!({
        "type": "dns", "name": "dns-in", "listen": "127.0.0.1", "listen_port": 0
    }));
    settings["dns"] = json!({
        "hosts": {"Fixed.Test.": ["127.0.0.1", "::1"]},
        "servers": [{"type": "fakeip", "name": "fake"}],
        "final": "fake",
    });
    let daemon = FixtureConfig {
        profile: settings.clone(),
        device,
    }
    .start();
    let mut stream = socks5_domain(daemon.ports().socks(), "fixed.test", echo.port()).unwrap();
    roundtrip(&mut stream, b"through fixed DNS");

    let dns = daemon.listen_addr("dns-in");
    for (kind, octets) in [
        (1, Ipv4Addr::LOCALHOST.octets().to_vec()),
        (28, Ipv6Addr::LOCALHOST.octets().to_vec()),
    ] {
        let reply = dns_ask_type(dns, "fixed.test", kind);
        assert_eq!(reply[3] & 0x0f, 0, "{reply:?}");
        assert_eq!(reply[6..8], [0, 1], "{reply:?}");
        assert!(reply.ends_with(&octets), "{reply:?}");
    }
    assert!(
        daemon
            .ok(&["dns", "query", "fixed.test"])
            .contains("source  dns.hosts")
    );
    assert!(daemon.ok(&["logs"]).contains("answered by dns.hosts"));

    settings["dns"]["hosts"]["Fixed.Test."] = json!(["192.0.2.7"]);
    daemon.write_config(&settings);
    daemon.signal(Signal::HUP);
    wait_until("the hosts configuration reload", || {
        daemon.generation() == 2
    });
    assert_eq!(
        daemon.json(&["dns", "query", "fixed.test"])["result"]["addresses"],
        json!(["192.0.2.7"])
    );
}

#[cfg(all(debug_assertions, any(target_os = "macos", target_os = "linux")))]
#[test]
fn system_hosts_are_checked_and_followed() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("hosts");
    std::fs::write(
        &path,
        "# fixture\nbad line\n192.0.2.1 system.test alias.test\n",
    )
    .unwrap();
    let mut settings = standard_profile(json!([]));
    let daemon =
        listening(&settings).start_env(&[("RIVULET_TEST_HOSTS_FILE", path.to_str().unwrap())]);
    let check = |json: bool| {
        let mut command = daemon.command();
        if json {
            command.arg("--json");
        }
        let output = command
            .args(["config", "check"])
            .env("RIVULET_TEST_HOSTS_FILE", &path)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    assert!(check(false).contains("system hosts file: skipped 1 malformed line(s)"));
    let checked: serde_json::Value = serde_json::from_str(&check(true)).unwrap();
    assert_eq!(checked["summary"]["system_hosts"]["skipped_lines"], 1);
    let query = || daemon.json(&["dns", "query", "alias.test"]);
    let first = query();
    assert_eq!(first["result"]["addresses"], json!(["192.0.2.1"]));
    assert_eq!(
        first["hosts"],
        json!({"source": "system_hosts", "lines": [3]})
    );
    assert!(
        daemon
            .ok(&["dns", "query", "alias.test"])
            .contains("source  system hosts file line 3")
    );
    assert!(
        daemon
            .ok(&["logs"])
            .contains("answered by system hosts file line 3")
    );

    let replacement = temp.path().join("hosts.new");
    std::fs::write(&replacement, "192.0.2.2 alias.test\n").unwrap();
    std::fs::rename(replacement, &path).unwrap();
    wait_until("the hosts file replacement", || {
        query()["result"]["addresses"] == json!(["192.0.2.2"])
    });
    assert_eq!(query()["hosts"]["lines"], json!([1]));
    assert_eq!(daemon.generation(), 1);
    std::fs::remove_file(&path).unwrap();
    wait_until("the hosts file removal", || query()["hosts"].is_null());
    std::fs::write(&path, "192.0.2.3 alias.test\n").unwrap();
    wait_until("the hosts file recreation", || {
        query()["result"]["addresses"] == json!(["192.0.2.3"])
    });

    settings["dns"]["system_hosts"] = json!(false);
    daemon.write_config(&settings);
    daemon.signal(Signal::HUP);
    wait_until("system hosts to be disabled", || daemon.generation() == 2);
    assert!(query()["hosts"].is_null());
    assert!(!check(false).contains("system hosts file"));
}

#[test]
fn changing_an_inbound_type_keeps_its_port() {
    let echo = echo_server();
    let daemon = start_listening(&standard_profile(json!([])));
    let ports = daemon.ports();
    let mut kept = socks5(ports.socks(), echo).unwrap();
    // The same port, now spoken as HTTP: no rebinding, so the apply succeeds.
    let mut changed = standard_device();
    changed["inbounds"][1]["type"] = json!("http");
    changed["inbounds"][1]["listen_port"] = json!(ports.socks);
    daemon.set_device(changed);
    assert_eq!(daemon.listen_addr("socks-in"), ports.socks());
    let info = daemon.json(&["status"]);
    let listener = info["listeners"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["name"] == "socks-in")
        .unwrap();
    assert_eq!(listener["protocol"], "http", "{info}");
    let mut tunnel = http_connect(ports.socks(), echo).unwrap();
    roundtrip(&mut tunnel, b"over http");
    // The flow admitted as SOCKS5 continues.
    roundtrip(&mut kept, b"still socks");
}

#[test]
fn plan_shows_what_the_engine_also_rebuilds() {
    let daemon = start_listening(&standard_profile(json!([])));
    let mut changed = standard_profile(json!([]));
    changed["dns"] = json!({"strategy": "ipv4_only"});
    let file = daemon.write_file("strategy.jsonc", &changed);
    let text = daemon.ok(&["config", "plan", file.to_str().unwrap()]);
    assert!(
        text.contains("also rebuilt by the engine:\n  outbound 'a': dns.strategy changed\n"),
        "{text}"
    );
}

#[test]
fn check_reads_relative_certificate_files_from_the_configuration_directory() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("naive.jsonc");
    std::fs::write(
        &file,
        r#"{
  "nodes": [
    {"type": "naive", "name": "node", "server": "127.0.0.1",
     "tls": {"certificate_path": "certs/ca.pem"}}
  ],
  "final": "node"
}"#,
    )
    .unwrap();
    let out = std::process::Command::new(BIN)
        .args(["config", "check"])
        .arg(&file)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(":4:") && stderr.contains("/nodes/0/tls/certificate_path"),
        "{stderr}"
    );
    let expected = dir.path().join("certs/ca.pem");
    assert!(
        stderr.contains(&format!("cannot read {}", expected.display())),
        "{stderr}"
    );
    // A readable file is also checked for PEM certificates, at the same field.
    std::fs::create_dir(dir.path().join("certs")).unwrap();
    std::fs::write(&expected, "not a certificate").unwrap();
    let out = std::process::Command::new(BIN)
        .args(["config", "check"])
        .arg(&file)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(":4:")
            && stderr.contains("/nodes/0/tls/certificate_path")
            && stderr.contains(&format!("{}: invalid PEM certificate", expected.display())),
        "{stderr}"
    );
}

#[test]
fn events_show_components_the_engine_rebuilds() {
    let daemon = start_listening(&standard_profile(json!([])));
    use std::{
        collections::BTreeSet,
        io::{BufRead, BufReader},
        os::unix::net::UnixStream,
    };
    let mut socket = UnixStream::connect(daemon.socket()).unwrap();
    socket.set_read_timeout(Some(WAIT)).unwrap();
    writeln!(socket, "{}", json!({
        "jsonrpc":"2.0", "id":1, "method":"events.subscribe", "params":{"kinds":["component_rebuilt"]}
    })).unwrap();
    let mut updates = BufReader::new(socket)
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(&line.unwrap()).unwrap());
    assert_eq!(updates.next().unwrap()["result"], json!({}));
    let mut changed = standard_profile(json!([]));
    changed["dns"] = json!({"strategy":"ipv4_only"});
    let file = daemon.write_file("strategy.jsonc", &changed);
    daemon.ok(&["config", "apply", file.to_str().unwrap()]);
    let generation = daemon.generation();
    let mut rebuilt = BTreeSet::new();
    while rebuilt.len() < 2 {
        let notice = updates.next().expect("rebuild event");
        let event = &notice["params"]["event"];
        assert_eq!(event["generation"], generation, "{notice}");
        assert_eq!(event["kind"], "component_rebuilt", "{notice}");
        let rebuild = &event["data"];
        if rebuild["kind"] == "outbound" && matches!(rebuild["name"].as_str(), Some("a" | "b")) {
            assert_eq!(rebuild["reason"], "dns.strategy changed", "{notice}");
            assert!(rebuilt.insert(rebuild["name"].as_str().unwrap().to_owned()));
        }
    }
}
