//! Two kernels and their command lines: pairing, following a configuration
//! and looking at the other device.
mod support;
use serde_json::{Value, json};
use std::time::Duration;
use support::*;

fn node(name: &str) -> Value {
    json!({"type": "socks", "name": name, "server": "192.0.2.1:1080"})
}

fn profile(nodes: &[&str]) -> Value {
    json!({
        "nodes": nodes.iter().map(|name| node(name)).collect::<Vec<_>>(),
        "groups": [{"type": "selector", "name": "Proxy", "members": nodes}],
        "final": "Proxy",
    })
}

fn code(daemon: &Daemon) -> String {
    let code = daemon.json(&["devices", "pair"]);
    code["code"].as_str().unwrap().to_owned()
}

fn members(daemon: &Daemon) -> Value {
    daemon.config()["config"]["groups"][0]["members"].clone()
}

/// A command that must fail, and what it says.
fn refused(daemon: &Daemon, args: &[&str]) -> String {
    let out = daemon.cli(args);
    assert!(!out.status.success(), "{args:?} succeeded");
    String::from_utf8(out.stderr).unwrap()
}

#[test]
fn two_kernels_pair_follow_and_look() {
    let desk = Daemon::start(&profile(&["tokyo", "osaka"]));
    let mut phone = Daemon::start(&json!({"nodes": [node("own")], "final": "own"}));
    let secret = code(&desk);
    let joined = phone.json(&["devices", "join", &secret, "--name", "phone", "--follow"]);
    let host = joined["device"]["name"].as_str().unwrap().to_owned();
    assert!(desk.ok(&["devices", "list"]).contains("phone"));
    let bogus = refused(&phone, &["devices", "join", "https://example.com"]);
    assert!(bogus.contains("not a Rivulet pairing code"), "{bogus}");

    phone.ok(&["follow", "start", &host, "默认", "--name", "desk"]);
    assert!(phone.ok(&["profiles", "list"]).contains("desk"));
    phone.ok(&["profiles", "select", "desk"]);
    assert_eq!(members(&phone), json!(["tokyo", "osaka"]));

    // Added here, and a change over there.
    let ops = json!([
        {"op": "upsert", "section": "nodes", "name": "mine", "value": node("mine")},
        {"op": "upsert", "section": "groups", "name": "Proxy", "value": {
            "type": "selector", "name": "Proxy", "members": ["tokyo", "osaka", "mine"]}},
    ]);
    phone.rpc("config.write", json!({"patch": ops.to_string()}));
    desk.write_config(&profile(&["tokyo", "seoul"]));
    desk.ok(&["config", "apply"]);
    phone.ok(&["follow", "update"]);
    assert_eq!(members(&phone), json!(["tokyo", "seoul", "mine"]));
    let status = phone.ok(&["follow", "status"]);
    assert!(status.contains("up to date"), "{status}");

    // Looking: only once allowed, and only looking.
    let off = refused(&desk, &["--device", "phone", "status"]);
    let [why, next] = &off.lines().collect::<Vec<_>>()[..] else {
        panic!("{off}")
    };
    assert_eq!(*why, "rivulet: phone does not allow access");
    let there = format!("on phone, allow access or run: rivulet devices allow {host}");
    assert_eq!(*next, there);
    phone.ok(&["devices", "allow", &host]);
    wait_until("the phone can be looked at", || {
        desk.cli(&["--device", "phone", "status"]).status.success()
    });
    let nodes = desk.ok(&["--device", "phone", "nodes", "list"]);
    assert!(nodes.contains("mine"), "{nodes}");
    let config = desk.ok(&["--device", "phone", "config", "show"]);
    assert!(config.contains("mine"), "{config}");
    desk.ok(&["--device", "phone", "config", "facts"]);
    refused(&desk, &["--device", "phone", "config", "apply"]);
    refused(&desk, &["--device", "phone", "devices", "allow", &host]);

    // While connected, the phone hears about changes by itself.
    desk.write_config(&profile(&["busan"]));
    desk.ok(&["config", "apply"]);
    wait_until("the change arrives", || {
        members(&phone) == json!(["busan", "mine"])
    });

    // A restart does not end it.
    phone.signal(Signal::TERM);
    phone.wait_exit(Duration::from_secs(20));
    let gone = refused(&desk, &["--device", "phone", "status"]);
    assert!(gone.contains("the kernel on phone stopped"), "{gone}");
    phone.respawn(&[]);
    phone.wait_ready();
    assert_eq!(members(&phone), json!(["busan", "mine"]));
    phone.ok(&["follow", "update"]);
    wait_until("the phone can be looked at again", || {
        desk.cli(&["--device", "phone", "status"]).status.success()
    });

    // The other way: what the phone may see is the desk's to say.
    let off = refused(&phone, &["--device", &host, "status"]);
    assert!(off.contains("does not allow access"), "{off}");
    desk.ok(&["devices", "allow", "phone"]);
    wait_until("the desk can be looked at", || {
        phone.cli(&["--device", &host, "status"]).status.success()
    });

    // Removed, it is refused from then on and keeps what it has.
    desk.ok(&["devices", "rm", "phone"]);
    desk.write_config(&profile(&["other"]));
    desk.ok(&["config", "apply"]);
    phone.cli(&["follow", "update"]);
    assert_eq!(members(&phone), json!(["busan", "mine"]));
    assert!(!desk.ok(&["devices", "list"]).contains("phone"));
    // Nor does the code it used let it in again, while another one waits.
    code(&desk);
    let again = refused(&phone, &["devices", "join", &secret]);
    assert!(again.contains("wrong"), "{again}");

    // Neither the code nor a key is in what the kernels wrote down.
    let secret = secret
        .split("&s=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap();
    for daemon in [&desk, &phone] {
        assert!(!daemon.log().contains(secret), "the code is in the log");
    }
}

/// What happens on the desk is listed on the phone, for as long as the desk
/// allows it.
#[test]
fn what_happens_on_a_paired_device_is_listed_here() {
    let desk = Daemon::start(&profile(&["tokyo", "osaka"]));
    let phone = Daemon::start(&json!({"nodes": [node("own")], "final": "own"}));
    let joined = phone.json(&["devices", "join", &code(&desk), "--name", "phone"]);
    let host = joined["device"]["name"].as_str().unwrap().to_owned();
    let connections = ["--device", &host, "events", "--kind", "flow_opened"];
    let refusal = refused(&phone, &connections);
    assert!(refusal.contains("not told of 'flow_opened'"), "{refusal}");

    let (_events, lines) = phone.stream(&["--device", &host, "events"]);
    let next = |what: &str| {
        let line = lines.recv_timeout(WAIT).unwrap();
        assert!(line.contains(what), "{what}: {line}");
    };
    next("not connected");
    desk.ok(&["devices", "allow", "phone"]);
    next("connected; what happened before is not listed");
    desk.ok(&["groups", "select", "Proxy", "osaka"]);
    next("osaka");

    // The log goes on from what is there already.
    let (_log, entries) = phone.stream(&["--device", &host, "logs", "--follow"]);
    let until = |what: &str| {
        while !entries.recv_timeout(WAIT).expect(what).contains(what) {}
    };
    until("osaka");
    desk.ok(&["groups", "select", "Proxy", "tokyo"]);
    until("tokyo");
    next("tokyo");

    desk.ok(&["devices", "disallow", "phone"]);
    next("does not let this device look at it");
}

/// The desk allows the phone to manage it, then sees what the phone did and
/// undoes it. Everything by the command line, as somebody would.
#[test]
fn a_paired_device_manages_this_one() {
    let mut nodes = profile(&["tokyo", "osaka"]);
    nodes["rules"] = json!([{"domain": ["office.test"], "to": "tokyo"}]);
    let desk = Daemon::start(&nodes);
    let phone = Daemon::start(&json!({"nodes": [node("own")], "final": "own"}));
    let joined = phone.json(&["devices", "join", &code(&desk), "--name", "phone"]);
    let host = joined["device"]["name"].as_str().unwrap().to_owned();
    let on_desk = ["--device", host.as_str()];
    let run = |args: &[&str]| phone.ok(&[&on_desk, args].concat());
    // Refused with a reason and the next step, a line each, and a code.
    let no = |args: &[&str], reason: &str| -> String {
        let said = refused(&phone, &[&on_desk, args].concat());
        assert_eq!(said.lines().count(), 2, "{said}");
        let coded = phone.cli(&[&on_desk, args, &["--json"]].concat());
        let coded: Value = serde_json::from_slice(&coded.stderr).unwrap();
        assert_eq!(coded["error"]["reason_code"], reason, "{coded}");
        said
    };
    let osaka = ["groups", "select", "Proxy", "osaka"];
    let selected = || desk.ok(&["groups", "list"]);

    no(&osaka, "link.access_off");
    desk.ok(&["devices", "allow", "phone"]);
    wait_until("the desk can be looked at", || {
        phone.cli(&["--device", &host, "status"]).status.success()
    });
    let said = no(&osaka, "link.manage_off");
    assert!(
        said.contains("rivulet devices allow-manage phone"),
        "{said}"
    );
    no(&["profiles", "list"], "link.manage_off");
    // Not the phone's to say.
    refused(
        &phone,
        &["--device", &host, "devices", "allow-manage", "phone"],
    );

    // Asked first what it can do then, which nobody can answer here.
    let unasked = refused(&desk, &["devices", "allow-manage", "phone"]);
    assert!(unasked.contains("use --yes"), "{unasked}");
    refused(&desk, &["devices", "allow-manage", "nobody"]);
    assert!(!desk.ok(&["devices", "list"]).contains("manage"));
    desk.ok(&["devices", "allow-manage", "phone", "--yes"]);
    wait_until("the phone hears of it", || {
        phone.ok(&["devices", "list"]).contains("manage")
    });
    run(&osaka);
    assert!(selected().contains("osaka"), "{}", selected());
    let rule = |domain: &str| {
        json!([{"op": "insert_rule", "section": "rules", "before": 0,
            "value": {"domain": [domain], "to": "osaka"}}])
        .to_string()
    };
    run(&["config", "edit", "--inline", &rule("written.test")]);
    run(&[
        "overlays",
        "add",
        "--for",
        "10m",
        "--inline",
        &rule("passing.test"),
    ]);
    let rules = || desk.config()["config"]["rules"].to_string();
    assert!(rules().contains("written.test"), "{}", rules());
    assert!(rules().contains("passing.test"), "{}", rules());

    desk.ok(&["profiles", "add", "travel"]);
    assert!(run(&["profiles", "list"]).contains("travel"));
    run(&["profiles", "select", "travel"]);
    assert_eq!(desk.json(&["status"])["profile"]["name"], "travel");

    // More than nodes, rules and the profile is not the phone's to change.
    let add = json!([{"op": "upsert", "section": "nodes", "name": "mine", "value": node("mine")}]);
    no(
        &["config", "edit", "--inline", &add.to_string()],
        "link.rules_only",
    );
    no(&["config", "apply"], "link.read_only");

    // The desk hears of all of it, and undoes it: the last, then the rest.
    let undo = |what: &str| {
        let list = desk.ok(&["changes", "list"]);
        assert!(list.contains("phone") && list.contains(what), "{list}");
        desk.ok(&["changes", "undo"]);
    };
    undo("profile travel");
    assert_ne!(desk.json(&["status"])["profile"]["name"], "travel");
    undo("temporary rules (1), Proxy: osaka");
    assert!(!rules().contains("written.test"), "{}", rules());
    assert!(!rules().contains("passing.test"), "{}", rules());
    refused(&desk, &["changes", "undo"]);

    // Taken back, it holds at once.
    desk.ok(&["devices", "allow", "phone"]);
    no(&osaka, "link.manage_off");
    desk.ok(&["devices", "disallow", "phone"]);
    refused(&phone, &["--device", &host, "status"]);
}

/// A code nobody used ends by itself; what a device may does not.
#[test]
fn time_ends_a_code() {
    let desk = Daemon::start(&profile(&["tokyo"]));
    let phone = Daemon::start(&json!({"nodes": [node("own")], "final": "own"}));
    let joined = phone.json(&["devices", "join", &code(&desk), "--name", "phone"]);
    let host = joined["device"]["id"].as_str().unwrap().to_owned();
    phone.rpc("link.allow", json!({"device": host}));
    wait_until("the phone can be looked at", || {
        desk.cli(&["--device", "phone", "status"]).status.success()
    });
    let late = desk.rpc("link.pair", json!({"ttl_s": 30}))["code"].clone();
    std::thread::sleep(Duration::from_secs(31));
    let late = refused(&phone, &["devices", "join", late.as_str().unwrap()]);
    assert!(late.contains("expired"), "{late}");
    desk.ok(&["--device", "phone", "status"]);
}

/// Two computers away from each other's network, with Tailscale's own client
/// on both and no Tailscale endpoint in Rivulet: they meet through that
/// client's interface.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs root; run by scripts/check.sh --root"]
fn two_computers_meet_through_another_tailscale_client() {
    use std::sync::mpsc;
    const RESOLV: &str = "nameserver 127.0.0.54\n";
    fn ip(args: &[&str]) {
        let out = std::process::Command::new("ip").args(args).output();
        let out = out.unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "ip {args:?}: {said}");
    }
    fn tailnet(interface: &str, address: &str) {
        ip(&["addr", "add", address, "dev", interface]);
        ip(&["link", "set", interface, "up"]);
        ip(&["route", "add", "100.64.0.0/10", "dev", interface]);
    }
    netns::isolated(RESOLV, || {
        let (tid, away) = mpsc::channel();
        let (send, code_shown) = mpsc::channel::<String>();
        let book = netns::spawn(RESOLV, move || {
            let own = rustix::thread::gettid().as_raw_nonzero().get();
            tid.send(own).unwrap();
            let secret = code_shown.recv().unwrap();
            tailnet("ts1", "100.100.7.2/32");
            let book = Daemon::start(&json!({"nodes": [node("own")], "final": "own"}));
            let joined = book.json(&["devices", "join", &secret, "--name", "book", "--follow"]);
            assert_eq!(joined["device"]["via"], "tailnet");
            let host = joined["device"]["id"].as_str().unwrap().to_owned();
            book.ok(&["follow", "start", &host, "默认", "--name", "desk"]);
            book.ok(&["profiles", "select", "desk"]);
            assert_eq!(members(&book), json!(["tokyo"]));
        });
        let away = away.recv().unwrap().to_string();
        ip(&["link", "add", "ts0", "type", "veth", "peer", "name", "ts1"]);
        ip(&["link", "set", "ts1", "netns", &away]);
        tailnet("ts0", "100.100.7.1/32");
        let desk = Daemon::start(&profile(&["tokyo"]));
        send.send(code(&desk)).unwrap();
        book.join().unwrap_or_else(|e| std::panic::resume_unwind(e));
    });
}
