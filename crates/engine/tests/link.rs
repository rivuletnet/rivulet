//! Two engines, one of them a phone: pairing, following a configuration,
//! and what a device without leave cannot do.
mod support;
use rivulet_control::{
    ErrorCode, Event, EventKind, EventSource, Handler, ReasonCode, RpcError, Update,
    methods::Request,
    types::{
        FollowAdded, FollowState, FollowStatus, LinkJoined, LinkProfile, LinkRole, LinkState,
        LinkStatus, ProfileInfo,
    },
};
use rivulet_engine::{Engine, EngineOptions, Platform, PlatformNetwork, Registry};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc, time::Duration};
use support::{Hub, options, write_device};
use tempfile::TempDir;

/// Checks and pairings wait for connections.
const WAIT: Duration = Duration::from_secs(20);

struct Kernel {
    dir: TempDir,
    hub: Arc<Hub>,
    engine: Engine,
}

fn file(dir: &TempDir) -> PathBuf {
    dir.path().join("rivulet.jsonc")
}

fn phone_options(dir: &TempDir) -> EngineOptions {
    let mut options = options(dir);
    options.config_file = Some(file(dir));
    options.platform = Some(Platform::new(
        Arc::new(|_| Ok(())),
        None,
        PlatformNetwork::default(),
    ));
    options
}

/// The computer also speaks HTTP to its nodes.
fn host_registry(hub: &Arc<Hub>) -> Registry {
    let mut registry = hub.registry();
    registry
        .register_outbound(rivulet_proto_http::HttpOutboundFactory)
        .unwrap();
    registry
}

fn host_options(dir: &TempDir) -> EngineOptions {
    let mut options = options(dir);
    options.config_file = Some(file(dir));
    options
}

async fn start(registry: Registry, options: EngineOptions, config: &Value) -> Engine {
    let path = options.config_file.clone().unwrap();
    std::fs::write(&path, config.to_string()).unwrap();
    Engine::start_from_file(registry, options).await.unwrap()
}

async fn host(config: &Value) -> Kernel {
    let (dir, hub) = (tempfile::tempdir().unwrap(), Hub::new());
    let engine = start(host_registry(&hub), host_options(&dir), config).await;
    Kernel { dir, hub, engine }
}

async fn phone() -> Kernel {
    let (dir, hub) = (tempfile::tempdir().unwrap(), Hub::new());
    let config = json!({"nodes": [node("own")], "final": "own"});
    let engine = start(hub.registry(), phone_options(&dir), &config).await;
    Kernel { dir, hub, engine }
}

fn node(name: &str) -> Value {
    json!({"type": "fake", "name": name, "label": name})
}

fn shared(nodes: &[&str]) -> Value {
    json!({
        "nodes": nodes.iter().map(|name| node(name)).collect::<Vec<_>>(),
        "groups": [{"type": "selector", "name": "Proxy", "members": nodes}],
        "final": "Proxy",
    })
}

impl Kernel {
    async fn call(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        let reply = self.engine.handle(Request::parse(method, params)?).await?;
        reply.encode(method)
    }

    async fn get<T: serde::de::DeserializeOwned>(&self, method: &str, params: Value) -> T {
        let value = self.call(method, params).await;
        serde_json::from_value(value.unwrap_or_else(|e| panic!("{method}: {e:?}"))).unwrap()
    }

    async fn code(&self) -> String {
        let code: Value = self.get("link.pair", json!({})).await;
        code["code"].as_str().unwrap().to_owned()
    }

    async fn links(&self) -> LinkStatus {
        self.get("link.status", json!({})).await
    }

    async fn follow(&self) -> Option<FollowStatus> {
        self.get("follow.status", json!({})).await
    }

    async fn write(&self, config: &Value) {
        let params = json!({"config": config.to_string()});
        self.call("config.write", params).await.unwrap();
    }

    async fn patch(&self, ops: Value) -> Result<Value, RpcError> {
        self.call("config.write", json!({"patch": ops.to_string()}))
            .await
    }

    fn members(&self) -> Vec<String> {
        let config = self.engine.snapshot().config().value().clone();
        let group = config["groups"][0]["members"].as_array().cloned();
        group
            .unwrap_or_default()
            .iter()
            .map(|m| m.as_str().unwrap().to_owned())
            .collect()
    }

    /// A check makes a connection of its own; this waits for the one that is
    /// kept while a host may look.
    async fn until_it_stays_connected(&self) {
        let times = std::cell::Cell::new(0);
        let stays = async |kernel: &Kernel| {
            let connected = kernel.links().await.devices[0].state == LinkState::Connected;
            times.set(if connected { times.get() + 1 } else { 0 });
            times.get() == 20
        };
        self.until("it stays connected", stays).await;
    }

    async fn until(&self, what: &str, done: impl AsyncFn(&Self) -> bool) {
        let wait = async {
            while !done(self).await {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        if tokio::time::timeout(WAIT, wait).await.is_err() {
            panic!("{what}: {:?} {:?}", self.follow().await, self.links().await);
        }
    }
}

/// A computer and a phone that follows its configuration.
async fn following(config: &Value) -> (Kernel, Kernel) {
    let (mac, phone) = (host(config).await, phone().await);
    let code = json!({"code": mac.code().await, "name": "Pixel", "follow": true});
    let joined: LinkJoined = phone.get("link.join", code).await;
    let params =
        json!({"device": joined.device.id, "profile": "默认", "name": "Mac", "select": true});
    let status: FollowStatus = phone.get("follow.start", params).await;
    assert_eq!(status.state, FollowState::Current);
    (mac, phone)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_pairs_and_follows() {
    let (mac, phone) = (host(&shared(&["a", "b"])).await, phone().await);
    assert_eq!(mac.links().await.listener, None, "nobody to listen for");

    let code = mac.code().await;
    assert!(mac.links().await.listener.unwrap().port.is_some());
    let joined: LinkJoined = phone
        .get(
            "link.join",
            json!({"code": code, "name": "Pixel", "follow": true}),
        )
        .await;
    assert_eq!(joined.profiles.len(), 1);
    assert!(joined.profiles[0].current);
    let known = mac.links().await;
    assert_eq!(known.devices.len(), 1);
    assert_eq!(known.devices[0].name, "Pixel");

    // Following alone changes nothing about what is in use.
    let id = joined.device.id;
    let params = json!({"device": id, "profile": "默认", "name": "Mac"});
    let status: FollowStatus = phone.get("follow.start", params).await;
    assert_eq!(status.state, FollowState::Current);
    assert_eq!(phone.engine.snapshot().config().value()["final"], "own");
    let profiles: Vec<ProfileInfo> = phone.get("profile.list", json!({})).await;
    let mine = profiles.iter().find(|p| p.name == "Mac").unwrap();
    assert_eq!(mine.follows.as_ref().unwrap().device, id);
    let offers: Vec<LinkProfile> = phone.get("link.profiles", json!({"device": id})).await;
    assert_eq!(offers[0].followed_by.as_deref(), Some("Mac"));

    phone
        .call("profile.switch", json!({"name": "Mac"}))
        .await
        .unwrap();
    assert_eq!(phone.members(), ["a", "b"]);

    // What the phone adds stays on the phone, through versions of the host.
    let member = json!([
        {"op": "upsert", "section": "nodes", "name": "mine", "value": node("mine")},
        {"op": "upsert", "section": "groups", "name": "Proxy", "value":
            {"type": "selector", "name": "Proxy", "members": ["a", "b", "mine"]}},
    ]);
    phone.patch(member).await.unwrap();
    assert_eq!(phone.members(), ["a", "b", "mine"]);
    mac.write(&shared(&["a", "c"])).await;
    let _: FollowStatus = phone.get("follow.update", json!({})).await;
    assert_eq!(phone.members(), ["a", "c", "mine"]);
    assert_eq!(mac.members(), ["a", "c"], "nothing is written back");

    // What comes from the host is changed there.
    let theirs = json!([{"op": "remove", "section": "nodes", "name": "a"}]);
    let theirs = [
        theirs,
        json!([{"op": "set_rule_block", "section": "rules", "first": 0, "above": "mine"}]),
    ];
    for change in theirs {
        let refused = phone.patch(change).await.unwrap_err();
        assert_eq!(
            refused.data.unwrap()["diagnostics"][0]["code"],
            "follow.read_only"
        );
    }
    assert_eq!(phone.members(), ["a", "c", "mine"]);
}

/// They are read from the text of the host, also while another
/// configuration is in use, here and there.
#[tokio::test(flavor = "multi_thread")]
async fn the_comments_of_rules_come_along() {
    let (mac, phone) = following(&shared(&["a"])).await;
    let rule = json!([{"op": "insert_rule", "section": "rules", "comment": "公司\n内网",
        "value": {"domain": ["office.test"], "to": "a"}}]);
    mac.patch(rule).await.unwrap();
    let status: FollowStatus = phone.get("follow.update", json!({})).await;
    assert_eq!(status.state, FollowState::Current);
    // What is added here is not in the text of the host.
    let own = json!([{"op": "upsert", "section": "nodes", "name": "mine", "value": node("mine")}]);
    phone.patch(own).await.unwrap();
    let comments = async |kernel: &Kernel, query: Value| {
        let page: Value = kernel.get("config.get", query).await;
        let view: Value = serde_json::from_str(page["text"].as_str().unwrap()).unwrap();
        view.get("rule_comments").cloned()
    };
    let text = "公司\n内网";
    let expected = Some(json!([{"index": 0, "text": text, "beside": text}]));
    assert_eq!(comments(&mac, json!({})).await, expected);
    assert_eq!(comments(&phone, json!({})).await, expected);
    let other = json!({"name": "默认"});
    phone.call("profile.switch", other).await.unwrap();
    assert_eq!(comments(&phone, json!({})).await, None);
    let named = json!({"profile": "Mac"});
    assert_eq!(comments(&phone, named.clone()).await, expected);
    phone
        .call("profile.switch", json!({"name": "Mac"}))
        .await
        .unwrap();
    assert_eq!(comments(&phone, named).await, expected);

    // So does what is said of several, and a rule of this device joins them.
    let rules = r#""rules": [
        // office
        {"domain": ["office.test"], "to": "a"},
        {"domain": ["print.test"], "to": "a"}
    ], "nodes""#;
    let text = shared(&["a"]).to_string().replacen("\"nodes\"", rules, 1);
    mac.call("config.write", json!({"config": text}))
        .await
        .unwrap();
    let _: FollowStatus = phone.get("follow.update", json!({})).await;
    let rule = json!([{"op": "insert_rule", "section": "rules", "before": 0,
        "value": {"domain": ["here.test"], "to": "a"}}]);
    let overlay = json!({"patch": rule.to_string()});
    phone.call("overlay.add", overlay).await.unwrap();
    let page: Value = phone.get("config.get", json!({})).await;
    let view: Value = serde_json::from_str(page["text"].as_str().unwrap()).unwrap();
    assert_eq!(view["config"]["rules"][0]["domain"][0], "here.test");
    assert_eq!(
        view["rule_blocks"],
        json!([{"first": 0, "above": "office"}])
    );
    assert_eq!(view.get("rule_comments"), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_version_that_does_not_work_here_is_not_used() {
    let (mac, phone) = following(&shared(&["a"])).await;
    let good = phone.follow().await.unwrap().version.unwrap().id;
    let mut bad = shared(&["a"]);
    bad["nodes"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type": "http", "name": "h", "server": "192.0.2.1:8080"}));
    mac.write(&bad).await;
    let status: FollowStatus = phone.get("follow.update", json!({})).await;
    assert_eq!(status.state, FollowState::Refused);
    assert_eq!(status.version.unwrap().id, good);
    assert!(status.refused.is_some());
    let why = status.problem.unwrap().details.unwrap();
    assert_eq!(why.code, ReasonCode::FollowInvalid);
    assert_eq!(phone.members(), ["a"]);

    mac.write(&shared(&["a", "b"])).await;
    let status: FollowStatus = phone.get("follow.update", json!({})).await;
    assert_eq!(status.state, FollowState::Current);
    assert_eq!(phone.members(), ["a", "b"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn additions_that_clash_are_left_out_and_come_back() {
    let (mac, phone) = following(&shared(&["a"])).await;
    let ops = json!([
        {"op": "upsert", "section": "nodes", "name": "mine", "value": node("mine")},
        {"op": "upsert", "section": "groups", "name": "Proxy", "value":
            {"type": "selector", "name": "Proxy", "members": ["a", "mine"]}},
    ]);
    phone.patch(ops).await.unwrap();

    // The host takes the name.
    mac.write(&shared(&["a", "mine"])).await;
    let status: FollowStatus = phone.get("follow.update", json!({})).await;
    assert_eq!(status.state, FollowState::Current);
    assert_eq!(status.left_out.len(), 1, "{status:?}");
    assert_eq!(phone.members(), ["a", "mine"]);

    // The group is gone.
    mac.write(&json!({"nodes": [node("a")], "final": "a"}))
        .await;
    let status: FollowStatus = phone.get("follow.update", json!({})).await;
    assert_eq!(status.state, FollowState::Current);
    assert_eq!(status.left_out.len(), 1, "{status:?}");

    mac.write(&shared(&["a"])).await;
    let status: FollowStatus = phone.get("follow.update", json!({})).await;
    assert_eq!(status.left_out, []);
    assert_eq!(phone.members(), ["a", "mine"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn endpoints_added_here_stay_beside_theirs() {
    let endpoint = |name: &str| json!({"type": "fake", "name": name, "label": name});
    let mut config = shared(&["a"]);
    config["endpoints"] = json!([endpoint("ts")]);
    let (mac, phone) = following(&config).await;
    let add = json!([
        {"op": "upsert", "section": "endpoints", "name": "mine", "value": endpoint("mine")},
    ]);
    phone.patch(add).await.unwrap();
    let endpoints = || {
        let config = phone.engine.snapshot().config().value().clone();
        let names = config["endpoints"].as_array().unwrap().iter();
        names
            .map(|e| e["name"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(endpoints(), ["ts", "mine"]);
    let theirs = json!([{"op": "remove", "section": "endpoints", "name": "ts"}]);
    assert!(phone.patch(theirs).await.is_err());

    // The host takes the name, changes something else, and gives it back.
    let mut taken = config.clone();
    taken["endpoints"][0] = endpoint("mine");
    mac.write(&taken).await;
    let status: FollowStatus = phone.get("follow.update", json!({})).await;
    assert_eq!(status.left_out.len(), 1, "{status:?}");
    assert_eq!(status.left_out[0].kind, FollowAdded::Endpoint);
    assert_eq!(endpoints(), ["mine"]);
    config["nodes"] = json!([node("a"), node("b")]);
    mac.write(&config).await;
    let status: FollowStatus = phone.get("follow.update", json!({})).await;
    assert_eq!(status.left_out, []);
    assert_eq!(endpoints(), ["ts", "mine"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_code_is_good_once_and_wrong_ones_end_it() {
    let (mac, one, two) = (host(&shared(&["a"])).await, phone().await, phone().await);
    let code = mac.code().await;
    let _: LinkJoined = one.get("link.join", json!({"code": code})).await;
    let error = two
        .call("link.join", json!({"code": code}))
        .await
        .unwrap_err();
    assert_eq!(error.reason_code, Some(ReasonCode::LinkCodeUsed));

    // Guesses: the same code with other secrets.
    let code = mac.code().await;
    let (head, tail) = code.split_once("&s=").unwrap();
    let wrong = format!("{head}&s=AAAAAAAAAAAAAAAAAAAAAA{}", &tail[22..]);
    for _ in 0..5 {
        let error = two
            .call("link.join", json!({"code": wrong}))
            .await
            .unwrap_err();
        assert_eq!(error.reason_code, Some(ReasonCode::LinkCodeRefused));
    }
    let error = two
        .call("link.join", json!({"code": code}))
        .await
        .unwrap_err();
    assert_eq!(error.reason_code, Some(ReasonCode::LinkCodeRefused));
    assert_eq!(mac.links().await.devices.len(), 1);

    // One taken back.
    let code = mac.code().await;
    mac.call("link.cancel_pairing", json!({})).await.unwrap();
    let error = two
        .call("link.join", json!({"code": code}))
        .await
        .unwrap_err();
    assert!(error.reason_code.is_some(), "{error:?}");
    assert_eq!(mac.links().await.devices.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removed_device_is_refused_at_once() {
    let (mac, phone) = following(&shared(&["a"])).await;
    let other = self::phone().await;
    let _: LinkJoined = other
        .get(
            "link.join",
            json!({"code": mac.code().await, "name": "Other"}),
        )
        .await;
    let remove = async |device| {
        let params = json!({"device": device});
        mac.call("link.remove", params).await.unwrap();
    };
    remove("Pixel").await;
    mac.write(&shared(&["a", "b"])).await;
    let status: FollowStatus = phone.get("follow.update", json!({})).await;
    assert_eq!(status.state, FollowState::Unpaired);
    let why = status.problem.unwrap().details.unwrap().code;
    assert_eq!(why, ReasonCode::LinkRemoved);
    assert_eq!(phone.members(), ["a"], "what it has still works");

    // The last one hears it too, as soon as somebody looks at the paired
    // devices there: it follows nothing and was not connected.
    remove("Other").await;
    other
        .until("it knows that it was removed", async |other| {
            other.links().await.devices[0].state == LinkState::Removed
        })
        .await;
}

/// The phone learns that it was removed over the connection it keeps, stops
/// letting the host look, and goes on where it was once they pair again.
#[tokio::test(flavor = "multi_thread")]
async fn a_removed_phone_says_so_and_closes_what_it_allowed() {
    let (mac, phone) = following(&shared(&["a"])).await;
    let host = phone.links().await.devices[0].id.clone();
    let allow = json!({"device": host});
    phone.call("link.allow", allow).await.unwrap();
    mac.asked("Pixel", None).await;
    phone.until_it_stays_connected().await;
    let mut events = phone
        .engine
        .events()
        .subscribe(&[rivulet_control::EventKind::FollowChanged]);
    mac.call("link.remove", json!({"device": "Pixel"}))
        .await
        .unwrap();
    phone
        .until("the phone knows", async |phone| {
            phone.follow().await.unwrap().state == FollowState::Unpaired
        })
        .await;
    assert_eq!(phone.links().await.devices[0].access, None);
    assert!(!mac.links().await.devices.iter().any(|d| d.lets_look));
    tokio::time::timeout(WAIT, events.recv())
        .await
        .expect("the App hears of it");
    let status: FollowStatus = phone.get("follow.update", json!({})).await;
    assert_eq!(status.state, FollowState::Unpaired);
    let device = json!({"device": host});
    let error = phone.call("link.profiles", device).await.unwrap_err();
    assert_eq!(error.reason_code, Some(ReasonCode::LinkRemoved));
    let state = phone.links().await.devices[0].state;
    assert_eq!(state, LinkState::Removed);

    let code = json!({"code": mac.code().await, "name": "Pixel"});
    let _: LinkJoined = phone.get("link.join", code).await;
    phone
        .until("it follows again", async |phone| {
            phone.follow().await.unwrap().state == FollowState::Current
        })
        .await;
    assert_eq!(phone.links().await.devices[0].access, None);
}

/// The host knows what a device follows until the device says otherwise.
#[tokio::test(flavor = "multi_thread")]
async fn a_host_knows_what_is_followed() {
    let (mac, phone) = following(&shared(&["a"])).await;
    let host = phone.links().await.devices[0].id.clone();
    let follows = async |mac: &Kernel| mac.links().await.devices[0].follows.clone();
    let followed = Some("默认".to_owned());
    assert_eq!(follows(&mac).await, followed);
    // Asking for something else says nothing about it,
    let device = json!({"device": host});
    let _: Vec<LinkProfile> = phone.get("link.profiles", device.clone()).await;
    assert_eq!(follows(&mac).await, followed);
    let allow = json!({"device": host});
    phone.call("link.allow", allow).await.unwrap();
    mac.asked("Pixel", None).await;
    assert_eq!(follows(&mac).await, followed);
    // but that it ended does, over a connection there is
    let stop = json!({"name": "Mac"});
    phone.call("follow.stop", stop).await.unwrap();
    let none = async |mac: &Kernel| follows(mac).await.is_none();
    mac.until("the host hears", none).await;
    phone.call("link.disallow", device).await.unwrap();
    // or one made for it.
    let again = json!({"device": host, "profile": "默认", "name": "Again"});
    let _: FollowStatus = phone.get("follow.start", again).await;
    assert_eq!(follows(&mac).await, followed);
    let delete = json!({"name": "Again"});
    phone.call("profile.delete", delete).await.unwrap();
    mac.until("the host hears again", none).await;
}

/// The startup configuration of the host gets a name after it is followed:
/// what follows it goes on, by the new name.
#[tokio::test(flavor = "multi_thread")]
async fn a_followed_startup_configuration_gets_a_name() {
    let (mac, phone) = following(&shared(&["a"])).await;
    let rename = json!({"name": "默认", "new_name": "Airport"});
    mac.call("profile.rename", rename).await.unwrap();
    let write = json!([{"op": "upsert", "section": "nodes", "name": "a", "value": node("a")},
        {"op": "upsert", "section": "nodes", "name": "b", "value": node("b")}]);
    let write = json!({"patch": write.to_string()});
    mac.call("config.write", write).await.unwrap();
    let status: FollowStatus = phone.get("follow.update", json!({})).await;
    assert_eq!(status.state, FollowState::Current);
    assert_eq!(status.source.profile, "Airport");
    let heard =
        async |mac: &Kernel| mac.links().await.devices[0].follows.as_deref() == Some("Airport");
    mac.until("the host hears the new name", heard).await;
    // A new one here is called as it is there.
    let host = json!({"device": phone.links().await.devices[0].id});
    let offers: Vec<LinkProfile> = phone.get("link.profiles", host.clone()).await;
    assert_eq!(offers[0].name, "Airport");
    let again = json!({"device": host["device"], "profile": "Airport"});
    let status: FollowStatus = phone.get("follow.start", again).await;
    assert_eq!(status.name, "Airport");
}

/// A configuration made while following has the endpoints added here, not
/// those of the other device.
#[tokio::test(flavor = "multi_thread")]
async fn a_configuration_made_while_following_has_only_the_endpoints_added_here() {
    let endpoint =
        |name: &str| json!({"type": "fake", "name": name, "listen": name, "label": name});
    let mut config = shared(&["a"]);
    config["endpoints"] = json!([endpoint("theirs")]);
    config["final"] = json!("direct");
    let (_mac, phone) = following(&config).await;
    let add = json!([{"op": "upsert", "section": "endpoints", "name": "mine",
        "value": endpoint("mine")}]);
    let add = json!({"patch": add.to_string()});
    phone.call("config.write", add).await.unwrap();

    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/sub", server.local_addr().unwrap());
    tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (mut stream, _) = server.accept().await.unwrap();
        let _ = stream.read(&mut [0; 4096]).await;
        let body = "rules: ['MATCH,DIRECT']";
        let answer = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(answer.as_bytes()).await.unwrap();
    });
    let new = json!({"url": url, "name": "airport", "select": true});
    phone.call("profile.create", new).await.unwrap();
    let file = phone.engine.config_view().file.config;
    assert_eq!(file["endpoints"], json!([endpoint("mine")]));
    assert_eq!(file.get("follow"), None);
}

/// Also when it began over a connection there was, which says less about
/// the phone than a new one.
#[tokio::test(flavor = "multi_thread")]
async fn a_host_hears_that_following_ended_that_began_over_a_kept_connection() {
    let (mac, phone) = (host(&shared(&["a"])).await, phone().await);
    let code = json!({"code": mac.code().await, "name": "Pixel", "follow": true});
    let joined: LinkJoined = phone.get("link.join", code).await;
    let host = joined.device.id;
    let allow = json!({"device": host});
    phone.call("link.allow", allow).await.unwrap();
    mac.asked("Pixel", None).await;
    let follows = async |mac: &Kernel| mac.links().await.devices[0].follows.clone();
    for _ in 0..3 {
        let start = json!({"device": host, "profile": "默认", "name": "Mac"});
        let _: FollowStatus = phone.get("follow.start", start).await;
        assert_eq!(follows(&mac).await.as_deref(), Some("默认"));
        let delete = json!({"name": "Mac"});
        phone.call("profile.delete", delete).await.unwrap();
        mac.until("the host hears", async |mac| follows(mac).await.is_none())
            .await;
    }
}

/// However short: nothing tells the phone how long it was away.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_made_while_the_phone_slept_a_moment_arrives() {
    let (mac, phone) = following(&shared(&["a"])).await;
    let host = phone.links().await.devices[0].id.clone();
    let allow = json!({"device": host});
    phone.call("link.allow", allow).await.unwrap();
    mac.asked("Pixel", None).await;
    let asleep = phone.engine.platform_will_sleep();
    let gone = Some(ReasonCode::LinkDeviceAsleep);
    mac.asked("Pixel", gone).await;
    drop(asleep);
    mac.write(&shared(&["a", "b"])).await;
    phone.engine.platform_did_wake();
    phone
        .until("the change arrives", async |phone| {
            phone.members() == ["a", "b"]
        })
        .await;
}

/// On a phone the App pairs while the kernel runs in another process.
#[tokio::test(flavor = "multi_thread")]
async fn an_app_and_its_kernel_keep_each_others_changes() {
    let (mac, phone) = following(&shared(&["a"])).await;
    let desk = host(&shared(&["d"])).await;
    let state = phone.dir.path().join("state");
    let app = async |method: &str, params: Value| {
        let (file, registry) = (file(&phone.dir), phone.hub.registry());
        rivulet_engine::offline_request(
            &file,
            &state,
            &phone.dir.path().join("cache"),
            &registry,
            method,
            params,
        )
        .await
        .unwrap()
    };
    let first = phone.links().await.devices[0].id.clone();
    let joined = app(
        "link.join",
        json!({"code": desk.code().await, "follow": true}),
    )
    .await;
    let second = joined["device"]["id"].as_str().unwrap();
    assert_eq!(phone.links().await.devices.len(), 2, "the kernel sees it");
    let rename = |device: &str, name: &str| json!({"device": device, "name": name});
    phone
        .call("link.rename", rename(&first, "Studio"))
        .await
        .unwrap();
    app("link.rename", rename(second, "Desk")).await;
    let _: FollowStatus = phone.get("follow.update", json!({})).await;
    let names = |status: LinkStatus| -> Vec<_> {
        let devices = status.devices.into_iter();
        devices.map(|device| device.name).collect()
    };
    assert_eq!(names(phone.links().await), ["Studio", "Desk"]);
    let seen = serde_json::from_value(app("link.status", json!({})).await).unwrap();
    assert_eq!(names(seen), ["Studio", "Desk"]);

    // The kernel can use what the App paired, and lets go of what it removed.
    let device = json!({"device": second});
    let offers: Vec<LinkProfile> = phone.get("link.profiles", device).await;
    assert_eq!(offers.len(), 1);
    let allow = json!({"device": first});
    phone.call("link.allow", allow).await.unwrap();
    mac.asked("Pixel", None).await;
    app("link.remove", json!({"device": first})).await;
    assert_eq!(phone.follow().await.unwrap().state, FollowState::Unpaired);
    mac.asked("Pixel", Some(ReasonCode::LinkRemoved)).await;
}

/// Somebody at the host's address who proves nothing cannot make the phone
/// believe that it was removed.
#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_without_a_key_is_not_a_removal() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (mac, phone) = following(&shared(&["a"])).await;
    let port = mac.links().await.listener.unwrap().port.unwrap();
    mac.engine.leave_links().await;
    mac.engine.shutdown();
    let bind = async || {
        for _ in 0..100 {
            match tokio::net::TcpListener::bind(("0.0.0.0", port)).await {
                Ok(listener) => return listener,
                Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        }
        panic!("the port stays taken");
    };
    let listener = bind().await;
    let (tx, mut asked) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let _ = tx.send(());
            let _ = stream.read(&mut [0; 4096]).await;
            // The TLS alert `access_denied`, in the clear.
            let _ = stream.write_all(&[21, 3, 3, 0, 2, 2, 49]).await;
        }
    });
    let status: FollowStatus = phone.get("follow.update", json!({})).await;
    asked.try_recv().expect("the impostor was asked");
    assert_eq!(status.state, FollowState::Unreachable);
}

/// A configuration larger than a control message, there and back.
#[tokio::test(flavor = "multi_thread")]
async fn thousands_of_nodes_are_followed_and_looked_at() {
    use rivulet_control::{DEFAULT_MESSAGE_LIMIT, types::ConfigPages};
    let mut config = json!({"final": "Proxy"});
    let names: Vec<_> = (0..3000).map(|i| format!("香港 {i}")).collect();
    let nodes = names.iter().map(|name| {
        let mut node = node(name);
        node["password"] = json!("hunter2");
        node["padding"] = json!("x".repeat(400));
        node
    });
    config["nodes"] = nodes.collect();
    config["groups"] = json!([{"type": "selector", "name": "Proxy", "members": names}]);
    // Still too long for one message without the passwords.
    let hosts: Vec<_> = (0..60_000)
        .map(|i| format!("host-{i}.example.test"))
        .collect();
    config["rules"] = json!([{"domain": hosts, "to": "Proxy"}]);
    assert!(config["rules"].to_string().len() > DEFAULT_MESSAGE_LIMIT);
    let (mac, phone) = following(&config).await;
    assert_eq!(phone.members(), names);
    let mut fewer = config.clone();
    fewer["nodes"].as_array_mut().unwrap().pop();
    fewer["groups"][0]["members"].as_array_mut().unwrap().pop();
    mac.write(&fewer).await;
    let status: FollowStatus = phone.get("follow.update", json!({})).await;
    assert_eq!(status.state, FollowState::Current);
    assert_eq!(phone.members(), names[..2999]);

    let host = phone.links().await.devices[0].id.clone();
    let allow = json!({"device": host});
    phone.call("link.allow", allow).await.unwrap();
    mac.asked("Pixel", None).await;
    let (mut pages, mut offset, mut count) = (ConfigPages::default(), 0, 0);
    loop {
        let query = json!({"device": "Pixel", "method": "config.get",
                           "params": {"offset": offset}});
        let page = mac.call("link.query", query).await.unwrap();
        assert!(page.to_string().len() < DEFAULT_MESSAGE_LIMIT - 1024);
        count += 1;
        match pages.add(offset, &serde_json::from_value(page).unwrap()) {
            Ok(Some(next)) => offset = next,
            end => break assert_eq!(end.unwrap(), None),
        }
    }
    assert!(count > 1);
    let text = pages.into_text();
    assert!(!text.contains("hunter2"));
    let shown: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(shown["config"]["nodes"].as_array().unwrap().len(), 2999);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removed_device_does_not_come_back_with_its_code() {
    let (mac, phone) = (host(&shared(&["a"])).await, phone().await);
    let code = json!({"code": mac.code().await});
    let _: LinkJoined = phone.get("link.join", code.clone()).await;
    // It may ask again when the answer got lost,
    let _: LinkJoined = phone.get("link.join", code.clone()).await;
    let id = mac.links().await.devices[0].id.clone();
    mac.call("link.remove", json!({"device": id}))
        .await
        .unwrap();
    // but not once it was removed.
    let other = json!({"code": mac.code().await});
    phone.call("link.join", code).await.unwrap_err();
    assert_eq!(mac.links().await.devices, []);
    let _: LinkJoined = phone.get("link.join", other.clone()).await;
    let id = mac.links().await.devices[0].id.clone();
    mac.call("link.remove", json!({"device": id}))
        .await
        .unwrap();
    phone.call("link.join", other).await.unwrap_err();
    assert_eq!(mac.links().await.devices, []);
}

/// Somebody on the same network without a code or a key.
#[tokio::test(flavor = "multi_thread")]
async fn strangers_get_nothing_and_do_not_pile_up() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (mac, phone) = (host(&shared(&["a"])).await, phone().await);
    assert_eq!(mac.links().await.listener, None, "nobody to listen for");
    let code = mac.code().await;
    // It tells where to connect: the address other machines see, not only a
    // name some networks do not resolve.
    let probe = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
    if probe.connect("192.0.2.1:9").is_ok() {
        let ip = probe.local_addr().unwrap().ip().to_string();
        let places = code.split("&a=").nth(1).unwrap().split('&').next().unwrap();
        assert!(places.split(',').any(|place| place == ip), "{ip}: {code}");
    }
    let port = mac.links().await.listener.unwrap().port.unwrap();
    let connect = || tokio::net::TcpStream::connect(("127.0.0.1", port));
    let mut quiet = Vec::new();
    for _ in 0..12 {
        quiet.push(connect().await.unwrap());
    }
    let mut waiting = 0;
    for stream in &mut quiet {
        let read = tokio::time::timeout(Duration::from_millis(300), stream.read_u8());
        waiting += usize::from(read.await.is_err());
    }
    assert!((1..=8).contains(&waiting), "{waiting} strangers wait");
    drop(quiet);
    tokio::time::sleep(Duration::from_millis(300)).await;

    let mut web = connect().await.unwrap();
    web.write_all(b"GET / HTTP/1.1\r\nHost: a\r\n\r\n")
        .await
        .unwrap();
    let mut answer = Vec::new();
    let end = tokio::time::timeout(Duration::from_secs(5), web.read_to_end(&mut answer));
    assert!(end.await.is_ok(), "it is not kept waiting");
    assert!(answer.len() < 16, "{answer:?}");

    let _: LinkJoined = phone.get("link.join", json!({"code": code})).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_was_followed_survives_restarts_and_ends_as_a_file() {
    let (mac, phone) = following(&shared(&["a", "b"])).await;
    mac.engine.shutdown();
    phone.engine.shutdown();
    let (dir, hub) = (phone.dir, phone.hub);
    let engine = Engine::start_from_file(hub.registry(), phone_options(&dir))
        .await
        .unwrap();
    let phone = Kernel { dir, hub, engine };
    assert_eq!(phone.members(), ["a", "b"]);
    // A copy is one already.
    let copy = json!({"name": "Copy", "from": "Mac"});
    phone.call("profile.create", copy).await.unwrap();
    let text: String = phone.get("profile.read", json!({"name": "Copy"})).await;
    let copy: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(copy.get("follow"), None);
    assert_eq!(copy["groups"][0]["members"], json!(["a", "b"]));
    assert!(phone.follow().await.is_some());
    phone
        .call("follow.stop", json!({"name": "Mac"}))
        .await
        .unwrap();
    assert_eq!(phone.follow().await, None);
    assert_eq!(phone.members(), ["a", "b"]);
    let text: String = phone.get("profile.read", json!({"name": "Mac"})).await;
    let file: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(file.get("follow"), None);
    assert_eq!(file["groups"][0]["members"], json!(["a", "b"]));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_follows_before_its_kernel_ever_ran() {
    let mac = host(&shared(&["a"])).await;
    let (dir, hub) = (tempfile::tempdir().unwrap(), Hub::new());
    let state = dir.path().join("state");
    let ask = async |method: &str, params: Value| {
        rivulet_engine::offline_request(
            &file(&dir),
            &state,
            &state,
            &hub.registry(),
            method,
            params,
        )
        .await
    };
    let code = mac.code().await;
    let joined = ask("link.join", json!({"code": code, "follow": true}))
        .await
        .unwrap();
    let id = &joined["device"]["id"];
    let params = json!({"device": id, "profile": "默认", "name": "Mac", "select": true});
    let status = ask("follow.start", params).await.unwrap();
    assert_eq!(status["state"], "current");
    let copy = json!({"name": "Copy", "from": "Mac"});
    ask("profile.create", copy).await.unwrap();
    let text = std::fs::read_to_string(dir.path().join("profiles/Copy.jsonc")).unwrap();
    let copy: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(copy.get("follow"), None);
    assert_eq!(copy["groups"][0]["members"], json!(["a"]));
    let engine = Engine::start_from_file(hub.registry(), phone_options(&dir))
        .await
        .unwrap();
    let phone = Kernel { dir, hub, engine };
    assert_eq!(phone.members(), ["a"]);
    phone
        .until("the host changes", async |phone| phone.members() == ["a"])
        .await;
    mac.write(&shared(&["a", "z"])).await;
    let _: FollowStatus = phone.get("follow.update", json!({})).await;
    assert_eq!(phone.members(), ["a", "z"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn files_come_along() {
    let (dir, hub) = (tempfile::tempdir().unwrap(), Hub::new());
    std::fs::write(dir.path().join("block.txt"), "ads.example\n").unwrap();
    let mut config = shared(&["a"]);
    config["rule_sets"] = json!([{
        "type": "local", "name": "block", "format": "surge-domain", "path": "block.txt",
    }]);
    config["rules"] = json!([{"rule_set": "block", "to": "block"}]);
    let engine = start(host_registry(&hub), host_options(&dir), &config).await;
    let mac = Kernel { dir, hub, engine };
    let phone = phone().await;
    let joined: LinkJoined = phone
        .get(
            "link.join",
            json!({"code": mac.code().await, "follow": true}),
        )
        .await;
    let params =
        json!({"device": joined.device.id, "profile": "默认", "name": "Mac", "select": true});
    let _: FollowStatus = phone.get("follow.start", params).await;
    let path = phone.engine.snapshot().config().value()["rule_sets"][0]["path"].clone();
    let path = PathBuf::from(path.as_str().unwrap());
    assert!(path.starts_with(phone.dir.path().join("state")), "{path:?}");
    assert_eq!(std::fs::read_to_string(path).unwrap(), "ads.example\n");

    // The file goes missing on the host: the phone keeps what it has.
    std::fs::remove_file(mac.dir.path().join("block.txt")).unwrap();
    let status: FollowStatus = phone.get("follow.update", json!({})).await;
    assert_eq!(status.state, FollowState::Refused);
    let why = status.problem.unwrap().details.unwrap().code;
    assert_eq!(why, ReasonCode::FollowFileMissing);
    assert_eq!(phone.members(), ["a"]);
}

/// Sharing a configuration must not hand over what belongs to the device.
#[tokio::test(flavor = "multi_thread")]
async fn device_settings_stay() {
    let (dir, hub) = (tempfile::tempdir().unwrap(), Hub::new());
    let options = host_options(&dir);
    write_device(
        &options,
        &json!({"inbounds": [{"type": "fake", "name": "mac-in", "listen": "L1"}]}),
    );
    let engine = start(host_registry(&hub), options, &shared(&["a"])).await;
    let mac = Kernel { dir, hub, engine };
    let phone = phone().await;
    let joined: LinkJoined = phone
        .get(
            "link.join",
            json!({"code": mac.code().await, "follow": true}),
        )
        .await;
    let params =
        json!({"device": joined.device.id, "profile": "默认", "name": "Mac", "select": true});
    let _: FollowStatus = phone.get("follow.start", params).await;
    let kept = std::fs::read_dir(phone.dir.path().join("state/link/follow")).unwrap();
    for entry in kept {
        let text = std::fs::read_to_string(entry.unwrap().path()).unwrap();
        assert!(!text.contains("mac-in"));
    }
    assert_eq!(phone.hub.running("L1"), None);
}

/// Who is paired and what they may do is up to whoever sits here: neither an
/// account nor a paired device that may look can change any of it.
#[tokio::test(flavor = "multi_thread")]
async fn only_somebody_at_the_device_changes_its_pairings() {
    use rivulet_control::Origin;
    let (mac, phone) = following(&shared(&["a"])).await;
    let host = phone.links().await.devices[0].id.clone();
    phone
        .call("link.allow", json!({"device": host}))
        .await
        .unwrap();
    mac.asked("Pixel", None).await;
    let before = mac.links().await.devices;
    let there = phone.links().await.devices;
    let device = json!({"device": "Pixel"});
    for (method, params) in [
        ("link.pair", json!({})),
        ("link.cancel_pairing", json!({})),
        ("link.join", json!({"code": "rivulet://pair?v=1"})),
        ("link.rename", json!({"device": "Pixel", "name": "Mine"})),
        ("link.remove", device.clone()),
        ("link.allow", device.clone()),
        ("link.allow_manage", device.clone()),
        ("link.disallow", device.clone()),
        ("link.allow_follow", device.clone()),
        ("link.disallow_follow", device.clone()),
    ] {
        let request = Request::parse(method, params.clone()).unwrap();
        let account = mac.engine.handle_from(request, Origin::Account).await;
        let code = account.unwrap_err().code;
        assert_eq!(code, ErrorCode::Forbidden as i32, "{method}");
        let query = json!({"device": "Pixel", "method": method, "params": params});
        let query = mac.call("link.query", query).await.unwrap_err();
        assert_eq!(
            query.reason_code,
            Some(ReasonCode::LinkReadOnly),
            "{method}"
        );
    }
    // What the other device allows is for this one, not for its accounts.
    let on = |method: &str| json!({"device": host, "method": method, "base_generation": 1});
    let follow = json!({"device": host, "profile": "默认", "name": "Mac", "select": true});
    for (method, params) in [
        (
            "link.query",
            json!({"device": host, "method": "daemon.info"}),
        ),
        ("link.change", on("agent.undo")),
        ("link.profiles", json!({"device": host})),
        ("follow.start", follow),
    ] {
        let request = Request::parse(method, params).unwrap();
        let account = phone.engine.handle_from(request, Origin::Account).await;
        let error = account.unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden as i32, "{method}");
        assert_eq!(
            error.reason_code,
            Some(ReasonCode::LinkOnlyThisDevice),
            "{method}"
        );
    }
    let timeless = |mut devices: Vec<rivulet_control::types::LinkedDevice>| {
        for device in &mut devices {
            device.last_seen_ms = None;
            if let Some(access) = &mut device.access {
                access.viewed_at_ms = None;
            }
        }
        devices
    };
    assert_eq!(timeless(mac.links().await.devices), timeless(before));
    assert_eq!(timeless(phone.links().await.devices), timeless(there));
}

impl Kernel {
    async fn ask(&self, device: &str, method: &str) -> Result<Value, RpcError> {
        self.call("link.query", json!({"device": device, "method": method}))
            .await
    }

    /// Waits for a query of `device` to succeed, or to fail with `reason`.
    async fn asked(&self, device: &str, reason: Option<ReasonCode>) -> Option<Value> {
        let mut last = None;
        for _ in 0..200 {
            let answer = self.ask(device, "daemon.info").await;
            match (&answer, &reason) {
                (Ok(_), None) => return answer.ok(),
                (Err(e), Some(reason)) if e.reason_code.as_ref() == Some(reason) => return None,
                _ => {}
            }
            last = Some(answer);
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("expected {reason:?}, last {last:?}");
    }
}

/// What a kernel hears of another device.
struct Heard(rivulet_control::EventSubscription);
impl Heard {
    fn of(kernel: &Kernel, device: &str) -> Self {
        let kinds = vec![EventKind::SelectorChanged];
        Self(kernel.engine.watch(device, kinds).unwrap())
    }
    async fn next(&mut self) -> Update {
        let next = tokio::time::timeout(WAIT, self.0.recv()).await;
        next.expect("something is heard")
    }
    async fn there(&mut self, missed: bool) {
        match self.next().await {
            Update::There(there) => assert_eq!(there.missed, missed),
            update => panic!("not there: {update:?}"),
        }
    }
    async fn away(&mut self, reason: ReasonCode) {
        match self.next().await {
            Update::Away(away) => assert_eq!(away.details.unwrap().code, reason),
            update => panic!("not away: {update:?}"),
        }
    }
    async fn chosen(&mut self, member: &str) {
        match self.next().await {
            Update::Event(notice) => match notice.event {
                Event::SelectorChanged(change) => assert_eq!(change.member, member),
                event => panic!("{event:?}"),
            },
            update => panic!("{update:?}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn what_happens_on_a_phone_is_heard_while_it_allows_it() {
    let (mac, phone) = following(&shared(&["a", "b"])).await;
    let device = json!({"device": phone.links().await.devices[0].name});
    let mut heard = Heard::of(&mac, "Pixel");
    heard.away(ReasonCode::LinkAccessOff).await;
    phone.call("link.allow", device.clone()).await.unwrap();
    heard.there(true).await;
    let choose = async |member: &str| {
        let params = json!({"group": "Proxy", "member": member});
        phone.call("selector.select", params).await.unwrap();
    };
    choose("b").await;
    heard.chosen("b").await;

    // What happens while the phone is away waits for a while.
    let asleep = phone.engine.platform_will_sleep();
    heard.away(ReasonCode::LinkDeviceAsleep).await;
    choose("a").await;
    choose("b").await;
    drop(asleep);
    phone.engine.platform_did_wake();
    heard.there(false).await;
    heard.chosen("a").await;
    heard.chosen("b").await;

    phone.call("link.disallow", device.clone()).await.unwrap();
    heard.away(ReasonCode::LinkAccessOff).await;
    choose("a").await;
    phone.call("link.allow", device).await.unwrap();
    heard.there(true).await;
    choose("b").await;
    heard.chosen("b").await;

    // Nothing is gathered once nobody listens.
    let events = phone.engine.events();
    assert!(events.wants(EventKind::SelectorChanged));
    drop(heard);
    phone
        .until("the phone hears that nobody listens", async |_| {
            !events.wants(EventKind::SelectorChanged)
        })
        .await;
}

/// A computer is called for it, stays connected although nothing happens for
/// long, and is let go of afterwards.
#[tokio::test(flavor = "multi_thread")]
async fn what_happens_on_a_computer_is_heard() {
    let (desk, laptop) = managed(&shared(&["a", "b"])).await;
    let (mut one, mut two) = (Heard::of(&laptop, "desk"), Heard::of(&laptop, "desk"));
    one.there(true).await;
    two.there(true).await;
    let params = json!({"group": "Proxy", "member": "b"});
    laptop
        .change("desk", "selector.select", params)
        .await
        .unwrap();
    one.chosen("b").await;
    two.chosen("b").await;
    // More of them than questions are answered at once leave room for those.
    let more: Vec<_> = (0..5).map(|_| Heard::of(&laptop, "desk")).collect();
    laptop.asked("desk", None).await;
    drop((one, two, more));
    let events = desk.engine.events();
    desk.until("nobody listens", async |_| {
        !events.wants(EventKind::SelectorChanged)
    })
    .await;
    assert!(laptop.engine.watch("nobody", Vec::new()).is_err());
}

fn reason(answer: Result<Value, RpcError>) -> ReasonCode {
    answer.unwrap_err().reason_code.expect("a reason")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_phone_is_looked_at_while_it_allows_it() {
    let (mac, phone) = following(&shared(&["a"])).await;
    let host = phone.links().await.devices[0].name.clone();
    let start = std::time::Instant::now();
    assert_eq!(
        reason(mac.ask("Pixel", "daemon.info").await),
        ReasonCode::LinkAccessOff
    );
    assert!(start.elapsed() < Duration::from_secs(1), "known already");
    let mut events = phone
        .engine
        .events()
        .subscribe(&[rivulet_control::EventKind::LinkViewed]);

    let device = json!({"device": host});
    phone.call("link.allow", device.clone()).await.unwrap();
    let info = mac.asked("Pixel", None).await.unwrap();
    assert!(
        info["version"].is_string() || info["build"].is_string(),
        "{info}"
    );
    tokio::time::timeout(WAIT, events.recv())
        .await
        .expect("the phone hears who looks");

    // Only what reads what is there, whatever the name of the method.
    for method in [
        "config.write",
        "config.apply",
        "config.plan",
        "config.import",
        "config.convert",
        "route.preview",
        "subscription.parse",
        "subscription.preview",
        "profile.read",
        "link.allow",
        "link.status",
        "link.remove",
        "device.set",
        "outbounds.test",
        "events.subscribe",
    ] {
        let error = mac.ask("Pixel", method).await.unwrap_err();
        assert!(
            error.reason_code == Some(ReasonCode::LinkReadOnly)
                || error.code == ErrorCode::InvalidParams as i32
                || error.code == ErrorCode::Forbidden as i32,
            "{method}: {error:?}"
        );
    }

    // The host sees that it may; the phone sees that it is looked at.
    let there = &mac.links().await.devices[0];
    assert!(there.lets_look && there.access.is_none());
    let here = phone.links().await.devices[0].clone();
    assert!(here.access.unwrap().viewed_at_ms.is_some() && !here.lets_look);
    // One look is one event, however much is asked.
    for _ in 0..5 {
        mac.ask("Pixel", "state.get").await.unwrap();
    }
    let more = tokio::time::timeout(Duration::from_millis(300), events.recv());
    assert!(more.await.is_err(), "told again");

    phone.call("link.disallow", device.clone()).await.unwrap();
    mac.asked("Pixel", Some(ReasonCode::LinkAccessOff)).await;
    mac.until("the host hears that it ended", async |mac| {
        !mac.links().await.devices[0].lets_look
    })
    .await;

    // Again, and then the phone stops, says so, and goes on letting it look
    // once it is back.
    phone.call("link.allow", device).await.unwrap();
    mac.asked("Pixel", None).await;
    phone.engine.release_network();
    tokio::time::timeout(Duration::from_millis(500), phone.engine.leave_links())
        .await
        .unwrap();
    phone.engine.stop_accepting();
    phone.engine.shutdown();
    mac.asked("Pixel", Some(ReasonCode::LinkDeviceStopped))
        .await;
    let (dir, hub) = (phone.dir, phone.hub);
    let engine = Engine::start_from_file(hub.registry(), phone_options(&dir))
        .await
        .unwrap();
    let phone = Kernel { dir, hub, engine };
    mac.asked("Pixel", None).await;
    assert!(phone.links().await.devices[0].access.is_some());
}

/// Who entered the code makes no difference to who may look at whom: the
/// phone calls the computer when somebody looks, and lets go again.
#[tokio::test(flavor = "multi_thread")]
async fn a_computer_is_looked_at_from_a_phone() {
    let (mac, phone) = following(&shared(&["a"])).await;
    let host = phone.links().await.devices[0].name.clone();
    let off = reason(phone.ask(&host, "daemon.info").await);
    assert_eq!(off, ReasonCode::LinkAccessOff);
    let pixel = json!({"device": "Pixel"});
    mac.call("link.allow", pixel.clone()).await.unwrap();
    phone.asked(&host, None).await;
    let there = phone.links().await.devices[0].clone();
    assert!(there.lets_look && there.access.is_none());
    assert!(mac.links().await.devices[0].access.is_some());
    // The computer may not look back because of it.
    let back = reason(mac.ask("Pixel", "daemon.info").await);
    assert_eq!(back, ReasonCode::LinkAccessOff);

    mac.call("link.disallow", pixel).await.unwrap();
    // Though it may not have heard so yet.
    let off = reason(phone.ask(&host, "daemon.info").await);
    assert_eq!(off, ReasonCode::LinkAccessOff);

    // Once it is off, that is what is said, not that it allows nothing.
    mac.call("link.allow", json!({"device": "Pixel"}))
        .await
        .unwrap();
    phone.asked(&host, None).await;
    mac.engine.leave_links().await;
    mac.engine.shutdown();
    let error = phone.ask(&host, "daemon.info").await.unwrap_err();
    assert_eq!(error.reason_code, Some(ReasonCode::LinkDeviceStopped));
    assert!(error.params.unwrap()["last_seen_ms"].is_u64());
}

/// What may be seen of one device goes no further.
#[tokio::test(flavor = "multi_thread")]
async fn looking_does_not_go_on_to_a_third_device() {
    let (mac, phone) = following(&shared(&["a"])).await;
    let third = host(&shared(&["b"])).await;
    let code = json!({"code": third.code().await, "name": "Mac"});
    let _: LinkJoined = mac.get("link.join", code).await;
    let desk = mac.links().await.devices[1].id.clone();
    third
        .call("link.allow", json!({"device": "Mac"}))
        .await
        .unwrap();
    mac.call("link.allow", json!({"device": "Pixel"}))
        .await
        .unwrap();
    mac.ask(&desk, "daemon.info").await.unwrap();
    let mac_here = phone.links().await.devices[0].id.clone();
    phone.ask(&mac_here, "daemon.info").await.unwrap();
    for (method, params) in [
        (
            "link.query",
            json!({"device": desk, "method": "daemon.info"}),
        ),
        ("link.status", json!({})),
    ] {
        let query = json!({"device": mac_here, "method": method, "params": params});
        let error = phone.call("link.query", query).await.unwrap_err();
        assert_eq!(error.reason_code, Some(ReasonCode::LinkReadOnly));
    }
}

/// Following is its own permission: given with the pairing when that is what
/// it is for, taken and given back here only.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_follows_only_while_it_may() {
    let (mac, phone) = (host(&shared(&["a"])).await, phone().await);
    let code = json!({"code": mac.code().await, "name": "Pixel"});
    let joined: LinkJoined = phone.get("link.join", code).await;
    assert_eq!(joined.profiles, [], "it did not say that it wants to");
    assert!(!mac.links().await.pairing.unwrap().follow);
    let host = joined.device.id;
    let start = json!({"device": host, "profile": "默认", "name": "Mac", "select": true});
    for (method, params) in [
        ("link.profiles", json!({"device": host})),
        ("follow.start", start.clone()),
    ] {
        let error = phone.call(method, params).await.unwrap_err();
        assert_eq!(error.reason_code, Some(ReasonCode::FollowNotAllowed));
        let here = error.params.unwrap()["here"].clone();
        assert_eq!(here, "Pixel", "what it is called there");
    }

    let pixel = json!({"device": "Pixel"});
    mac.call("link.allow_follow", pixel.clone()).await.unwrap();
    assert!(mac.links().await.devices[0].may_follow);
    let status: FollowStatus = phone.get("follow.start", start).await;
    assert_eq!(status.state, FollowState::Current);

    // Taken back: what there is stays, and it says why nothing comes.
    mac.call("link.disallow_follow", pixel.clone())
        .await
        .unwrap();
    mac.write(&shared(&["a", "b"])).await;
    let status: FollowStatus = phone.get("follow.update", json!({})).await;
    assert_eq!(status.state, FollowState::NotAllowed);
    let why = status.problem.unwrap().details.unwrap();
    assert_eq!(why.code, ReasonCode::FollowNotAllowed);
    assert_eq!(phone.members(), ["a"]);
    mac.call("link.allow_follow", pixel).await.unwrap();
    let status: FollowStatus = phone.get("follow.update", json!({})).await;
    assert_eq!(status.state, FollowState::Current);
    assert_eq!(phone.members(), ["a", "b"]);
}

/// The one who shows the code learns what it was used for.
#[tokio::test(flavor = "multi_thread")]
async fn a_pairing_says_what_it_is_for() {
    let (mac, phone) = (host(&shared(&["a"])).await, phone().await);
    let mut events = mac
        .engine
        .events()
        .subscribe(&[rivulet_control::EventKind::LinkChanged]);
    let code = json!({"code": mac.code().await, "name": "Pixel", "follow": true});
    let joined: LinkJoined = phone.get("link.join", code).await;
    assert_eq!(joined.profiles.len(), 1);
    let paired = async {
        loop {
            let update = events.recv().await;
            let rivulet_control::Update::Event(notice) = update else {
                continue;
            };
            if let rivulet_control::Event::LinkChanged(status) = notice.event
                && let Some(pairing) = status.pairing
                && let Some(device) = pairing.device
            {
                let device = status.devices.into_iter().find(|d| d.id == device);
                return (pairing.follow, device.unwrap());
            }
        }
    };
    let (follow, device) = tokio::time::timeout(WAIT, paired).await.unwrap();
    assert!(follow && device.may_follow && device.name == "Pixel");
    assert!(device.access.is_none() && !device.lets_look);
}

/// Somebody who looks is told of once, silently, until they have not looked
/// for a while.
#[tokio::test(flavor = "multi_thread")]
async fn being_looked_at_is_told() {
    use rivulet_control::types::{AttentionItem, AttentionKind, AttentionLevel};
    let (mac, phone) = following(&shared(&["a"])).await;
    let host = phone.links().await.devices[0].clone();
    let items = async || -> Vec<AttentionItem> { phone.get("attention.list", json!({})).await };
    phone
        .call("link.allow", json!({"device": host.id}))
        .await
        .unwrap();
    mac.asked("Pixel", None).await;
    phone
        .until("it is told", async |_| !items().await.is_empty())
        .await;
    let [item] = &items().await[..] else {
        panic!("one")
    };
    assert_eq!(item.level, AttentionLevel::Notice);
    let AttentionKind::DeviceViewing(viewing) = &item.kind else {
        panic!("{item:?}")
    };
    assert_eq!((&viewing.device, &viewing.name), (&host.id, &host.name));
    phone
        .call("link.disallow", json!({"device": host.id}))
        .await
        .unwrap();
    phone
        .until("it ends", async |_| items().await.is_empty())
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_a_device_ends_looking_at_it() {
    let (mac, phone) = following(&shared(&["a"])).await;
    let host = phone.links().await.devices[0].id.clone();
    phone
        .call("link.allow", json!({"device": host}))
        .await
        .unwrap();
    mac.asked("Pixel", None).await;
    phone
        .call("link.remove", json!({"device": host}))
        .await
        .unwrap();
    let gone = Some(ReasonCode::LinkRemoved);
    mac.asked("Pixel", gone).await;
    assert_eq!(phone.links().await.devices, []);
    // The configuration keeps working, and says that nothing comes any more.
    let status = phone.follow().await.unwrap();
    assert_eq!(status.state, FollowState::Unpaired);
    assert_eq!(phone.members(), ["a"]);
}

/// What a phone shows has the passwords hidden before it leaves the phone.
#[tokio::test(flavor = "multi_thread")]
async fn what_is_looked_at_has_no_secrets() {
    let (mac, phone) = following(&shared(&["a"])).await;
    let host = phone.links().await.devices[0].id.clone();
    let mut mine = node("mine");
    mine["password"] = json!("hunter2-hunter2");
    phone
        .patch(json!([
            {"op": "upsert", "section": "nodes", "name": "mine", "value": mine},
        ]))
        .await
        .unwrap();
    phone
        .call("link.allow", json!({"device": host}))
        .await
        .unwrap();
    mac.asked("Pixel", None).await;
    for method in ["config.get", "config.history", "device.get", "logs.read"] {
        let answer = mac.ask("Pixel", method).await.unwrap().to_string();
        assert!(!answer.contains("hunter2"), "{method}");
    }
    let shown = mac.ask("Pixel", "config.get").await.unwrap().to_string();
    assert!(shown.contains("mine"), "{shown}");
    // Nor does it say where the files are, whose folder has the user's name.
    // Look for the unique directory name even inside a JSON page, where
    // Windows separators are escaped again each time it is encoded.
    let place = phone.dir.path().file_name().unwrap().to_str().unwrap();
    let here = phone.call("config.get", json!({})).await.unwrap();
    assert!(here["text"].as_str().unwrap().contains(place));
    assert!(shown.contains("Mac.jsonc"), "{shown}");
    for method in rivulet_control::methods::NAMES {
        let params = json!({});
        let request = Request::parse(method, params);
        if !request.is_ok_and(|request| rivulet_control::viewable(&request)) {
            continue;
        }
        if let Ok(answer) = mac.ask("Pixel", method).await {
            assert!(!answer.to_string().contains(place), "{method}: {answer}");
        }
    }
}

/// Another computer at the host's address, which even has the host's list
/// of devices, but not its key.
#[tokio::test(flavor = "multi_thread")]
async fn an_impostor_at_the_same_address_gets_nothing() {
    let (mac, phone) = following(&shared(&["a"])).await;
    let host = phone.links().await.devices[0].name.clone();
    mac.call("link.allow", json!({"device": "Pixel"}))
        .await
        .unwrap();
    phone.asked(&host, None).await;
    mac.engine.leave_links().await;
    mac.engine.shutdown();
    let (dir, hub) = (tempfile::tempdir().unwrap(), Hub::new());
    let link = dir.path().join("state/link");
    std::fs::create_dir_all(&link).unwrap();
    std::fs::copy(
        mac.dir.path().join("state/link/devices.json"),
        link.join("devices.json"),
    )
    .unwrap();
    // It may still be closing, and without its files would know nobody.
    let _files = mac.dir;
    drop(mac.engine);
    let engine = start(
        host_registry(&hub),
        host_options(&dir),
        &shared(&["stolen"]),
    )
    .await;
    let impostor = Kernel { dir, hub, engine };
    for _ in 0..200 {
        let listener = impostor.links().await.listener;
        if listener.is_some_and(|listener| listener.port.is_some()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let noticed = async |phone: &Kernel| {
        let status: FollowStatus = phone.get("follow.update", json!({})).await;
        assert_eq!(status.state, FollowState::Unreachable);
        let why = status.problem.unwrap().details.unwrap().code;
        why == ReasonCode::LinkIdentityMismatch
    };
    phone.until("the other key is noticed", noticed).await;
    assert_eq!(phone.members(), ["a"]);
    // Whoever looks wants to know why the host is gone, which it said.
    let gone = reason(phone.ask(&host, "daemon.info").await);
    assert_eq!(gone, ReasonCode::LinkDeviceStopped);
}

/// A new version arrives without being asked for while the phone lets the
/// host look, since there is a connection then.
#[tokio::test(flavor = "multi_thread")]
async fn changes_arrive_by_themselves_over_a_kept_connection() {
    let (mac, phone) = following(&shared(&["a"])).await;
    let host = phone.links().await.devices[0].id.clone();
    phone
        .call("link.allow", json!({"device": host}))
        .await
        .unwrap();
    mac.asked("Pixel", None).await;
    mac.write(&shared(&["a", "b"])).await;
    phone
        .until("the change arrives", async |phone| {
            phone.members() == ["a", "b"]
        })
        .await;
    // And the connection is made again after the network changed.
    phone.engine.report_network_change();
    tokio::time::sleep(Duration::from_millis(300)).await;
    mac.asked("Pixel", None).await;
}

/// `guest` enters a code of `host` and follows a configuration of it.
async fn follow(guest: &Kernel, host: &Kernel, profile: &str, name: &str) -> String {
    let code = json!({
        "code": host.code().await, "name": format!("The one with {name}"), "follow": true,
    });
    let joined: LinkJoined = guest.get("link.join", code).await;
    let device = joined.device.id;
    let start = json!({"device": device, "profile": profile, "name": name, "select": true});
    let status: FollowStatus = guest.get("follow.start", start).await;
    assert_eq!(status.state, FollowState::Current);
    device
}

async fn until_members(kernel: &Kernel, members: &[&str]) {
    let has = async |kernel: &Kernel| kernel.members() == members;
    kernel.until("the change arrives", has).await;
}

/// Two computers, each with a configuration the other uses.
#[tokio::test(flavor = "multi_thread")]
async fn two_computers_follow_each_other() {
    let (desk, book) = (host(&shared(&["d"])).await, host(&shared(&["b"])).await);
    let desk_id = follow(&book, &desk, "默认", "Desk").await;
    let book_id = follow(&desk, &book, "默认", "Book").await;
    assert_eq!(
        (desk.members(), book.members()),
        (vec!["b".into()], vec!["d".into()])
    );

    // Each is both to the other, and the first pairing is as it was.
    for (kernel, other) in [(&desk, &book_id), (&book, &desk_id)] {
        let devices = kernel.links().await.devices;
        let mut roles: Vec<_> = devices.iter().map(|d| (d.id == *other, d.role)).collect();
        roles.sort_by_key(|(_, role)| *role == LinkRole::Guest);
        assert_eq!(roles, [(true, LinkRole::Host), (true, LinkRole::Guest)]);
        // As it was named when it paired, not as its system is, the other way too.
        assert_eq!(devices[0].name, devices[1].name);
        assert!(devices[0].name.starts_with("The one with "));
        let guest = devices.iter().find(|d| d.role == LinkRole::Guest).unwrap();
        assert_eq!(guest.follows.as_deref(), Some("默认"));
        assert_eq!(kernel.follow().await.unwrap().state, FollowState::Current);
    }

    // A change of either's own configuration arrives without being asked for,
    // though neither uses it itself.
    for (kernel, other, followed, name) in
        [(&desk, &book, "Book", "d2"), (&book, &desk, "Desk", "b2")]
    {
        std::fs::write(file(&kernel.dir), shared(&[name]).to_string()).unwrap();
        for profile in ["默认", followed] {
            let params = json!({"name": profile});
            kernel.call("profile.switch", params).await.unwrap();
        }
        until_members(other, &[name]).await;
    }

    // The configuration that follows the other is the other's own.
    let offers: Vec<LinkProfile> = desk.get("link.profiles", json!({"device": book_id})).await;
    let names: Vec<_> = offers.iter().map(|offer| offer.name.as_str()).collect();
    assert_eq!(names, ["默认"]);
    let back = json!({"device": book_id, "profile": "Desk", "name": "Back"});
    let error = desk.call("follow.start", back).await.unwrap_err();
    assert_eq!(error.reason_code, Some(ReasonCode::FollowProfileGone));

    // A name given here is the device's, and removing it ends both ways.
    let rename = json!({"device": book_id, "name": "Notebook"});
    desk.call("link.rename", rename).await.unwrap();
    assert!(
        desk.links()
            .await
            .devices
            .iter()
            .all(|d| d.name == "Notebook")
    );
    desk.call("link.remove", json!({"device": "Notebook"}))
        .await
        .unwrap();
    assert!(desk.links().await.devices.is_empty());
    let removed = async |book: &Kernel| {
        let devices = book.links().await.devices;
        devices.len() == 2 && devices.iter().all(|d| d.state == LinkState::Removed)
    };
    book.until("the other knows", removed).await;
}

/// A third device follows what a computer follows itself, with what that one
/// added.
#[tokio::test(flavor = "multi_thread")]
async fn what_is_followed_is_followed_on() {
    let (desk, book) = (host(&shared(&["a"])).await, host(&shared(&["b"])).await);
    follow(&book, &desk, "默认", "Desk").await;
    let added = json!([
        {"op": "upsert", "section": "nodes", "name": "mine", "value": node("mine")},
        {"op": "upsert", "section": "groups", "name": "Proxy", "value":
            {"type": "selector", "name": "Proxy", "members": ["a", "mine"]}},
    ]);
    book.patch(added).await.unwrap();
    let third = host(&shared(&["c"])).await;
    follow(&third, &book, "Desk", "Desk").await;
    assert_eq!(third.members(), ["a", "mine"]);
    // Through both, by itself.
    desk.write(&shared(&["a", "a2"])).await;
    until_members(&third, &["a", "a2", "mine"]).await;

    // The one in between is without the first: what it has goes on.
    desk.call(
        "link.remove",
        json!({"device": desk.links().await.devices[0].id}),
    )
    .await
    .unwrap();
    book.until("it knows", async |book| {
        book.follow().await.unwrap().state == FollowState::Unpaired
    })
    .await;
    let status: FollowStatus = third.get("follow.update", json!({})).await;
    assert_eq!(status.state, FollowState::Current);
    assert_eq!(third.members(), ["a", "a2", "mine"]);
}

/// A computer keeps a connection only for the configuration in use.
#[tokio::test(flavor = "multi_thread")]
async fn a_computer_stays_connected_while_it_follows() {
    let (desk, book) = (host(&shared(&["a"])).await, host(&shared(&["b"])).await);
    follow(&book, &desk, "默认", "Desk").await;
    book.until_it_stays_connected().await;
    // Letting it look, and no longer, is told over the same connection.
    let id = book.links().await.devices[0].id.clone();
    let allow = json!({"device": id});
    book.call("link.allow", allow).await.unwrap();
    desk.asked("The one with Desk", None).await;
    book.call("link.disallow", json!({"device": id}))
        .await
        .unwrap();
    desk.asked("The one with Desk", Some(ReasonCode::LinkAccessOff))
        .await;
    book.until_it_stays_connected().await;
    // Made again when it broke, as after the other restarted.
    book.engine.report_network_change();
    let gone = async |book: &Kernel| book.links().await.devices[0].state != LinkState::Connected;
    book.until("it ends", gone).await;
    book.until_it_stays_connected().await;
    book.call("follow.stop", json!({"name": "Desk"}))
        .await
        .unwrap();
    book.until("it ends", gone).await;
    let none = async |desk: &Kernel| desk.links().await.devices[0].follows.is_none();
    desk.until("the host hears", none).await;
}

/// What the host changes on the phone, as whoever sits at the host asks.
impl Kernel {
    /// A change of `device`, on top of what is there now.
    async fn change(&self, device: &str, method: &str, params: Value) -> Result<Value, RpcError> {
        let info = self.ask(device, "daemon.info").await?;
        let mut change = json!({"device": device, "method": method, "params": params,
            "base_generation": info["generation"]});
        if method == "selector.select" {
            let state = self.ask(device, "state.get").await?;
            let group = change["params"]["group"].as_str().unwrap();
            change["base_member"] = state["selectors"][group].clone();
        }
        self.call("link.change", change).await
    }

    async fn change_rules(&self, device: &str, ops: Value) -> Result<Value, RpcError> {
        let params = json!({"patch": ops.to_string()});
        self.change(device, "config.write", params).await
    }

    fn config(&self) -> Value {
        self.engine.snapshot().config().value().clone()
    }

    fn port_rules(&self) -> Vec<u64> {
        let rules = self.config()["rules"].as_array().cloned();
        let rules = rules.unwrap_or_default();
        rules.iter().filter_map(|r| r["port"].as_u64()).collect()
    }
}

/// Two computers, one of which may manage the other, `desk`.
async fn managed(config: &Value) -> (Kernel, Kernel) {
    let (desk, laptop) = (host(config).await, host(&shared(&["own"])).await);
    let code = json!({"code": desk.code().await, "name": "laptop"});
    let joined: LinkJoined = laptop.get("link.join", code).await;
    let name = json!({"device": joined.device.id, "name": "desk"});
    laptop.call("link.rename", name).await.unwrap();
    let laptop_there = json!({"device": "laptop"});
    desk.call("link.allow_manage", laptop_there).await.unwrap();
    laptop.asked("desk", None).await;
    (desk, laptop)
}

fn insert(port: u16) -> Value {
    json!([{"op": "insert_rule", "section": "rules", "value": {"port": port, "to": "a"}}])
}

/// Each of the three is a step of its own, and nothing but a word from
/// whoever sits there makes looking managing.
#[tokio::test(flavor = "multi_thread")]
async fn looking_is_not_managing() {
    let (desk, laptop) = managed(&shared(&["a", "b"])).await;
    let device = || json!({"device": "laptop"});
    let level = async |desk: &Kernel| {
        desk.links()
            .await
            .devices
            .remove(0)
            .access
            .map(|a| a.manage)
    };
    assert_eq!(level(&desk).await, Some(true));
    assert!(laptop.links().await.devices[0].lets_manage);
    laptop.change_rules("desk", insert(1)).await.unwrap();
    assert_eq!(desk.port_rules(), [1]);
    laptop.ask("desk", "profile.list").await.unwrap();

    // Only to look: it still may, at once, and what it could do ends.
    desk.call("link.allow", device()).await.unwrap();
    assert_eq!(level(&desk).await, Some(false));
    let refused = laptop.change_rules("desk", insert(2)).await;
    assert_eq!(reason(refused), ReasonCode::LinkManageOff);
    assert_eq!(
        reason(laptop.ask("desk", "profile.list").await),
        ReasonCode::LinkManageOff
    );
    let there = laptop.links().await.devices[0].clone();
    assert!(there.lets_look && !there.lets_manage);
    laptop.ask("desk", "daemon.info").await.unwrap();

    desk.call("link.disallow", device()).await.unwrap();
    laptop.asked("desk", Some(ReasonCode::LinkAccessOff)).await;
    let change = json!({"device": "desk", "method": "config.write", "base_generation": 1,
        "params": {"patch": insert(2).to_string()}});
    let off = laptop.call("link.change", change).await;
    assert_eq!(reason(off), ReasonCode::LinkAccessOff);
    // To look again is not what it was before that.
    desk.call("link.allow_manage", device()).await.unwrap();
    desk.call("link.disallow", device()).await.unwrap();
    assert_eq!(level(&desk).await, None);
    desk.call("link.allow", device()).await.unwrap();
    assert_eq!(level(&desk).await, Some(false));
    assert_eq!(desk.port_rules(), [1]);

    // Nor is pairing anew.
    desk.call("link.allow_manage", device()).await.unwrap();
    let code = json!({"code": desk.code().await, "name": "laptop"});
    let _: LinkJoined = laptop.get("link.join", code).await;
    assert_eq!(level(&desk).await, None);
    let there = laptop.links().await.devices[0].clone();
    assert!(!there.lets_look && !there.lets_manage);
}

/// Changes of the three kinds, and what each may not become.
#[tokio::test(flavor = "multi_thread")]
async fn a_managed_device_takes_three_kinds_of_change() {
    let mut config = shared(&["a", "b"]);
    config["rules"] = json!([{"port": 7, "to": "b"}]);
    let (desk, laptop) = managed(&config).await;

    let select = |group: &str, member: &str| json!({"group": group, "member": member});
    laptop
        .change("desk", "selector.select", select("Proxy", "b"))
        .await
        .unwrap();
    assert_eq!(desk.engine.selected("Proxy").as_deref(), Some("b"));
    let none = laptop.change("desk", "selector.select", select("Proxy", "c"));
    assert_eq!(none.await.unwrap_err().code, ErrorCode::NotFound as i32);
    // Based on another member than the one in use.
    let info = laptop.ask("desk", "daemon.info").await.unwrap();
    let stale = json!({"device": "desk", "method": "selector.select",
        "params": select("Proxy", "a"), "base_member": "a",
        "base_generation": info["generation"]});
    let stale = laptop.call("link.change", stale).await.unwrap_err();
    assert_eq!(stale.reason_code, Some(ReasonCode::LinkMemberChanged));
    assert_eq!(desk.engine.selected("Proxy").as_deref(), Some("b"));

    let rules = json!([
        {"op": "insert_rule", "section": "rules", "before": 0, "value": {"port": 8, "to": "a"},
         "comment": "from the laptop"},
        {"op": "set_rule_block", "section": "rules", "first": 0, "above": "both"},
        {"op": "replace_rule", "section": "rules", "rule": 1, "value": {"port": 9, "to": "Proxy"}},
    ]);
    laptop.change_rules("desk", rules).await.unwrap();
    assert_eq!(desk.port_rules(), [8, 9]);
    let written = std::fs::read_to_string(file(&desk.dir)).unwrap();
    assert!(written.contains("/* from the laptop */"), "{written}");
    // Only to what is there, and nothing but the rules.
    let nowhere = json!([{"op": "insert_rule", "section": "rules",
        "value": {"port": 1, "to": "nowhere"}}]);
    laptop.change_rules("desk", nowhere).await.unwrap_err();
    let own = json!([{"op": "insert_rule", "section": "rules",
        "value": {"port": 1, "to": {"type": "fake", "name": "own"}}}]);
    laptop.change_rules("desk", own).await.unwrap_err();
    // A comment stays one, whatever it says.
    let comment = "x */ ], \"final\": \"a\", \"rules\": [ /*\n// ], \"final\": \"a\"";
    let sly = json!([{"op": "insert_rule", "section": "rules", "value": {"port": 10, "to": "a"},
        "comment": comment}]);
    let _ = laptop.change_rules("desk", sly).await;
    assert_eq!(desk.config()["final"], "Proxy");
    assert_eq!(desk.config()["nodes"], config["nodes"]);

    // Based on something else than what is in effect.
    let mut stale = json!({"device": "desk", "method": "config.write",
        "params": {"patch": insert(1).to_string()}, "base_generation": 1});
    let error = laptop.call("link.change", stale.clone()).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::GenerationConflict as i32);
    // Not what its own parameters say it is based on.
    stale["params"]["base_generation"] = json!(desk.engine.generation());
    let error = laptop.call("link.change", stale).await.unwrap_err();
    assert_eq!(error.code, ErrorCode::GenerationConflict as i32);

    // Another configuration there is, without what is in it.
    let twin = json!({"name": "work", "config": shared(&["c"]).to_string()});
    desk.call("profile.create", twin).await.unwrap();
    let list = laptop.ask("desk", "profile.list").await.unwrap();
    assert_eq!(list.as_array().unwrap().len(), 2);
    let work = json!({"name": "work"});
    laptop.change("desk", "profile.switch", work).await.unwrap();
    assert_eq!(desk.members(), ["c"]);
    let read = json!({"device": "desk", "method": "profile.read", "params": {"name": "work"}});
    let refused = laptop.call("link.query", read).await;
    assert_eq!(reason(refused), ReasonCode::LinkReadOnly);
}

/// Temporary modifications of whoever sits there stay what they are.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_leaves_the_temporary_changes_of_others_alone() {
    let mut config = shared(&["a", "b"]);
    config["rules"] = json!([{"port": 7, "to": "b", "name": "seven"}]);
    let (desk, laptop) = managed(&config).await;
    let add = async |kernel: &Kernel, ops: Value| -> u64 {
        let params = json!({"patch": ops.to_string()});
        kernel.call("overlay.add", params).await.unwrap()["id"]
            .as_u64()
            .unwrap()
    };
    let node = json!([{"op": "upsert", "section": "nodes", "name": "x", "value": node("x")}]);
    let node = add(&desk, node).await;
    let changed = json!([{"op": "replace_rule", "section": "rules", "rule": "seven",
        "value": {"port": 7, "to": "a", "name": "seven"}}]);
    let changed = add(&desk, changed).await;

    let params = json!({"patch": insert(1).to_string()});
    let added = laptop.change("desk", "overlay.add", params).await.unwrap();
    let remove = |id: &Value| json!({"id": id});
    let not_rules = laptop.change("desk", "overlay.remove", remove(&json!(node)));
    assert_eq!(reason(not_rules.await), ReasonCode::LinkRulesOnly);
    // The rule it changes would be gone.
    let gone = json!([{"op": "remove_rule", "section": "rules", "rule": "seven"}]);
    let error = laptop.change_rules("desk", gone).await.unwrap_err();
    assert_eq!(error.reason_code, Some(ReasonCode::LinkDropsOverlay));
    assert_eq!(error.params.unwrap()["overlay"], changed);
    assert_eq!(desk.engine.overlays().len(), 3);
    let own = laptop.change("desk", "overlay.remove", remove(&added["id"]));
    own.await.unwrap();
    assert_eq!(desk.engine.overlays().len(), 2);
}

/// Whoever is asked decides: what the other side checks first says nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_through_looking_is_refused() {
    let (desk, laptop) = managed(&shared(&["a"])).await;
    let before = desk.config();
    for (method, params) in [
        ("device.set", json!({"base_generation": 1, "changes": {}})),
        ("mode.set", json!({"mode": "global"})),
        ("link.allow_manage", json!({"device": "laptop"})),
        ("config.rollback", json!({"generation": 1})),
        ("outbounds.test", json!({"tags": ["a"]})),
        (
            "link.change",
            json!({"device": "laptop", "method": "mode.set", "base_generation": 1}),
        ),
        ("daemon.info", json!({})),
        ("no.such.method", json!({})),
    ] {
        let error = laptop.change("desk", method, params).await.unwrap_err();
        assert!(
            error.code != ErrorCode::Internal as i32,
            "{method}: {error:?}"
        );
    }
    assert_eq!(desk.config(), before);
    assert_eq!(desk.engine.mode(), "rule");
}

/// What the host changed last, on the phone, as a notice and in the records.
#[tokio::test(flavor = "multi_thread")]
async fn whoever_sits_there_hears_of_a_change_and_undoes_it() {
    use rivulet_control::{Event, EventKind, Update, types::AgentChange};
    let mut config = shared(&["a", "b"]);
    config["rules"] = json!([{"port": 7, "to": "b"}]);
    let (desk, laptop) = managed(&config).await;
    let before = std::fs::read_to_string(file(&desk.dir)).unwrap();
    let mut events = desk.engine.events().subscribe(&[EventKind::AgentChanges]);
    let mut heard = async || match tokio::time::timeout(WAIT, events.recv()).await {
        Ok(Update::Event(notice)) => match notice.event {
            Event::AgentChanges(list) => list,
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    };
    laptop.change_rules("desk", insert(1)).await.unwrap();
    let id = desk.links().await.devices[0].id.clone();
    let told = heard().await;
    assert_eq!(told.len(), 1);
    assert_eq!(told[0].actor.as_deref(), Some("laptop"));
    assert_eq!(told[0].from_device.as_deref(), Some(&*id));
    assert!(told[0].undoable && told[0].file);

    // More of it soon after is the same run, whoever asks there.
    let params = json!({"group": "Proxy", "member": "b"});
    laptop
        .change("desk", "selector.select", params)
        .await
        .unwrap();
    laptop.change_rules("desk", insert(2)).await.unwrap();
    let list: Vec<AgentChange> = desk.get("agent.changes", json!({})).await;
    assert_eq!(list.len(), 1);
    assert_eq!((list[0].id, list[0].selections.len()), (told[0].id, 1));

    // The history and the timeline say which device it was.
    let history: Value = desk.get("config.history", json!({})).await;
    let made = |entry: &Value| entry["from_device"].as_str() == Some(&id);
    let made: Vec<_> = history.as_array().unwrap().iter().map(made).collect();
    assert_eq!(made, [false, true, true]);
    let versions: Value = desk.get("config.history", json!({"profile": "默认"})).await;
    assert_eq!(
        versions.as_array().unwrap().last().unwrap()["from_device"],
        *id
    );

    let timeline: Value = desk.get("insight.timeline", json!({})).await;
    let entries = timeline["entries"].as_array().unwrap();
    let selected = entries
        .iter()
        .find(|entry| entry["event"]["kind"] == "selector_changed");
    let selected = selected.unwrap_or_else(|| panic!("{timeline}"));
    assert_eq!(selected["from_device"], *id);
    assert_eq!(selected["actor"], "laptop");

    // One word from whoever sits there takes it all back.
    let undo = json!({"id": told[0].id});
    desk.call("agent.undo", undo).await.unwrap();
    assert_eq!(std::fs::read_to_string(file(&desk.dir)).unwrap(), before);
    assert_eq!(desk.engine.selected("Proxy").as_deref(), Some("a"));
    let list: Vec<AgentChange> = desk.get("agent.changes", json!({})).await;
    assert!(list.is_empty(), "{list:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_undoes_what_it_did_last_and_nothing_else() {
    use rivulet_control::{Requester, types::AgentChange};
    let (desk, laptop) = managed(&shared(&["a", "b"])).await;
    // An agent there changes something, and the laptop on top of it.
    let agent = Requester {
        actor: Some("claude-code".into()),
        agent: true,
        ..Requester::default()
    };
    let params = json!({"patch": insert(1).to_string()});
    let write = Request::parse("config.write", params).unwrap();
    agent.scope(desk.engine.handle(write)).await.unwrap();
    laptop.change_rules("desk", insert(2)).await.unwrap();
    let list = laptop.ask("desk", "agent.changes").await.unwrap();
    let list: Vec<AgentChange> = serde_json::from_value(list).unwrap();
    let [own, agents] = &list[..] else {
        panic!("{list:?}");
    };
    assert!(own.from_device.is_some() && agents.from_device.is_none());
    for other in [agents.id, 77] {
        let refused = laptop.change("desk", "agent.undo", json!({"id": other}));
        assert_eq!(reason(refused.await), ReasonCode::LinkNotLastChange);
    }
    let undo = json!({"id": own.id});
    laptop
        .change("desk", "agent.undo", undo.clone())
        .await
        .unwrap();
    assert_eq!(desk.port_rules(), [1]);
    // Whoever sits there still sees that it was in effect.
    let list: Vec<AgentChange> = desk.get("agent.changes", json!({})).await;
    let [undone, _] = &list[..] else {
        panic!("{list:?}");
    };
    assert_eq!((undone.id, undone.undoable), (own.id, false));
    let why = undone.taken_back.as_ref().map(|why| why.code.clone());
    assert_eq!(why, Some(ReasonCode::ChangeUndone));
    assert_eq!(undone.sections, own.sections);
    // Once.
    let again = laptop.change("desk", "agent.undo", undo).await;
    assert_eq!(reason(again), ReasonCode::LinkNotLastChange);
}

/// However often a device changes something, what was here before it can
/// still be gone back to.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_does_not_push_out_the_history() {
    let (desk, laptop) = managed(&shared(&["a", "b"])).await;
    let mine = desk.patch(insert(1)).await.unwrap()["generation"].clone();
    let text = std::fs::read_to_string(file(&desk.dir)).unwrap();
    for port in 2..27 {
        laptop.change_rules("desk", insert(port)).await.unwrap();
    }
    for query in [json!({}), json!({"profile": "默认"})] {
        let history: Value = desk.get("config.history", query).await;
        let history = history.as_array().unwrap();
        assert_eq!(history.len(), 20);
        let made = |entry: &&Value| entry["from_device"].is_null();
        assert_eq!(history.iter().filter(made).count(), 2, "{history:?}");
    }
    let back = json!({"generation": mine});
    desk.call("config.rollback", back).await.unwrap();
    assert_eq!(std::fs::read_to_string(file(&desk.dir)).unwrap(), text);
}

/// A phone cannot be called: it is the one that connects anew after what a
/// computer changes on it, and the connection there was serves until then.
#[tokio::test(flavor = "multi_thread")]
async fn a_managed_phone_shows_that_it_still_gets_through() {
    let (mac, phone) = (host(&shared(&["own"])).await, phone().await);
    phone.write(&shared(&["a", "b"])).await;
    let code = json!({"code": mac.code().await, "name": "Pixel"});
    let _: LinkJoined = phone.get("link.join", code).await;
    let there = phone.links().await.devices[0].id.clone();
    phone
        .call("link.allow_manage", json!({"device": there}))
        .await
        .unwrap();
    mac.asked("Pixel", None).await;
    phone.until_it_stays_connected().await;
    for port in 1..4 {
        let began = std::time::Instant::now();
        mac.change_rules("Pixel", insert(port)).await.unwrap();
        println!("confirmed after {:?}", began.elapsed());
        assert_eq!(phone.port_rules().len(), usize::from(port));
        let changes: Value = phone.get("agent.changes", json!({})).await;
        assert_eq!(changes[0]["confirming_until_ms"], Value::Null);
        // Nobody sees it as gone, nor as still being changed.
        let device = mac.links().await.devices.remove(0);
        assert_eq!(device.state, LinkState::Connected);
        assert!(!device.confirming);
        mac.ask("Pixel", "daemon.info").await.unwrap();
    }
}

/// The configuration is read in parts, from wherever the other device says:
/// also in the middle of a password.
#[tokio::test(flavor = "multi_thread")]
async fn a_part_of_the_configuration_has_no_secrets_either() {
    let mut config = shared(&["a", "b"]);
    config["nodes"][0]["password"] = json!("hunter2-hunter2-hunter2");
    config["nodes"][1]["headers"] = json!({"Authorization": "Bearer hunter2-hunter2"});
    let (desk, laptop) = managed(&config).await;
    desk.call("link.allow", json!({"device": "laptop"}))
        .await
        .unwrap();
    let read = async |offset: u64| {
        let query = json!({"device": "desk", "method": "config.get",
            "params": {"offset": offset}});
        laptop.call("link.query", query).await.unwrap()
    };
    let whole = read(0).await["text"].as_str().unwrap().to_owned();
    let view: Value = serde_json::from_str(&whole).unwrap();
    assert_eq!(view["config"]["nodes"][0]["password"], "(redacted)");
    let starts =
        (0..whole.len() + 200).filter(|at| *at >= whole.len() || whole.is_char_boundary(*at));
    for offset in starts.step_by(5) {
        let part = read(offset as u64).await["text"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(!part.contains("hunter2"), "from {offset}: {part}");
    }
}

/// Longer than one part: the parts make one text, and nothing shows where
/// they are cut.
#[tokio::test(flavor = "multi_thread")]
async fn a_long_configuration_has_no_secrets_and_is_whole() {
    let names: Vec<String> = (0..6000).map(|i| format!("n{i}")).collect();
    let mut config = shared(&names.iter().map(String::as_str).collect::<Vec<_>>());
    for node in config["nodes"].as_array_mut().unwrap() {
        node["password"] = json!("hunter2-hunter2-hunter2");
        node["headers"] = json!({"Authorization": "Bearer hunter2-hunter2"});
    }
    let (_desk, laptop) = managed(&config).await;
    let (mut offset, mut text, mut parts) = (0, String::new(), 0);
    loop {
        let query = json!({"device": "desk", "method": "config.get",
            "params": {"offset": offset}});
        let part = laptop.call("link.query", query).await.unwrap();
        text += part["text"].as_str().unwrap();
        parts += 1;
        match part["next"].as_u64() {
            Some(next) => offset = next,
            None => break,
        }
    }
    assert!(parts > 1);
    assert!(!text.contains("hunter2"));
    let view: Value = serde_json::from_str(&text).unwrap();
    let nodes = view["config"]["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 6000);
    assert!(nodes.iter().all(|node| node["password"] == "(redacted)"));
}

/// Everything there is to look at, with secrets wherever one can be written.
#[tokio::test(flavor = "multi_thread")]
async fn no_answer_to_a_device_has_a_secret() {
    let mut config = shared(&["a", "b"]);
    config["nodes"][0]["password"] = json!("hunter2-hunter2");
    config["rules"] = json!([{"port": 7, "to": "b", "name": "seven"}]);
    let (desk, laptop) = managed(&config).await;
    let written = r#"{
      // {"type": "fake", "name": "old", "password": "hunter2,hunter2;hunter2 hunter2}"}
      // 旧密码 password：hunter2-hunter2
      "nodes": [{"type": "fake", "name": "a", "label": "a", "password": "hunter2-hunter2"},
                {"type": "fake", "name": "b", "label": "b"}],
      "groups": [{"type": "selector", "name": "Proxy", "members": ["a", "b"]}],
      "rules": [
        // password: hunter2-hunter2
        {"port": 7, "to": "b", "name": "seven"}, // psk = hunter2-hunter2
      ],
      "final": "Proxy"
    }"#;
    desk.call("config.write", json!({"config": written}))
        .await
        .unwrap();
    let mut secret = node("x");
    secret["password"] = json!("hunter2-hunter2");
    let patch = json!([{"op": "upsert", "section": "nodes", "name": "x", "value": secret}]);
    desk.call("overlay.add", json!({"patch": patch.to_string()}))
        .await
        .unwrap();
    let mut failed = Vec::new();
    for method in rivulet_control::methods::NAMES {
        let answer = laptop.ask("desk", method).await;
        let answer = match answer {
            Ok(value) => value.to_string(),
            Err(error) => serde_json::to_string(&error).unwrap(),
        };
        if let Some(at) = answer.find("hunter2") {
            let from = answer.floor_char_boundary(at.saturating_sub(120));
            let to = answer.ceil_char_boundary(at + 60);
            failed.push(format!("{method}: {}", &answer[from..to]));
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}
