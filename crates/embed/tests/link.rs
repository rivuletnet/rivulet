//! A phone without a configuration pairs with a computer and follows its
//! configuration before its own engine ever ran, through the embedding
//! interface; then the interface plan and the engine use that configuration.
use rivulet_control::{ErrorCode, Handler, methods::Request};
use rivulet_engine::{Engine, EngineOptions};
use serde_json::{Value, json};
use std::path::Path;

const KEY: &str = "YAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk=";
const PEER: &str = "UkVQTEFDRV9NRV9XSVJFR1VBUkRfUFVCTElDX0tFWV8=";

fn ask(dir: &Path, method: &str, params: &Value) -> Value {
    let text = rivulet_embed::offline_request(
        dir.join("config.jsonc").display().to_string(),
        dir.join("state").display().to_string(),
        dir.join("cache").display().to_string(),
        method.into(),
        params.to_string(),
    );
    serde_json::from_str(&text).unwrap()
}

/// The configuration in a page of `config.get`, which holds all of a small one.
fn view(page: &Value) -> Value {
    assert!(page["next"].is_null(), "{page}");
    serde_json::from_str(page["text"].as_str().unwrap_or_else(|| panic!("{page}"))).unwrap()
}

#[test]
fn a_first_configuration_comes_from_a_paired_computer() {
    let (mac, phone) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let path = mac.path().join("config.jsonc");
    let shared = json!({
        "nodes": [{"type": "http", "name": "tokyo", "server": "192.0.2.1:8080",
                   "password": "hunter2", "username": "me"}],
        "endpoints": [{"type": "wireguard", "name": "office", "peers": [
            {"public_key": PEER, "allowed_ips": ["10.42.0.0/16"]}]}],
        "rules": [{"ip_cidr": "10.42.0.0/16", "to": "office"}],
        "final": "tokyo",
    });
    std::fs::write(&path, shared.to_string()).unwrap();
    let mut options = EngineOptions::new(mac.path().join("state"), mac.path().join("cache"));
    options.config_dir = Some(mac.path().into());
    options.config_file = Some(path);
    std::fs::create_dir(mac.path().join("state")).unwrap();
    std::fs::write(
        mac.path().join("state/device.jsonc"),
        json!({"endpoints": {"office": {"private_key": KEY, "address": ["10.42.0.2/32"]}}})
            .to_string(),
    )
    .unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let engine = runtime
        .block_on(Engine::start_from_file(rivulet_embed::registry(), options))
        .unwrap();
    let pair = Request::parse("link.pair", json!({})).unwrap();
    let code = runtime
        .block_on(engine.handle(pair))
        .and_then(|reply| reply.encode("link.pair"))
        .unwrap();

    let dir = phone.path();
    std::fs::create_dir(dir.join("state")).unwrap();
    std::fs::write(
        dir.join("state/device.jsonc"),
        json!({"tun": {"name": "tun-in", "auto_route": true}, "capture": {}}).to_string(),
    )
    .unwrap();
    let empty = ask(dir, "link.status", &json!({}));
    assert_eq!(empty["result"]["devices"], json!([]), "{empty}");
    let wrong = ask(dir, "link.join", &json!({"code": "hello"}));
    assert_eq!(
        wrong["error"]["reason_code"], "link.code_invalid",
        "{wrong}"
    );
    // What needs the engine says so.
    let pair = ask(dir, "link.pair", &json!({}));
    assert!(pair["error"].is_object(), "{pair}");

    let joined = ask(
        dir,
        "link.join",
        &json!({"code": code["code"], "name": "Pixel", "follow": true}),
    );
    let device = &joined["result"]["device"]["id"];
    assert!(device.is_string(), "{joined}");
    let follow = json!({"device": device, "profile": "默认", "name": "Mac", "select": true});
    let status = ask(dir, "follow.start", &follow);
    assert_eq!(status["result"]["state"], "current", "{status}");
    // The computer's own identity stays there: only what needs one of this
    // device's has to wait for it.
    let file = std::fs::read_to_string(dir.join("profiles/Mac.jsonc")).unwrap();
    let kept = std::fs::read_dir(dir.join("state/link/follow"))
        .unwrap()
        .map(|entry| std::fs::read(entry.unwrap().path()).unwrap_or_default())
        .any(|content| String::from_utf8_lossy(&content).contains(KEY));
    assert!(!kept && !file.contains(KEY));
    // The answer has nothing of the configuration, let alone its password.
    assert!(!status.to_string().contains("hunter2"));
    let again = ask(dir, "follow.start", &follow);
    assert!(again["error"].is_object(), "{again}");

    let list = ask(dir, "profile.list", &json!({}));
    assert_eq!(list["result"][0]["name"], "Mac", "{list}");
    assert_eq!(list["result"].as_array().unwrap().len(), 1, "{list}");

    let anchor = dir.join("config.jsonc").display().to_string();
    let selected = rivulet_embed::selected_config(anchor.clone()).unwrap();
    assert!(selected.ends_with("profiles/Mac.jsonc"), "{selected}");
    // The plan is that of the followed configuration, on this device.
    let state = dir.join("state").display().to_string();
    let plan = rivulet_embed::tun_plan(anchor, state).unwrap().unwrap();
    assert_eq!(plan.name, "tun-in");

    // Endpoints of its own, one of each kind, while the engine is still off.
    let schema = ask(dir, "config.schema", &json!({}));
    assert!(schema["result"].is_object(), "{schema}");
    let read = || {
        let page = ask(dir, "config.get", &json!({}));
        view(&page["result"])
    };
    let view = read();
    assert_eq!(view["file"]["path"], json!(selected), "{view}");
    assert!(view["managed_sections"].is_array(), "{view}");
    let patch = json!([
        {"op": "upsert", "section": "endpoints", "name": "ts",
         "value": {"type": "tailscale", "name": "ts"}},
        {"op": "upsert", "section": "endpoints", "name": "home",
         "value": {"type": "wireguard", "name": "home", "peers": [
             {"public_key": PEER, "allowed_ips": ["10.43.0.0/16"]}]}},
    ]);
    let write = json!({"patch": patch.to_string(), "base_path": view["file"]["path"],
                       "base_generation": view["generation"]});
    let written = ask(dir, "config.write", &write);
    assert!(written["result"].is_object(), "{written}");
    let device = ask(dir, "device.get", &json!({}))["result"].clone();
    let update = |base: &Value| {
        json!({"base_generation": base, "changes": {"endpoints": {
            "home": {"private_key": KEY, "address": ["10.43.0.2/32"]}}}})
    };
    let set = ask(dir, "device.set", &update(&device["generation"]));
    assert!(set["result"].is_object(), "{set}");
    let stale = ask(dir, "device.set", &update(&device["generation"]));
    assert!(stale["error"].is_object(), "{stale}");
    let names = |view: &Value| -> Vec<String> {
        let list = view["config"]["endpoints"].as_array().unwrap();
        let names = list.iter().map(|e| e["name"].as_str().unwrap());
        names.map(str::to_owned).collect()
    };
    let view = read();
    assert_eq!(names(&view), ["office", "ts", "home"], "{view}");
    let status = ask(dir, "follow.status", &json!({}));
    assert_eq!(status["result"]["name"], "Mac", "{status}");
    // The other device's stay as they are, and a wrong one is not written.
    for op in [
        json!({"op": "remove", "section": "endpoints", "name": "office"}),
        json!({"op": "upsert", "section": "endpoints", "name": "bad",
               "value": {"type": "tailscale", "name": "bad", "nonsense": 1}}),
    ] {
        let refused = ask(
            dir,
            "config.write",
            &json!({"patch": json!([op]).to_string()}),
        );
        assert!(refused["error"].is_object(), "{refused}");
    }
    assert_eq!(names(&read()), ["office", "ts", "home"]);
    // The engine starts with them.
    let mut options = EngineOptions::new(dir.join("state"), dir.join("cache"));
    options.config_file = Some(dir.join("config.jsonc"));
    options.config_dir = Some(dir.into());
    let own = runtime
        .block_on(Engine::start_from_file(rivulet_embed::registry(), options))
        .unwrap();
    let get = Request::parse("config.get", json!({})).unwrap();
    let page = runtime
        .block_on(own.handle(get))
        .and_then(|reply| reply.encode("config.get"))
        .unwrap();
    assert_eq!(names(&crate::view(&page)), ["office", "ts", "home"]);
    own.shutdown();
    engine.shutdown();
}

/// Without an engine as with one: a stale base is refused, an endpoint's
/// identity goes with its name, and what cannot be written loses nothing.
#[test]
fn an_endpoints_identity_follows_it_while_nothing_runs() {
    let phone = tempfile::tempdir().unwrap();
    let dir = phone.path();
    let config = json!({"final": "direct", "endpoints": [
        {"type": "wireguard", "name": "home", "peers": [
            {"public_key": PEER, "allowed_ips": ["10.43.0.0/16"]}]}]});
    std::fs::write(dir.join("config.jsonc"), config.to_string()).unwrap();
    let ok = |method: &str, params: Value| {
        let mut answer = ask(dir, method, &params);
        assert!(answer["error"].is_null(), "{method}: {answer}");
        answer["result"].take()
    };
    let refused = |method: &str, params: Value| {
        let answer = ask(dir, method, &params);
        answer["error"]["code"]
            .as_i64()
            .unwrap_or_else(|| panic!("{method}: {answer}"))
    };
    let rename = |from: &str, to: &str| {
        json!([{"op": "rename", "section": "endpoints", "name": from, "to": to}]).to_string()
    };
    let before = view(&ok("config.get", json!({})));
    let identity = json!({"private_key": KEY, "address": ["10.43.0.2/32"]});
    let changes = json!({"endpoints": {"home": identity}});
    let base = ok("device.get", json!({}))["generation"].clone();
    ok(
        "device.set",
        json!({"base_generation": base, "changes": changes}),
    );

    let stale = json!({"patch": rename("home", "house"),
        "base_generation": before["generation"]});
    let conflict = ErrorCode::GenerationConflict as i64;
    assert_eq!(refused("config.write", stale), conflict);
    let elsewhere = json!({"patch": rename("home", "house"), "base_path": "/another"});
    let changed = ErrorCode::FileChanged as i64;
    assert_eq!(refused("config.write", elsewhere), changed);
    let device = ok("device.get", json!({}));
    assert_eq!(device["settings"]["endpoints"], changes["endpoints"]);

    // Another configuration does not change what the selected one runs with.
    ok("profile.create", json!({"name": "other", "from": "默认"}));
    let other = json!({"profile": "other", "patch": rename("home", "house")});
    refused("config.write", other);

    let now = view(&ok("config.get", json!({})));
    let write = json!({"patch": rename("home", "house"),
        "base_generation": now["generation"], "base_path": now["file"]["path"]});
    let written = ok("config.write", write);
    let device = ok("device.get", json!({}));
    assert_eq!(device["settings"]["endpoints"]["house"], identity);
    assert_eq!(device["generation"], written["generation"]);
    assert!(written["generation"].as_u64() > now["generation"].as_u64());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |mode| std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode));
        mode(0o500).unwrap();
        let failed = ask(
            dir,
            "config.write",
            &json!({"patch": rename("house", "flat")}),
        );
        mode(0o700).unwrap();
        assert!(failed["error"].is_object(), "{failed}");
        let config = view(&ok("config.get", json!({})))["config"].take();
        assert_eq!(config["endpoints"][0]["name"], "house");
        let settings = ok("device.get", json!({}))["settings"].take();
        assert_eq!(settings["endpoints"]["house"], identity);
        assert_eq!(settings["endpoints"]["flat"], identity);
    }
}

/// A second provider added while nothing runs: the endpoints of the
/// configuration in use come along, with their identities.
#[test]
fn a_configuration_from_an_address_has_the_endpoints_in_use() {
    use std::io::{Read, Write};
    let phone = tempfile::tempdir().unwrap();
    let dir = phone.path();
    let endpoints = json!([
        {"type": "wireguard", "name": "home", "peers": [
            {"public_key": PEER, "allowed_ips": ["10.43.0.0/16"]}]},
        {"type": "tailscale", "name": "tailnet", "accept_routes": true},
    ]);
    let config = json!({"final": "direct", "endpoints": endpoints});
    std::fs::write(dir.join("config.jsonc"), config.to_string()).unwrap();
    let ok = |method: &str, params: Value| {
        let mut answer = ask(dir, method, &params);
        assert!(answer["error"].is_null(), "{method}: {answer}");
        answer["result"].take()
    };
    let identity = json!({
        "home": {"private_key": KEY, "address": ["10.43.0.2/32"]},
        "tailnet": {"hostname": "phone"},
    });
    let base = ok("device.get", json!({}))["generation"].clone();
    ok(
        "device.set",
        json!({"base_generation": base, "changes": {"endpoints": identity}}),
    );

    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/sub", server.local_addr().unwrap());
    std::thread::spawn(move || {
        let (mut stream, _) = server.accept().unwrap();
        let _ = stream.read(&mut [0; 4096]);
        let body = "proxies:\n  - {name: hk, type: socks5, server: 192.0.2.1, port: 1}\n\
             proxy-groups:\n  - {name: pick, type: select, proxies: [hk]}\n\
             rules:\n  - MATCH,pick\n";
        let head = "HTTP/1.1 200 OK\r\nProfile-Title: airport\r\nConnection: close\r\n";
        let length = body.len();
        write!(stream, "{head}Content-Length: {length}\r\n\r\n{body}").unwrap();
    });
    let made = ok("profile.create", json!({"url": url, "select": true}));
    assert_eq!(made["name"], "airport");
    let view = view(&ok("config.get", json!({})));
    assert_eq!(view["config"]["endpoints"], endpoints);
    assert_eq!(view["config"]["nodes"][0]["name"], "hk");
    assert_eq!(view["file"]["config"]["endpoints"], endpoints);
    let settings = ok("device.get", json!({}))["settings"].take();
    assert_eq!(settings["endpoints"], identity);
    let list = ok("profile.list", json!({}));
    assert_eq!(list[1]["current"], true);
}

/// Both have what one download brought: that it is there a second time is
/// not news about the first.
#[test]
fn a_second_configuration_from_an_address_does_not_update_the_first() {
    use std::io::{Read, Write};
    let phone = tempfile::tempdir().unwrap();
    let dir = phone.path();
    let ok = |method: &str, params: Value| {
        let mut answer = ask(dir, method, &params);
        assert!(answer["error"].is_null(), "{method}: {answer}");
        answer["result"].take()
    };
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/sub", server.local_addr().unwrap());
    std::thread::spawn(move || {
        for (stream, port) in server.incoming().zip([1, 1, 2]) {
            let mut stream = stream.unwrap();
            let _ = stream.read(&mut [0; 4096]);
            let body = format!(
                "proxies:\n  - {{name: hk, type: socks5, server: 192.0.2.1, port: {port}}}\n\
                 proxy-groups:\n  - {{name: pick, type: select, proxies: [hk]}}\n\
                 rules:\n  - MATCH,pick\n"
            );
            let head = "HTTP/1.1 200 OK\r\nConnection: close\r\n";
            let length = body.len();
            write!(stream, "{head}Content-Length: {length}\r\n\r\n{body}").unwrap();
        }
    });
    let create = |name: &str| {
        ok(
            "profile.create",
            json!({"url": url, "name": name, "select": true}),
        );
        // Told apart by the millisecond.
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    let updated = |name: &str| {
        let list = ok("profile.list", json!({}));
        let one = list.as_array().unwrap().iter().find(|p| p["name"] == name);
        one.unwrap()["updated_at_ms"].as_u64().unwrap()
    };
    create("first");
    let before = updated("first");
    create("second");
    assert_eq!(updated("first"), before);
    // Something new is news about all that have it.
    create("third");
    assert!(updated("first") > before);
}
