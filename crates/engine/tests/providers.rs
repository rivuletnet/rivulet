//! A configuration that follows a provider, and what becomes of it when the
//! user changes it.
mod support;
use rivulet_config::ComponentId;
use rivulet_control::{
    EventSource, Handler, ReasonCode, RpcError,
    methods::{Reply, Request},
    types::*,
};
use rivulet_core::{component::ComponentKind, tag::Tag};
use rivulet_engine::{Engine, EngineOptions, Registry};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use support::*;
use tempfile::TempDir;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
};

/// An HTTP server that answers every request alike.
struct Provider {
    url: String,
    answer: Arc<Mutex<String>>,
    /// Held while no request is answered.
    gate: Arc<tokio::sync::Mutex<()>>,
}

impl Provider {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/sub?token=t", listener.local_addr().unwrap());
        let answer = Arc::new(Mutex::new(Self::error(503)));
        let answers = answer.clone();
        let gate: Arc<tokio::sync::Mutex<()>> = Arc::default();
        let held = gate.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let text = answers.lock().unwrap().clone();
                let gate = held.clone();
                tokio::spawn(async move {
                    let mut stream = BufReader::new(stream);
                    head(&mut stream).await;
                    drop(gate.lock().await);
                    let _ = stream.write_all(text.as_bytes()).await;
                });
            }
        });
        Self { url, answer, gate }
    }
    fn serve(&self, headers: &str, body: &str) {
        *self.answer.lock().unwrap() = format!(
            "HTTP/1.1 200 OK\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
    }
    /// Leaves requests waiting until the guard is dropped.
    fn hold(&self) -> tokio::sync::OwnedMutexGuard<()> {
        self.gate.clone().try_lock_owned().unwrap()
    }
    fn error(status: u16) -> String {
        format!("HTTP/1.1 {status} Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
    }
    fn fail(&self) {
        *self.answer.lock().unwrap() = Self::error(503);
    }
}

/// The first line of a request, read to its end.
async fn head(stream: &mut BufReader<TcpStream>) -> String {
    let mut first = String::new();
    loop {
        let mut line = String::new();
        if stream.read_line(&mut line).await.unwrap_or(0) == 0 || line == "\r\n" {
            return first;
        }
        if first.is_empty() {
            first = line;
        }
    }
}

/// An HTTP proxy that is every destination itself, sending back what it
/// gets.
async fn proxy() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut stream = BufReader::new(stream);
                head(&mut stream).await;
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await;
                let mut buffer = [0; 1024];
                while let Ok(n) = stream.read(&mut buffer).await
                    && n > 0
                {
                    let _ = stream.write_all(&buffer[..n]).await;
                }
            });
        }
    });
    port
}

/// A provider's configuration with these nodes, all at `port`.
fn clash(nodes: &[&str], port: u16) -> String {
    let list: String = nodes
        .iter()
        .map(|n| format!("  - {{name: {n}, type: http, server: 127.0.0.1, port: {port}}}\n"))
        .collect();
    let names = nodes.join(", ");
    format!(
        "proxies:\n{list}proxy-groups:\n  - {{name: pick, type: select, proxies: [{names}, DIRECT]}}\n\
         rules:\n  - DOMAIN-SUFFIX,direct.example,DIRECT\n  - MATCH,pick\n"
    )
}

const TITLED: &str = "Profile-Title: base64:5L6L5a2Q5py65Zy6\r\n\
    Subscription-Userinfo: upload=1; download=2; total=30; expire=1900000000\r\n";
/// What `TITLED` says.
const TITLE: &str = "例子机场";

struct Machine {
    hub: Arc<Hub>,
    dir: TempDir,
    engine: Engine,
}

impl Machine {
    fn file(dir: &TempDir) -> PathBuf {
        dir.path().join("config.jsonc")
    }
    fn registry(hub: &Arc<Hub>) -> Registry {
        let mut registry = hub.registry();
        registry
            .register_outbound(rivulet_proto_http::HttpOutboundFactory)
            .unwrap();
        registry
    }
    fn options(dir: &TempDir) -> EngineOptions {
        let mut options = listener_options(dir);
        options.config_file = Some(Self::file(dir));
        options
    }
    async fn start(config: &Value) -> Self {
        let (hub, dir) = (Hub::new(), tempfile::tempdir().unwrap());
        std::fs::write(Self::file(&dir), config.to_string()).unwrap();
        Self::run(hub, dir).await
    }
    async fn run(hub: Arc<Hub>, dir: TempDir) -> Self {
        let selected = rivulet_engine::selected_config_file(&Self::file(&dir)).unwrap();
        let text = std::fs::read_to_string(selected).unwrap();
        let engine = Engine::start(Self::registry(&hub), Self::options(&dir), &text)
            .await
            .unwrap();
        Self { hub, dir, engine }
    }
    async fn restart(self) -> Self {
        self.engine.shutdown();
        self.hub.wait_all_stopped().await;
        Self::run(self.hub, self.dir).await
    }
    /// Follows `provider` and has its first answer.
    async fn following(provider: &Provider) -> Self {
        let machine = Self::start(&json!({"managed": {"url": provider.url,
            "download_detour": "direct"}}))
        .await;
        let status = machine.update().await;
        assert!(status.failure.is_none(), "{status:?}");
        machine
    }

    async fn call(&self, request: Request) -> Reply {
        self.engine
            .handle(request)
            .await
            .unwrap_or_else(|e| panic!("{e:?}"))
    }
    async fn refused(&self, request: Request) -> RpcError {
        self.engine.handle(request).await.expect_err("refused")
    }
    async fn update(&self) -> ManagedStatus {
        let Reply::ManagedUpdate(status) = self
            .call(Request::ManagedUpdate(ProfileQuery::default()))
            .await
        else {
            panic!("managed.update")
        };
        status
    }
    async fn refresh(&self, name: &str) {
        self.call(Request::SubscriptionUpdateMethod(SubscriptionUpdate {
            tag: name.into(),
            profile: None,
        }))
        .await;
    }
    async fn plan(&self, patch: &Value) -> Preview {
        let mut request = PlanRequest::from(ConfigInput::Patch(patch.to_string()));
        request.target = Some(PlanTarget::Takeover);
        request.file = true;
        let Reply::ConfigPlan(preview) = self.call(Request::ConfigPlan(request)).await else {
            panic!("config.plan")
        };
        preview
    }
    async fn take_over(&self, patch: &Value) {
        self.call(Request::ConfigTakeover(Takeover {
            patch: Some(patch.to_string()),
            ..Takeover::default()
        }))
        .await;
    }
    async fn go_back(&self, to: Value) -> u64 {
        let version = ask(self, "config.rollback", to).await.unwrap();
        version["generation"].as_u64().unwrap()
    }
    async fn select(&self, member: &str) {
        self.call(Request::SelectorSelect(
            serde_json::from_value(json!({"group": "pick", "member": member})).unwrap(),
        ))
        .await;
    }
    /// The members of `pick` and the one in use.
    async fn pick(&self) -> (Vec<String>, String) {
        let Reply::StateGet(mut state) = self.call(Request::StateGet(Empty {})).await else {
            panic!("state.get")
        };
        state.expand();
        (
            state.groups["pick"].members.clone(),
            state.selectors["pick"].clone(),
        )
    }
    fn node(&self, name: &str) -> Option<u64> {
        self.engine.snapshot().instance_id(&ComponentId {
            kind: ComponentKind::Outbound,
            tag: Tag::new(name).unwrap(),
        })
    }
    fn text(&self) -> String {
        std::fs::read_to_string(Self::file(&self.dir)).unwrap()
    }
    /// An open connection through the group in use.
    async fn connect(&self) -> tokio::io::DuplexStream {
        let (_, sink) = self.hub.sink("L1", None).await;
        let (mut client, answer) =
            offer_stream(&self.hub, &sink, "in", domain("site.example", 443));
        assert!(matches!(outcome(answer).await, Outcome::Accepted(_)));
        echo(&mut client).await;
        client
    }
}

async fn echo(client: &mut tokio::io::DuplexStream) {
    client.write_all(b"ping").await.unwrap();
    assert_eq!(read_exact(client, 4).await, b"ping");
}

fn owned(names: &[&str]) -> Vec<String> {
    names.iter().map(|&n| n.into()).collect()
}

/// The other configuration's `config.get`.
async fn shown(machine: &Machine, profile: &str) -> ConfigView {
    let query = json!({"profile": profile});
    let request = Request::ConfigGet(serde_json::from_value(query).unwrap());
    let Reply::ConfigGet(page) = machine.call(request).await else {
        panic!("config.get")
    };
    let page: Value = serde_json::to_value(page).unwrap();
    serde_json::from_str(page["text"].as_str().unwrap()).unwrap()
}

/// What `request` answers, as JSON.
async fn ask(machine: &Machine, method: &str, params: Value) -> Result<Value, RpcError> {
    let request = Request::parse(method, params)?;
    machine.engine.handle(request).await?.encode(method)
}

async fn create(machine: &Machine, params: Value) -> Result<String, RpcError> {
    let request = serde_json::from_value(params).unwrap();
    match machine
        .engine
        .handle(Request::ProfileCreate(request))
        .await?
    {
        Reply::ProfileCreate(made) => Ok(made.name),
        _ => panic!("profile.create"),
    }
}

/// An address is all it takes: the name comes from the provider, nothing is
/// asked, and what was downloaded is used as it is.
#[tokio::test]
async fn an_address_becomes_a_configuration_that_follows_it_whole() {
    let (provider, port) = (Provider::start().await, proxy().await);
    provider.serve(TITLED, &clash(&["hk", "jp"], port));
    let machine = Machine::start(&json!({"final": "direct"})).await;
    let name = create(&machine, json!({"url": provider.url}))
        .await
        .unwrap();
    assert_eq!(name, TITLE);
    // The same address again is the same one, which is used at once.
    let again = json!({"url": provider.url, "select": true});
    let again = ask(&machine, "profile.create", again).await.unwrap();
    assert_eq!(again, json!({"name": TITLE, "existing": true}));
    provider.fail();
    assert_eq!(
        machine.pick().await,
        (owned(&["hk", "jp", "direct"]), "hk".into())
    );
    machine.connect().await;
    let view = machine.engine.config_view();
    assert_eq!(view.file.config, json!({"managed": {"url": provider.url}}));

    // All of it follows, rules included.
    let next = clash(&["sg"], port).replace("direct.example", "other.example");
    provider.serve(TITLED, &next);
    assert!(machine.update().await.failure.is_none());
    assert_eq!(machine.pick().await.0, owned(&["sg", "direct"]));
    let config = machine.engine.config_view().config;
    assert_eq!(config["rules"][0]["domain_suffix"], "other.example");

    // Nothing is made of an address that gives nothing.
    provider.fail();
    let names = || rivulet_engine::profile_names(&Machine::file(&machine.dir)).unwrap();
    let before = names();
    assert!(
        create(&machine, json!({"url": provider.url}))
            .await
            .is_err()
    );
    provider.serve("", "<html>Sign in</html>");
    assert!(
        create(&machine, json!({"url": provider.url}))
            .await
            .is_err()
    );
    assert_eq!(names(), before);
}

#[tokio::test]
async fn an_address_with_only_nodes_becomes_a_subscription_in_an_ordinary_configuration() {
    let (provider, port) = (Provider::start().await, proxy().await);
    provider.serve(
        "Content-Disposition: attachment; filename*=UTF-8''%E5%8D%97%E9%A3%8E.txt\r\n",
        &format!("http://127.0.0.1:{port}#hk\nhttp://127.0.0.1:{port}#jp\n"),
    );
    let machine = Machine::start(&json!({"final": "direct"})).await;
    let name = create(&machine, json!({"url": provider.url, "select": true}))
        .await
        .unwrap();
    assert_eq!(name, "南风");
    provider.fail();
    let view = machine.engine.config_view();
    assert!(view.managed_sections.is_empty());
    assert_eq!(
        view.file.config,
        json!({
            "subscriptions": [{
                "type": "remote",
                "name": "南风",
                "url": provider.url,
                "create_group": false
            }],
            "groups": [
                {"name": "节点选择", "members": ["自动选择", {"subscription": "南风"}]},
                {
                    "name": "自动选择",
                    "type": "urltest",
                    "interval": "10m",
                    "members": [{"subscription":"南风"}]
                }
            ],
            "final": "节点选择"
        })
    );
    machine.connect().await;
    let machine = machine.restart().await;
    machine.connect().await;
}

/// What is looked at before importing has the name the configuration gets.
#[tokio::test]
async fn a_preview_says_what_the_provider_calls_it() {
    let (provider, port) = (Provider::start().await, proxy().await);
    let machine = Machine::start(&json!({"final": "direct"})).await;
    let list = format!("http://127.0.0.1:{port}#hk\n");
    let written = format!("# name: 南风\n{}", clash(&["hk"], port));
    for (headers, body, name) in [
        (TITLED, &*clash(&["hk"], port), json!(TITLE)),
        (TITLED, &*list, json!(TITLE)),
        ("", &*written, json!("南风")),
        // The address says no more than the app knows.
        ("", &*list, Value::Null),
    ] {
        provider.serve(headers, body);
        let read = ask(&machine, "config.import", json!({"url": provider.url}));
        assert_eq!(read.await.unwrap()["name"], name);
    }
    let read = ask(&machine, "config.import", json!({"text": written}));
    assert_eq!(read.await.unwrap()["name"], Value::Null);

    // It also says when the subscription ends, if the provider does.
    provider.serve(
        "Subscription-Userinfo: total=1E3; expire=1700000000\r\n",
        &list,
    );
    let read = ask(&machine, "config.import", json!({"url": provider.url}));
    let info = &read.await.unwrap()["userinfo"];
    assert_eq!([&info["expire"], &info["total"]], [1_700_000_000, 1000]);
}

/// The first change a user makes.
fn first_change() -> Value {
    json!([{"op": "insert_rule", "section": "rules", "before": 0,
        "value": {"domain": "mine.example", "to": "hk"}}])
}

#[tokio::test]
async fn changing_a_providers_rules_keeps_its_nodes_updating_and_connections_open() {
    let (provider, port) = (Provider::start().await, proxy().await);
    provider.serve(TITLED, &clash(&["hk", "jp"], port));
    let machine = Machine::following(&provider).await;
    let status = machine.update().await;
    assert_eq!(status.name.as_deref(), Some(TITLE));
    assert_eq!(status.userinfo.unwrap().total, Some(30));
    machine.select("jp").await;
    let node = machine.node("jp").unwrap();
    let mut client = machine.connect().await;

    // Asked before anything changes.
    let before = machine.text();
    let plan = machine.plan(&first_change()).await;
    assert_eq!(
        plan.takeover,
        Some(TakeoverNodes {
            subscription: Some(TITLE.into()),
            fixed_nodes: 0
        })
    );
    assert_eq!(plan.affected_flows, 0);
    let changed: Vec<_> = plan
        .diff
        .components
        .iter()
        .map(|c| c.id.tag.as_str())
        .collect();
    assert_eq!(changed, [format!("{TITLE}/hk")]);
    assert_eq!(machine.text(), before);

    // Nothing is downloaded for it.
    provider.fail();
    let generation = machine.engine.generation();
    machine.take_over(&first_change()).await;
    assert_eq!(machine.engine.generation(), generation + 1);
    assert_eq!(plan.file.unwrap(), machine.text());
    assert_eq!(
        machine.pick().await,
        (owned(&["hk", "jp", "direct"]), "jp".into())
    );
    assert_eq!(machine.node("jp"), Some(node));
    echo(&mut client).await;
    let error = machine
        .refused(Request::ManagedUpdate(ProfileQuery::default()))
        .await;
    assert!(error.message.contains("managed"), "{error:?}");

    // Nor after a restart.
    drop(client);
    let machine = machine.restart().await;
    assert_eq!(
        machine.pick().await,
        (owned(&["hk", "jp", "direct"]), "jp".into())
    );
    machine.connect().await;

    // From here on the provider's nodes arrive, not its rules.
    let next = clash(&["hk", "sg", "jp"], port).replace("direct.example", "other.example");
    provider.serve(TITLED, &next);
    machine.refresh(TITLE).await;
    assert_eq!(
        machine.pick().await,
        (owned(&["hk", "sg", "jp", "direct"]), "jp".into())
    );
    let config = machine.engine.config_view().config;
    assert_eq!(config["rules"][0]["domain"], "mine.example");
    assert_eq!(config["rules"][1]["domain_suffix"], "direct.example");
}

/// Surge keeps its nodes in a form no subscription reads.
#[tokio::test]
async fn nodes_a_subscription_cannot_read_are_written_and_counted() {
    let (provider, port) = (Provider::start().await, proxy().await);
    provider.serve(
        "",
        &format!(
            "[Proxy]\nhk = http, 127.0.0.1, {port}\njp = http, 127.0.0.1, {port}\n\
             [Proxy Group]\npick = select, hk, jp\n[Rule]\nFINAL,pick\n"
        ),
    );
    let machine = Machine::following(&provider).await;
    machine.select("jp").await;
    let node = machine.node("jp").unwrap();
    let plan = machine.plan(&first_change()).await;
    assert_eq!(
        plan.takeover,
        Some(TakeoverNodes {
            subscription: None,
            fixed_nodes: 2
        })
    );
    machine.take_over(&first_change()).await;
    assert_eq!(machine.pick().await, (owned(&["hk", "jp"]), "jp".into()));
    assert_eq!(machine.node("jp"), Some(node));
}

/// A configuration that is not in use is read, updated and changed like the
/// one that is, and what runs stays as it is.
#[tokio::test]
async fn a_configuration_not_in_use_is_read_updated_and_changed() {
    let (provider, port) = (Provider::start().await, proxy().await);
    provider.serve(TITLED, &clash(&["hk", "jp"], port));
    let machine = Machine::start(&json!({"final": "direct"})).await;
    create(&machine, json!({"url": provider.url}))
        .await
        .unwrap();
    let generation = machine.engine.generation();

    let view = shown(&machine, TITLE).await;
    assert_eq!(view.config["nodes"][1]["name"], "jp");
    assert_eq!(view.file.config, json!({"managed": {"url": provider.url}}));
    assert_eq!(view.file.profile.as_deref(), Some(TITLE));
    assert!(view.managed_sections.contains(&"rules".to_owned()));

    provider.serve(TITLED, &clash(&["hk", "jp", "sg"], port));
    let named = || json!({"profile": TITLE});
    let status = ask(&machine, "managed.update", named()).await.unwrap();
    assert_eq!(status["failure"], Value::Null, "{status}");
    let nodes = shown(&machine, TITLE).await.config["nodes"].clone();
    assert_eq!(nodes[2]["name"], "sg");
    // One that does not work is not taken.
    provider.serve(TITLED, "<html>Sign in</html>");
    let status = ask(&machine, "managed.update", named()).await.unwrap();
    assert_eq!(status["failure"]["category"], "invalid_content");
    assert_eq!(shown(&machine, TITLE).await.config["nodes"], nodes);
    let again = ask(&machine, "managed.status", named()).await.unwrap();
    assert_eq!(again["failure"], status["failure"]);

    // The first change of its rules, as of the one in use.
    let rule = json!([{"op": "insert_rule", "section": "rules", "before": 0,
        "value": {"domain": "mine.example", "to": "direct"}}]);
    let with = |more: Value| {
        let mut params = json!({"profile": TITLE, "patch": rule.to_string()});
        for (key, value) in more.as_object().unwrap() {
            params[key] = value.clone();
        }
        params
    };
    let refused = ask(&machine, "config.write", with(json!({}))).await;
    assert!(refused.is_err(), "{refused:?}");
    let target = json!({"target": "takeover", "file": true});
    let plan = ask(&machine, "config.plan", with(target)).await.unwrap();
    assert_eq!(
        plan["takeover"],
        json!({"subscription": TITLE, "fixed_nodes": 0})
    );
    assert_eq!(plan["affected_flows"], 0);
    assert_eq!(plan["diff"]["route_rules_changed"], true);
    provider.fail();
    ask(&machine, "config.takeover", with(json!({})))
        .await
        .unwrap();
    let view = shown(&machine, TITLE).await;
    assert_eq!(view.file.text, plan["file"].as_str().map(str::to_owned));
    assert_eq!(view.config["rules"][0]["domain"], "mine.example");
    assert!(view.managed_sections.is_empty());
    let nodes = view.subscriptions[TITLE].iter();
    let nodes: Vec<_> = nodes
        .map(|n| (n.name.as_str(), n.protocol.as_str()))
        .collect();
    assert_eq!(nodes, [("hk", "http"), ("jp", "http"), ("sg", "http")]);

    // Now it is an ordinary one with a subscription.
    ask(&machine, "config.write", with(json!({})))
        .await
        .unwrap();
    assert_eq!(
        shown(&machine, TITLE).await.config["rules"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    provider.serve(TITLED, &clash(&["hk", "tw"], port));
    let update = json!({"name": TITLE, "profile": TITLE});
    let status = ask(&machine, "subscription.update", update).await.unwrap();
    assert_eq!(status["nodes"], 2, "{status}");
    let list = ask(&machine, "subscription.list", named()).await.unwrap();
    assert_eq!(list[0]["nodes"], 2);

    // Nothing of it reached what runs.
    assert_eq!(machine.engine.generation(), generation);
    assert_eq!(machine.text(), json!({"final": "direct"}).to_string());
    provider.fail();
    ask(&machine, "profile.switch", json!({"name": TITLE}))
        .await
        .unwrap();
    assert_eq!(machine.pick().await.0, owned(&["hk", "tw", "direct"]));
    machine.connect().await;
    // Naming the one in use is the same as naming none.
    let rule = with(json!({"patch": "[]"}));
    ask(&machine, "config.write", rule).await.unwrap();
    assert!(machine.engine.generation() > generation);
}

/// Going back to what followed the provider follows it again.
#[tokio::test]
async fn going_back_follows_the_provider_again() {
    let (provider, port) = (Provider::start().await, proxy().await);
    provider.serve(TITLED, &clash(&["hk", "jp"], port));
    let machine = Machine::following(&provider).await;
    machine.select("jp").await;
    let node = machine.node("jp").unwrap();
    let (before, following) = (machine.text(), machine.engine.generation());
    let mut client = machine.connect().await;
    machine.take_over(&first_change()).await;
    let own = machine.engine.generation();
    // Many changes later, still.
    for i in 0..25 {
        let rule = json!([{"op": "insert_rule", "section": "rules", "before": 0,
            "value": {"domain": format!("{i}.example"), "to": "direct"}}]);
        ask(&machine, "config.write", json!({"patch": rule.to_string()}))
            .await
            .unwrap();
    }

    provider.fail();
    let history = history(&machine, Some("默认")).await;
    assert!(history.contains(&following), "{history:?}");
    machine
        .go_back(json!({"profile": "默认", "generation": following}))
        .await;
    assert_eq!(machine.text(), before);
    assert_eq!(
        machine.pick().await,
        (owned(&["hk", "jp", "direct"]), "jp".into())
    );
    assert_eq!(machine.node("jp"), Some(node));
    echo(&mut client).await;
    drop(client);

    let machine = machine.restart().await;
    provider.serve(TITLED, &clash(&["hk", "sg", "jp"], port));
    let status = machine.update().await;
    assert!(status.failure.is_none() && !status.held, "{status:?}");
    assert_eq!(
        machine.pick().await,
        (owned(&["hk", "sg", "jp", "direct"]), "jp".into())
    );
    assert!(own > following);
}

/// A user who takes back what they changed has the provider's rules again.
#[tokio::test]
async fn undoing_the_only_change_follows_the_provider_again() {
    let (provider, port) = (Provider::start().await, proxy().await);
    provider.serve(TITLED, &clash(&["hk", "jp"], port));
    let machine = Machine::following(&provider).await;
    machine.select("jp").await;
    let before = machine.text();
    let mut client = machine.connect().await;
    machine.take_over(&first_change()).await;
    let (_, info) = the_one(&machine).await;
    assert_eq!(info["source"], json!(null));
    assert_eq!(info["provider"], json!(provider.url));

    // What it sends since makes no difference to whose the rules are.
    let next = clash(&["hk", "sg", "jp"], port).replace("direct.example", "other.example");
    provider.serve(TITLED, &next);
    machine.refresh(TITLE).await;
    provider.fail();

    // Another change of the user's own stays one.
    let write = async |patch: Value| {
        ask(
            &machine,
            "config.write",
            json!({"patch": patch.to_string()}),
        )
        .await
        .unwrap()
    };
    write(
        json!([{"op": "insert_rule", "section": "rules", "before": 0,
        "value": {"domain": "second.example", "to": "direct"}}]),
    )
    .await;
    let remove = json!([{"op": "remove_rule", "section": "rules", "rule": 0}]);
    write(remove.clone()).await;
    assert_eq!(the_one(&machine).await.1["source"], json!(null));

    write(remove).await;
    let (config, info) = the_one(&machine).await;
    assert_eq!(info["source"], json!(provider.url), "{}", machine.text());
    assert_eq!(info["provider"], json!(null));
    assert_eq!(
        serde_json::from_str::<Value>(&machine.text()).unwrap(),
        serde_json::from_str::<Value>(&before).unwrap()
    );
    // With the newest it sent, and nothing downloaded or cut for it.
    assert_eq!(config["rules"][0]["domain_suffix"], "other.example");
    assert_eq!(
        machine.pick().await,
        (owned(&["hk", "sg", "jp", "direct"]), "jp".into())
    );
    echo(&mut client).await;
    drop(client);

    let machine = machine.restart().await;
    assert_eq!(
        machine.pick().await,
        (owned(&["hk", "sg", "jp", "direct"]), "jp".into())
    );
}

/// The first change to a provider's rules can be a temporary one that is to
/// stay: one change, that says what became lasting.
#[tokio::test]
async fn a_temporary_change_to_a_providers_rules_is_made_lasting() {
    let (provider, port) = (Provider::start().await, proxy().await);
    provider.serve(TITLED, &clash(&["hk", "jp"], port));
    let machine = Machine::following(&provider).await;
    let patch = first_change().to_string();
    let added = ask(
        &machine,
        "overlay.add",
        json!({"patch": patch, "note": "mine"}),
    )
    .await;
    let id = added.unwrap()["id"].as_u64().unwrap();
    let kept = json!({"patch": patch, "replaces_overlays": [id]});
    ask(&machine, "config.takeover", kept).await.unwrap();
    let (config, _) = the_one(&machine).await;
    let mine = config["rules"].as_array().unwrap().iter();
    let mine = mine.filter(|rule| rule["domain"] == "mine.example");
    assert_eq!(mine.count(), 1);
    let list = ask(&machine, "config.history", json!({})).await.unwrap();
    let last = list.as_array().unwrap().last().unwrap();
    assert_eq!(last["source"], "takeover");
    assert_eq!(last["overlays"], json!(null));
    assert_eq!(last["ended"][0]["note"], "mine");
    assert_eq!(last["changed"], json!(null));
    let items = last["changes"]["items"].as_array().unwrap();
    assert_eq!((items.len(), &items[0]["change"]), (1, &json!("added")));
    assert_eq!(items[0]["rules"][0]["to"], "hk");
}

/// With changes left, the user says so.
#[tokio::test]
async fn a_configuration_is_handed_back_to_its_provider() {
    let (provider, port) = (Provider::start().await, proxy().await);
    provider.serve(TITLED, &clash(&["hk", "jp"], port));
    let machine = Machine::following(&provider).await;
    let refused = ask(&machine, "config.hand_back", json!({})).await;
    assert!(refused.unwrap_err().message.contains("provider"));
    machine.take_over(&first_change()).await;
    // The nodes are the provider's still: only the rules became one's own.
    let made = last_change(&machine).await;
    assert_eq!(made["source"], "takeover");
    let rule = |change: &str, to: Value| {
        let mut rule = json!({"field": "domain", "values": ["mine.example"], "count": 1});
        if to.is_string() {
            rule["to"] = to;
        }
        json!([{"kind": "rule", "change": change, "count": 1, "names": [], "rules": [rule]}])
    };
    let items = &made["changes"]["items"];
    assert_eq!(*items, rule("added", json!("hk")), "{made}");
    assert_eq!(made["changes"]["route_rules_changed"], true);
    assert_eq!(made["changes"]["subscriptions_changed"], false);
    assert_eq!(made["changed"], json!(null), "{made}");
    // What belongs to this device stays as it is.
    let test = json!([{"op": "set", "section": "latency_test", "value": {"timeout": "3s"}}]);
    let own = ask(&machine, "config.write", json!({"patch": test.to_string()})).await;
    let own = own.unwrap()["generation"].as_u64().unwrap();

    provider.fail();
    ask(&machine, "config.hand_back", json!({})).await.unwrap();
    let made = last_change(&machine).await;
    assert_eq!(made["source"], "hand_back");
    let items = &made["changes"]["items"];
    assert_eq!(*items, rule("removed", Value::Null), "{made}");
    assert_eq!(made["changed"], json!(null), "{made}");
    let (config, info) = the_one(&machine).await;
    assert_eq!(info["source"], json!(provider.url));
    assert_eq!(config["rules"][0]["domain_suffix"], "direct.example");
    assert_eq!(config["latency_test"]["timeout"], "3s");

    // The changes are not lost, and it can be done while another is in use.
    machine
        .go_back(json!({"profile": "默认", "generation": own}))
        .await;
    // The address is the same as before.
    let made = last_change(&machine).await;
    assert_eq!(made["changed"], json!(null), "{made}");
    let (config, info) = the_one(&machine).await;
    assert_eq!(info["provider"], json!(provider.url));
    assert_eq!(config["rules"][0]["domain"], "mine.example");
    let other = json!({"name": "other", "config": "{\"final\": \"direct\"}", "select": true});
    create(&machine, other).await.unwrap();
    let first = json!({"profile": "默认"});
    ask(&machine, "config.hand_back", first.clone())
        .await
        .unwrap();
    let back = shown(&machine, "默认").await.config;
    assert_eq!(back["managed"]["url"], provider.url);
    assert_eq!(back["latency_test"]["timeout"], "3s");
}

/// The newest version, the same in both histories.
async fn last_change(machine: &Machine) -> Value {
    let last = async |of: Value| {
        let list = ask(machine, "config.history", of).await.unwrap();
        let mut last = list.as_array().unwrap().last().unwrap().clone();
        let entry = last.as_object_mut().unwrap();
        entry.retain(|key, _| key != "generation" && key != "applied_at_ms");
        last
    };
    let (all, own) = (
        last(json!({})).await,
        last(json!({"profile": "默认"})).await,
    );
    assert_eq!(all, own);
    all
}

/// The configuration in use and what `profile.list` says of it.
async fn the_one(machine: &Machine) -> (Value, Value) {
    let list = ask(machine, "profile.list", json!({})).await.unwrap();
    let info = list
        .as_array()
        .unwrap()
        .iter()
        .find(|info| info["current"] == true)
        .unwrap()
        .clone();
    (machine.engine.config_view().config, info)
}

/// What the user went back from does not come back by itself.
#[tokio::test]
async fn a_version_the_user_went_back_from_stays_away() {
    let (provider, port) = (Provider::start().await, proxy().await);
    let (good, bad) = (clash(&["hk", "jp"], port), clash(&["ads"], port));
    provider.serve(TITLED, &good);
    let machine = Machine::following(&provider).await;
    let first = machine.engine.generation();
    provider.serve(TITLED, &bad);
    assert!(!machine.update().await.held);
    let second = machine.engine.generation();
    assert_eq!(machine.pick().await.0, owned(&["ads", "direct"]));

    machine.go_back(json!({"generation": first})).await;
    let members = owned(&["hk", "jp", "direct"]);
    assert_eq!(machine.pick().await.0, members);
    let generation = machine.engine.generation();
    let status = machine.update().await;
    assert!(status.failure.is_none() && status.held, "{status:?}");
    let machine = machine.restart().await;
    // The same with another comment is the same.
    provider.serve(TITLED, &format!("# today\n{bad}"));
    assert!(machine.update().await.held);
    assert_eq!(machine.pick().await.0, members);
    assert_eq!(machine.engine.generation(), generation);

    // On purpose it does.
    machine.go_back(json!({"generation": second})).await;
    assert_eq!(machine.pick().await.0, owned(&["ads", "direct"]));
    assert!(!machine.update().await.held);
    machine.go_back(json!({"generation": first})).await;

    provider.serve(TITLED, &clash(&["hk", "jp", "sg"], port));
    assert!(!machine.update().await.held);
    assert_eq!(machine.pick().await.0, owned(&["hk", "jp", "sg", "direct"]));
}

/// Nodes keep updating after a change made while something newer was held.
#[tokio::test]
async fn a_change_while_a_version_is_held_gets_its_nodes() {
    let (provider, port) = (Provider::start().await, proxy().await);
    let tagged = format!("ETag: \"2\"\r\n{TITLED}");
    provider.serve(TITLED, &clash(&["hk"], port));
    let machine = Machine::following(&provider).await;
    let first = machine.engine.generation();
    provider.serve(&tagged, &clash(&["hk", "jp"], port));
    machine.update().await;
    machine.go_back(json!({"generation": first})).await;
    machine.take_over(&first_change()).await;
    assert_eq!(machine.pick().await.0, owned(&["hk", "direct"]));
    machine.refresh(TITLE).await;
    assert_eq!(machine.pick().await.0, owned(&["hk", "jp", "direct"]));
}

/// A configuration that is not in use has a history of its own.
#[tokio::test]
async fn a_configuration_not_in_use_goes_back() {
    let (provider, port) = (Provider::start().await, proxy().await);
    provider.serve(TITLED, &clash(&["hk"], port));
    let machine = Machine::start(&json!({"final": "direct"})).await;
    create(&machine, json!({"url": provider.url}))
        .await
        .unwrap();
    let running = machine.engine.generation();
    assert_eq!(history(&machine, Some(TITLE)).await, [0; 0]);
    let refused = ask(&machine, "config.history", json!({"profile": "none"})).await;
    assert!(refused.is_err());

    provider.serve(TITLED, &clash(&["hk", "jp"], port));
    let named = |more: Value| {
        let mut params = json!({"profile": TITLE});
        for (key, value) in more.as_object().unwrap() {
            params[key] = value.clone();
        }
        params
    };
    ask(&machine, "managed.update", named(json!({})))
        .await
        .unwrap();
    let patch = first_change().to_string();
    let taken = ask(&machine, "config.takeover", named(json!({"patch": patch})))
        .await
        .unwrap();
    let ids = history(&machine, Some(TITLE)).await;
    assert_eq!(ids.len(), 3, "{ids:?}");
    assert_eq!(taken["generation"], ids[2]);
    let own = shown(&machine, TITLE).await;
    assert_eq!(own.generation, ids[2]);
    let entries = ask(&machine, "config.history", named(json!({})))
        .await
        .unwrap();
    assert_eq!(entries[1]["source"], "managed_update");
    assert_eq!(entries[2]["source"], "takeover");
    assert_eq!(entries[2]["changed"], json!(null));
    assert_eq!(entries[2]["changes"]["route_rules_changed"], true);
    // A change based on an older one is refused.
    let stale = named(json!({"patch": "[]", "base_generation": ids[1]}));
    assert!(ask(&machine, "config.write", stale).await.is_err());

    // Following again, with the version before held back.
    let machine = machine.restart().await;
    let back = machine.go_back(named(json!({"generation": ids[0]}))).await;
    assert!(back > ids[2]);
    let view = shown(&machine, TITLE).await;
    assert_eq!(view.file.config, json!({"managed": {"url": provider.url}}));
    assert_eq!(view.config["nodes"].as_array().unwrap().len(), 1);
    let status = ask(&machine, "managed.update", named(json!({})))
        .await
        .unwrap();
    assert_eq!(status["held"], true, "{status}");
    let entries = ask(&machine, "config.history", named(json!({})))
        .await
        .unwrap();
    assert_eq!(entries[3]["restored"], ids[0]);
    assert_eq!(entries[3]["actor"], format!("rollback to {}", ids[0]));
    machine.go_back(named(json!({"generation": ids[2]}))).await;
    assert_eq!(shown(&machine, TITLE).await.file.text, own.file.text);
    assert_eq!(machine.engine.generation(), running);
    assert_eq!(machine.text(), json!({"final": "direct"}).to_string());

    // It keeps them under another name, and in use.
    let kept = history(&machine, Some(TITLE)).await;
    let rename = json!({"name": TITLE, "new_name": "work"});
    ask(&machine, "profile.rename", rename).await.unwrap();
    assert_eq!(history(&machine, Some("work")).await, kept);
    ask(&machine, "profile.switch", json!({"name": "work"}))
        .await
        .unwrap();
    assert!(machine.engine.generation() > *kept.last().unwrap());
    assert_eq!(history(&machine, Some("work")).await, kept);

    // A generation of the one in use before goes back there.
    let switched = machine.engine.generation();
    machine.go_back(json!({"generation": running})).await;
    assert_eq!(
        machine.engine.config_view().file.profile.as_deref(),
        Some("默认")
    );
    assert_eq!(machine.text(), json!({"final": "direct"}).to_string());
    machine.go_back(json!({"generation": switched})).await;
    assert_eq!(machine.pick().await.0, owned(&["hk", "jp", "direct"]));

    // Another one of the name starts anew.
    machine.go_back(json!({"generation": running})).await;
    ask(&machine, "profile.delete", json!({"name": "work"}))
        .await
        .unwrap();
    let again = json!({"name": "work", "config": "{\"final\": \"direct\"}"});
    create(&machine, again).await.unwrap();
    assert_eq!(history(&machine, Some("work")).await, [0; 0]);
    let back = json!({"generation": switched});
    assert!(ask(&machine, "config.rollback", back).await.is_err());
}

/// Makes what `dir` has of downloads look checked `ago` before now.
fn age(dir: &TempDir, ago: Duration) {
    let now = std::time::SystemTime::now();
    let at = now.duration_since(std::time::UNIX_EPOCH).unwrap() - ago;
    let cache = Machine::options(dir).cache_dir;
    for kind in ["managed", "subscriptions"] {
        for file in std::fs::read_dir(cache.join(kind)).into_iter().flatten() {
            let path = file.unwrap().path();
            let mut held: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            for key in ["checked_at_ms", "checked_ms"] {
                if held.get(key).is_some() {
                    held[key] = json!(at.as_millis() as u64);
                }
            }
            std::fs::write(&path, held.to_string()).unwrap();
        }
    }
}

/// A download kept from before does not stand in for the one that a
/// subscription added again is for.
#[tokio::test]
async fn a_subscription_added_again_is_asked_at_once() {
    let (list, port) = (Provider::start().await, proxy().await);
    list.serve("", &format!("http://127.0.0.1:{port}#old"));
    let machine = Machine::start(&json!({"final": "direct"})).await;
    let add = json!([{"op": "upsert", "section": "subscriptions", "name": "list", "value":
        {"name": "list", "type": "remote", "url": list.url, "download_detour": "direct"}}]);
    let remove = json!([{"op": "remove", "section": "subscriptions", "name": "list"}]);
    let write = async |patch: &Value| {
        let write = json!({"patch": patch.to_string()});
        ask(&machine, "config.write", write).await.unwrap();
    };
    write(&add).await;
    write(&remove).await;
    age(&machine.dir, Duration::from_secs(540));
    list.serve(
        "",
        &format!("http://127.0.0.1:{port}#new\nhttp://127.0.0.1:{port}#more"),
    );
    let asked = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    write(&add).await;
    for _ in 0..500 {
        let found = ask(&machine, "subscription.list", json!({})).await.unwrap();
        if found[0]["checked_ms"].as_u64() >= Some(asked) && found[0]["nodes"] == 2 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("not asked again");
}

/// What a configuration that is not in use follows and subscribes to is
/// asked again when it is due, and only then; what runs notices nothing,
/// also when it cannot be had.
#[tokio::test]
async fn configurations_not_in_use_are_updated_when_due() {
    let (whole, list, port) = (
        Provider::start().await,
        Provider::start().await,
        proxy().await,
    );
    let nodes = |names: &[&str]| -> String {
        let line = |name: &&str| format!("http://127.0.0.1:{port}#{name}\n");
        names.iter().map(line).collect()
    };
    whole.serve(TITLED, &clash(&["hk"], port));
    list.serve("Profile-Title: list\r\n", &nodes(&["a"]));
    let machine = Machine::start(&json!({"final": "direct"})).await;
    for url in [&whole.url, &list.url] {
        create(&machine, json!({"url": url})).await.unwrap();
    }
    let sizes = async || {
        let whole = shown(&machine, TITLE).await.config["nodes"].clone();
        let list = shown(&machine, "list").await.subscriptions;
        (whole.as_array().unwrap().len(), list["list"].len())
    };
    // A change to any of them has them looked at.
    let touch = async || {
        let config = json!({"name": "touched", "config": "{\"final\": \"direct\"}"});
        create(&machine, config).await.unwrap();
        ask(&machine, "profile.delete", json!({"name": "touched"}))
            .await
            .unwrap();
    };
    let until = async |wanted: (usize, usize)| {
        let arrived = async {
            while sizes().await != wanted {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        let limit = Duration::from_secs(20);
        tokio::time::timeout(limit, arrived).await.unwrap();
    };
    whole.serve(TITLED, &clash(&["hk", "jp"], port));
    list.serve("Profile-Title: list\r\n", &nodes(&["a", "b", "c"]));
    touch().await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(sizes().await, (1, 1), "asked before it was due");

    let (generation, text) = (machine.engine.generation(), machine.text());
    age(&machine.dir, Duration::from_secs(2 * 86_400));
    touch().await;
    until((2, 3)).await;

    // What cannot be had stays as it was, and says so where it belongs.
    whole.fail();
    list.fail();
    age(&machine.dir, Duration::from_secs(2 * 86_400));
    touch().await;
    let named = json!({"profile": TITLE});
    let failed = async {
        loop {
            let status = ask(&machine, "managed.status", named.clone()).await;
            let of = json!({"profile": "list"});
            let list = ask(&machine, "subscription.list", of).await.unwrap();
            if !status.unwrap()["failure"].is_null() && !list[0]["error"].is_null() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), failed)
        .await
        .unwrap();
    assert_eq!(sizes().await, (2, 3));
    assert_eq!(
        (machine.engine.generation(), machine.text()),
        (generation, text)
    );
    let attention = ask(&machine, "attention.list", json!({})).await.unwrap();
    assert_eq!(attention, json!([]));
}

/// One whose time has passed is used as it is and asked again behind that.
#[tokio::test]
async fn a_switch_uses_what_is_there_and_updates_it_then() {
    let (provider, port) = (Provider::start().await, proxy().await);
    provider.serve(TITLED, &clash(&["hk"], port));
    let machine = Machine::start(&json!({"final": "direct"})).await;
    create(&machine, json!({"url": provider.url}))
        .await
        .unwrap();
    age(&machine.dir, Duration::from_secs(2 * 86_400));
    provider.serve(TITLED, &clash(&["hk", "jp"], port));
    let gate = provider.hold();
    ask(&machine, "profile.switch", json!({"name": TITLE}))
        .await
        .unwrap();
    assert_eq!(machine.pick().await.0, owned(&["hk", "direct"]));
    machine.connect().await;
    drop(gate);
    let arrived = async {
        while machine.pick().await.0 != owned(&["hk", "jp", "direct"]) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), arrived)
        .await
        .unwrap();
}

/// Going back in the first use and taking another subscription leaves one
/// configuration, and none a person made or changed is ever taken for it.
#[tokio::test]
async fn another_choice_in_the_first_use_replaces_the_earlier_one() {
    let (provider, port) = (Provider::start().await, proxy().await);
    let (hub, dir) = (Hub::new(), tempfile::tempdir().unwrap());
    let file = Machine::file(&dir);
    let offline = async |method: &str, params: Value| {
        let options = Machine::options(&dir);
        let (state, cache) = (&options.state_dir, &options.cache_dir);
        let registry = Machine::registry(&hub);
        rivulet_engine::offline_request(&file, state, cache, &registry, method, params).await
    };
    let names = |list: Value| -> Vec<(String, bool)> {
        let rows = list.as_array().unwrap().iter();
        rows.map(|row| {
            let name = row["name"].as_str().unwrap().to_owned();
            (name, row["current"] == true)
        })
        .collect()
    };
    let first = |more: Value| {
        let mut params = json!({"select": true, "first_use": true});
        for (key, value) in more.as_object().unwrap() {
            params[key] = value.clone();
        }
        params
    };
    let direct = |note: &str| format!("{{\"final\": \"direct\"}} // {note}");
    let row = |name: &str, current| (name.to_owned(), current);

    // The same address again keeps its name; so does a text.
    provider.serve(TITLED, &clash(&["hk"], port));
    let kept = json!({"name": TITLE, "existing": true});
    for expected in [json!({"name": TITLE}), kept.clone()] {
        let made = offline("profile.create", first(json!({"url": provider.url})));
        assert_eq!(made.await.unwrap(), expected);
        let list = offline("profile.list", json!({})).await.unwrap();
        assert_eq!(names(list), [row(TITLE, true)]);
    }
    let made = first(json!({"name": "mine", "config": direct("one")}));
    let made = offline("profile.create", made).await.unwrap();
    assert_eq!(made, json!({"name": "mine"}));
    let list = offline("profile.list", json!({})).await.unwrap();
    assert_eq!(names(list), [row("mine", true)]);

    // One that cannot be made leaves the earlier one.
    let bad = first(json!({"name": "mine", "config": "{"}));
    assert!(offline("profile.create", bad).await.is_err());
    let list = offline("profile.list", json!({})).await.unwrap();
    assert_eq!(names(list), [row("mine", true)]);

    // The same while the kernel runs. What a person made stays, and what
    // the first use made once a person changed it.
    let machine = Machine::run(hub.clone(), dir).await;
    let other = json!({"name": "other", "config": direct("theirs")});
    create(&machine, other).await.unwrap();
    let url = first(json!({"url": provider.url}));
    let made = ask(&machine, "profile.create", url.clone()).await.unwrap();
    assert_eq!(made, json!({"name": TITLE}));
    let list = ask(&machine, "profile.list", json!({})).await.unwrap();
    assert_eq!(names(list), [row("other", false), row(TITLE, true)]);
    let made = ask(&machine, "profile.create", url.clone()).await.unwrap();
    assert_eq!(made, kept);
    assert_eq!(machine.pick().await.0, owned(&["hk", "direct"]));
    let patch = json!({"patch": first_change().to_string()});
    ask(&machine, "config.takeover", patch).await.unwrap();
    let made = ask(&machine, "profile.create", url).await.unwrap();
    assert_eq!(made, kept);
    let text = first(json!({"name": "text", "config": direct("three")}));
    ask(&machine, "profile.create", text).await.unwrap();
    let list = ask(&machine, "profile.list", json!({})).await.unwrap();
    assert_eq!(
        names(list),
        [row("other", false), row("text", true), row(TITLE, false)]
    );

    // So does one a person gave a name, with what it holds unchanged.
    let rename = json!({"name": "text", "new_name": "home"});
    ask(&machine, "profile.rename", rename).await.unwrap();
    let made = first(json!({"name": "home", "config": direct("two")}));
    let made = ask(&machine, "profile.create", made).await.unwrap();
    assert_eq!(made, json!({"name": "home 2"}));
    let list = ask(&machine, "profile.list", json!({})).await.unwrap();
    assert_eq!(names(list).len(), 4);
}

/// Someone who adds an address again wants what is there now, not a second
/// one: also when the rules are their own since, while another one is in use,
/// and while nothing runs.
#[tokio::test]
async fn an_address_that_is_there_already_is_updated() {
    let (provider, port) = (Provider::start().await, proxy().await);
    provider.serve(TITLED, &clash(&["hk"], port));
    let machine = Machine::start(&json!({"final": "direct"})).await;
    let add = json!({"url": provider.url, "select": true});
    let kept = json!({"name": TITLE, "existing": true});
    ask(&machine, "profile.create", add.clone()).await.unwrap();
    let patch = json!({"patch": first_change().to_string()});
    ask(&machine, "config.takeover", patch).await.unwrap();

    provider.serve(TITLED, &clash(&["hk", "jp"], port));
    let made = ask(&machine, "profile.create", add.clone()).await.unwrap();
    assert_eq!(made, kept);
    assert_eq!(machine.pick().await.0, owned(&["hk", "jp", "direct"]));

    create(
        &machine,
        json!({"name": "other", "config": "{\"final\": \"direct\"}", "select": true}),
    )
    .await
    .unwrap();
    provider.serve(TITLED, &clash(&["sg"], port));
    let made = ask(&machine, "profile.create", add.clone()).await.unwrap();
    assert_eq!(made, kept);
    assert_eq!(machine.pick().await.0, owned(&["sg", "direct"]));
    let rules = machine.engine.config_view().file.config["rules"].clone();
    assert_eq!(rules[0]["domain"], "mine.example");

    // One that cannot be reached is said to be so, and stays as it is.
    provider.fail();
    let error = ask(&machine, "profile.create", add.clone())
        .await
        .unwrap_err();
    assert_eq!(error.reason_code, Some(ReasonCode::DownloadServerError));
    assert_eq!(machine.pick().await.0, owned(&["sg", "direct"]));

    // As another client it may be something else, and a copy is one.
    provider.serve(TITLED, &clash(&["hk"], port));
    let other = json!({"url": provider.url, "user_agent": "clash"});
    let made = ask(&machine, "profile.create", other).await.unwrap();
    assert_eq!(made, json!({"name": format!("{TITLE} 2")}));
    let copy = json!({"name": "copy", "from": TITLE});
    let made = ask(&machine, "profile.create", copy).await.unwrap();
    assert_eq!(made, json!({"name": "copy"}));
}

/// What an app does before its VPN was ever on, and between two times it is.
#[tokio::test]
async fn configurations_are_added_and_changed_while_nothing_runs() {
    let (provider, port) = (Provider::start().await, proxy().await);
    provider.serve(TITLED, &clash(&["hk", "jp"], port));
    let (hub, dir) = (Hub::new(), tempfile::tempdir().unwrap());
    let ask = async |dir: &TempDir, method: &str, params: Value| {
        let options = Machine::options(dir);
        let file = Machine::file(dir);
        let (state, cache) = (&options.state_dir, &options.cache_dir);
        let registry = Machine::registry(&hub);
        rivulet_engine::offline_request(&file, state, cache, &registry, method, params).await
    };
    let shown = async |dir: &TempDir, params: Value| -> Value {
        let page = ask(dir, "config.get", params).await.unwrap();
        serde_json::from_str(page["text"].as_str().unwrap()).unwrap()
    };
    let none = ask(&dir, "profile.list", json!({})).await.unwrap();
    assert_eq!(none, json!([]));
    let made = ask(&dir, "profile.create", json!({"url": provider.url}))
        .await
        .unwrap();
    assert_eq!(made, json!({"name": TITLE}));
    // It is the only one, though the startup file has something now.
    assert!(Machine::file(&dir).exists());
    let list = ask(&dir, "profile.list", json!({})).await.unwrap();
    assert_eq!(list.as_array().unwrap().len(), 1, "{list}");
    assert_eq!(list[0]["name"], TITLE);
    assert_eq!(list[0]["current"], true);
    assert_eq!(list[0]["source"], provider.url);

    // The address again, then the first change of its rules, and back.
    let again = ask(&dir, "profile.create", json!({"url": provider.url}));
    let kept = json!({"name": TITLE, "existing": true});
    assert_eq!(again.await.unwrap(), kept);
    let rule = json!({"patch": first_change().to_string()});
    let mut plan = rule.clone();
    plan["target"] = json!("takeover");
    let plan = ask(&dir, "config.plan", plan).await.unwrap();
    assert_eq!(
        plan["takeover"],
        json!({"subscription": TITLE, "fixed_nodes": 0})
    );
    let source = async || {
        let list = ask(&dir, "profile.list", json!({})).await.unwrap();
        (list[0]["source"].clone(), list[0]["provider"].clone())
    };
    let (whole, own) = (
        (json!(provider.url), Value::Null),
        (Value::Null, json!(provider.url)),
    );
    let removed = json!([{"op": "remove_rule", "section": "rules", "rule": 0}]);
    for (method, params) in [
        ("config.hand_back", json!({})),
        ("config.write", json!({"patch": removed.to_string()})),
    ] {
        ask(&dir, "config.takeover", rule.clone()).await.unwrap();
        assert_eq!(source().await, own);
        ask(&dir, method, params).await.unwrap();
        assert_eq!(source().await, whole, "{method}");
    }
    ask(&dir, "config.takeover", rule).await.unwrap();
    let own = shown(&dir, json!({})).await;
    assert_eq!(own["config"]["rules"][0]["domain"], "mine.example");
    let text = own["file"]["text"].as_str().unwrap();
    assert!(
        text.starts_with("{\n  \"nodes\"") || text.starts_with("{\n  \"groups\""),
        "{text}"
    );
    assert!(!text.contains(": []"), "{text}");
    assert!(text.lines().all(|line| line.len() < 120), "{text}");
    let node = |name: &str| json!({"name": name, "protocol": "http"});
    assert_eq!(own["subscriptions"][TITLE], json!([node("hk"), node("jp")]));
    let status = ask(&dir, "managed.status", json!({})).await.unwrap();
    assert_eq!(status, Value::Null);
    provider.serve(TITLED, &clash(&["hk", "jp", "sg"], port));
    let update = json!({"name": TITLE});
    let status = ask(&dir, "subscription.update", update).await.unwrap();
    assert_eq!(status["nodes"], 3, "{status}");
    let history = ask(&dir, "config.history", json!({})).await.unwrap();
    assert_eq!(history.as_array().unwrap().len(), 6, "{history}");
    let first = json!({"generation": history[0]["generation"]});
    let old = shown(&dir, first.clone()).await;
    assert_eq!(old["config"]["managed"]["url"], provider.url);
    ask(&dir, "config.rollback", first).await.unwrap();
    let status = ask(&dir, "managed.update", json!({})).await.unwrap();
    assert_eq!(status["failure"], Value::Null, "{status}");
    let nodes = shown(&dir, json!({})).await["config"]["nodes"].clone();
    assert_eq!(nodes.as_array().unwrap().len(), 3);
    // What needs the engine says so.
    assert!(ask(&dir, "stats.get", json!({})).await.is_err());

    // A node is picked for the next start; until then the default is.
    let picked = async |dir: &TempDir| {
        let state = ask(dir, "state.get", json!({})).await.unwrap();
        assert_eq!(state["mode"], "rule");
        assert_eq!(
            state["groups"]["pick"]["members"],
            json!(["hk", "jp", "sg", "direct"])
        );
        state["selectors"]["pick"].clone()
    };
    assert_eq!(picked(&dir).await, "hk");
    for (group, member) in [("pick", "none"), ("hk", "jp"), ("none", "hk")] {
        let wrong = json!({"group": group, "member": member});
        let error = ask(&dir, "selector.select", wrong).await.unwrap_err();
        assert!(error.message.contains(&format!("'{group}'")), "{error:?}");
    }
    let pick = json!({"group": "pick", "member": "sg"});
    ask(&dir, "selector.select", pick).await.unwrap();
    assert_eq!(picked(&dir).await, "sg");

    // The engine goes on from there, without a download.
    provider.fail();
    let machine = Machine::run(hub.clone(), dir).await;
    assert_eq!(
        machine.pick().await,
        (owned(&["hk", "jp", "sg", "direct"]), "sg".into())
    );
    let list = self::ask(&machine, "profile.list", json!({}))
        .await
        .unwrap();
    assert_eq!(list.as_array().unwrap().len(), 1, "{list}");
    machine.connect().await;
    machine.take_over(&first_change()).await;
    let running = machine.engine.generation();
    let last = *self::history(&machine, Some(TITLE)).await.last().unwrap();
    assert_eq!(running, last);
    machine.engine.shutdown();
    let dir = machine.dir;
    let more = json!([{"op": "insert_rule", "section": "rules",
        "value": {"domain": "more.example", "to": "direct"}}]);
    let more = json!({"patch": more.to_string()});
    let written = ask(&dir, "config.write", more).await.unwrap();
    assert!(written["generation"].as_u64().unwrap() > running);
    let machine = Machine::run(hub.clone(), dir).await;
    let config = machine.engine.config_view().config;
    assert_eq!(config["rules"].as_array().unwrap().len(), 3);
    assert!(machine.engine.generation() > written["generation"].as_u64().unwrap());
    machine.go_back(json!({"generation": running})).await;
    let config = machine.engine.config_view().config;
    assert_eq!(config["rules"].as_array().unwrap().len(), 2);
}

/// What the preview of a first configuration downloaded is what it starts
/// with: providers count the times they are asked.
#[tokio::test]
async fn the_first_start_uses_what_the_preview_downloaded() {
    let (provider, port) = (Provider::start().await, proxy().await);
    let nodes = format!("http://127.0.0.1:{port}#hk\nhttp://127.0.0.1:{port}#jp\n");
    for body in [clash(&["hk", "jp"], port), nodes] {
        provider.serve(TITLED, &body);
        let (hub, dir) = (Hub::new(), tempfile::tempdir().unwrap());
        let registry = Machine::registry(&hub);
        let input = json!({"url": provider.url});
        let first =
            rivulet_engine::first_profile(serde_json::from_value(input).unwrap(), registry.clone());
        let (first, download) = first.await.unwrap();
        provider.fail();
        let options = Machine::options(&dir);
        let keep = async || {
            let (state, cache) = (&options.state_dir, &options.cache_dir);
            let (file, download) = (Machine::file(&dir), download.as_deref().unwrap());
            rivulet_engine::keep_download(&file, state, cache, &registry, download).await
        };
        // It is not another configuration's.
        std::fs::write(Machine::file(&dir), "{\"final\": \"direct\"}").unwrap();
        assert!(!keep().await.unwrap());
        std::fs::write(Machine::file(&dir), &first.config_text).unwrap();
        assert!(keep().await.unwrap());
        let machine = Machine::run(hub, dir).await;
        let list = ask(&machine, "subscription.list", json!({}));
        let nodes = match list.await.unwrap().get(0) {
            Some(subscription) => subscription["nodes"].clone(),
            None => json!(
                [machine.node("hk"), machine.node("jp")]
                    .iter()
                    .flatten()
                    .count()
            ),
        };
        assert_eq!(nodes, 2);
    }
}

/// Renaming, switching and deleting without an engine leaves what one that
/// runs leaves: the next one uses the right file and knows its history.
#[tokio::test]
async fn configurations_are_renamed_switched_and_deleted_while_nothing_runs() {
    let machine = Machine::start(&json!({"final": "direct"})).await;
    let work = json!({"name": "work", "config": "{\"final\": \"direct\"}", "select": true});
    create(&machine, work).await.unwrap();
    let change = |domain: &str| {
        let rule = json!([{"op": "insert_rule", "section": "rules",
            "value": {"domain": domain, "to": "direct"}}]);
        json!({"patch": rule.to_string()})
    };
    ask(&machine, "config.write", change("one.example"))
        .await
        .unwrap();
    let versions = history(&machine, Some("work")).await;
    let running = machine.engine.generation();
    machine.engine.shutdown();
    let Machine { hub, dir, .. } = machine;
    let ask = async |method: &str, params: Value| {
        let options = Machine::options(&dir);
        let (state, cache) = (&options.state_dir, &options.cache_dir);
        let registry = Machine::registry(&hub);
        let file = Machine::file(&dir);
        rivulet_engine::offline_request(&file, state, cache, &registry, method, params).await
    };
    let names = async || -> Vec<(String, bool)> {
        let list = ask("profile.list", json!({})).await.unwrap();
        let rows = list.as_array().unwrap().iter();
        rows.map(|p| {
            let name = p["name"].as_str().unwrap().to_owned();
            (name, p["current"] == true)
        })
        .collect()
    };

    let rename = |name: &str, to: &str| json!({"name": name, "new_name": to});
    let taken = rename("work", "默认");
    assert!(ask("profile.rename", taken).await.is_err());
    ask("profile.rename", rename("work", "office"))
        .await
        .unwrap();
    assert_eq!(
        names().await,
        [("默认".into(), false), ("office".into(), true)]
    );
    let kept = ask("config.history", json!({})).await.unwrap();
    assert_eq!(kept.as_array().unwrap().len(), versions.len());
    assert_eq!(kept[0]["profile"], "office");

    // The one in use stays; one that cannot be used is not chosen.
    let office = json!({"name": "office"});
    assert!(ask("profile.delete", office.clone()).await.is_err());
    let broken = dir.path().join("profiles/broken.jsonc");
    std::fs::write(&broken, "{\"final\": \"nowhere\"}").unwrap();
    let broken = json!({"name": "broken"});
    assert!(ask("profile.switch", broken.clone()).await.is_err());
    ask("profile.delete", broken).await.unwrap();
    ask("profile.create", json!({"name": "spare", "from": "office"}))
        .await
        .unwrap();
    let spare = json!({"name": "spare"});
    ask("profile.switch", spare.clone()).await.unwrap();
    ask("config.write", change("two.example")).await.unwrap();
    ask("profile.switch", office).await.unwrap();
    ask("profile.delete", spare).await.unwrap();
    let again = json!({"name": "spare", "config": "{\"final\": \"direct\"}"});
    ask("profile.create", again).await.unwrap();
    let query = json!({"profile": "spare"});
    assert_eq!(ask("config.history", query).await.unwrap(), json!([]));

    let machine = Machine::run(hub.clone(), dir).await;
    let file = machine.engine.config_view().file;
    assert_eq!(file.profile.as_deref(), Some("office"));
    // A generation of before is of the configuration under its new name.
    machine.go_back(json!({"generation": versions[0]})).await;
    let view = machine.engine.config_view();
    assert_eq!(view.file.profile.as_deref(), Some("office"));
    assert_eq!(view.config["rules"], Value::Null);
    machine.go_back(json!({"generation": running})).await;
    let view = machine.engine.config_view();
    assert_eq!(view.config["rules"][0]["domain"], "one.example");
}

/// The file the engine is started with keeps its place, but can be called
/// something: everything that names a configuration uses that name.
#[tokio::test]
async fn the_startup_configuration_can_have_a_name() {
    let machine = Machine::start(&json!({"final": "direct"})).await;
    let rename = |name: &str, to: &str| json!({"name": name, "new_name": to});
    let rows = async |machine: &Machine| -> Vec<(String, bool, bool)> {
        let list = ask(machine, "profile.list", json!({})).await.unwrap();
        let rows = list.as_array().unwrap().iter();
        rows.map(|p| {
            let name = p["name"].as_str().unwrap().to_owned();
            (name, p["current"] == true, p["startup"] == true)
        })
        .collect()
    };
    let row = |name: &str, current, startup| (name.to_owned(), current, startup);
    assert_eq!(rows(&machine).await, [row("默认", true, true)]);
    let versions = history(&machine, Some("默认")).await;
    let running = machine.engine.generation();

    let work = json!({"name": "work", "config": "{\"final\": \"direct\"}"});
    create(&machine, work).await.unwrap();
    for name in ["work", "默认", "a/b", ""] {
        let refused = ask(&machine, "profile.rename", rename("默认", name)).await;
        assert!(refused.is_err(), "{name}: {refused:?}");
    }
    ask(&machine, "profile.rename", rename("默认", TITLE))
        .await
        .unwrap();
    let named = [row(TITLE, true, true), row("work", false, false)];
    assert_eq!(rows(&machine).await, named);
    assert_eq!(history(&machine, Some(TITLE)).await, versions);
    let view = machine.engine.config_view();
    assert_eq!(view.file.profile.as_deref(), Some(TITLE));
    let info = ask(&machine, "daemon.info", json!({})).await.unwrap();
    assert_eq!(info["profile"]["name"], TITLE);
    // Its old name is nobody's: not its own any more, and kept from others.
    let old = json!({"name": "默认"});
    assert!(ask(&machine, "profile.read", old).await.is_err());
    let other = json!({"name": "默认", "config": "{\"final\": \"direct\"}"});
    assert!(create(&machine, other).await.is_err());
    let same = json!({"name": TITLE, "config": "{\"final\": \"direct\"}"});
    assert!(create(&machine, same).await.is_err());

    // It goes on after a restart, also as the one switched back to.
    for name in ["work", TITLE] {
        ask(&machine, "profile.switch", json!({"name": name}))
            .await
            .unwrap();
        let refused = ask(&machine, "profile.delete", json!({"name": name})).await;
        assert!(refused.is_err());
    }
    machine.go_back(json!({"generation": running})).await;
    assert_eq!(rows(&machine).await, named);
    let machine = machine.restart().await;
    assert_eq!(rows(&machine).await, named);
    ask(&machine, "profile.rename", rename(TITLE, "home"))
        .await
        .unwrap();

    // Whatever becomes of the name, the same file is started.
    let names = machine.dir.path().join("profiles");
    let beside = |what: &str| {
        std::fs::read_dir(&names).unwrap().find_map(|entry| {
            let path = entry.unwrap().path();
            let file = path.file_name().unwrap().to_str().unwrap();
            file.starts_with(what).then_some(path)
        })
    };
    let kept = beside(".name-").expect("the name is kept beside the file");
    // The app reads both without the kernel, unlike the configurations.
    #[cfg(unix)]
    for (what, open) in [(".name-", 0o644), (".current-", 0o644), ("work", 0o600)] {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(beside(what).unwrap())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, open, "{what}");
    }
    for broken in [&b"\xff\xfe"[..], b"a/b", b""] {
        std::fs::write(&kept, broken).unwrap();
        let file = Machine::file(&machine.dir);
        assert_eq!(rivulet_engine::selected_config_file(&file).unwrap(), file);
        assert_eq!(rivulet_engine::profile_names(&file).unwrap()[0], "默认");
    }
    std::fs::remove_file(&kept).unwrap();
    let machine = machine.restart().await;
    let unnamed = [row("默认", true, true), row("work", false, false)];
    assert_eq!(rows(&machine).await, unnamed);
    // A selection that no longer works would have been dropped.
    assert!(beside(".current-").is_some());

    // And without an engine, there and back.
    machine.engine.shutdown();
    let Machine { hub, dir, .. } = machine;
    let offline = async |method: &str, params: Value| {
        let options = Machine::options(&dir);
        let (state, cache) = (&options.state_dir, &options.cache_dir);
        let (registry, file) = (Machine::registry(&hub), Machine::file(&dir));
        rivulet_engine::offline_request(&file, state, cache, &registry, method, params).await
    };
    offline("profile.rename", rename("默认", "home"))
        .await
        .unwrap();
    let list = offline("profile.list", json!({})).await.unwrap();
    assert_eq!(list[0]["name"], "home");
    assert_eq!(list[0]["startup"], true);
    assert_eq!(list[1].get("startup"), None);
    let history = json!({"profile": "home"});
    let history = offline("config.history", history).await.unwrap();
    assert!(!history.as_array().unwrap().is_empty());
    offline("profile.rename", rename("home", "默认"))
        .await
        .unwrap();
    let machine = Machine::run(hub.clone(), dir).await;
    assert_eq!(rows(&machine).await, unnamed);
}

/// Endpoints belong to this device: a provider's configuration has them too,
/// and they run on as they were.
#[tokio::test]
async fn a_configuration_from_an_address_keeps_this_devices_endpoints() {
    let (provider, port) = (Provider::start().await, proxy().await);
    let endpoint = json!({"type": "fake", "name": "home", "listen": "E1", "label": "home"});
    let latency = json!({"url": "http://latency.example/", "timeout": "4s"});
    let machine = Machine::start(&json!({
        "nodes": [{"type": "fake", "name": "mine", "label": "mine"}],
        "endpoints": [endpoint],
        "latency_test": latency,
        "rules": [{"domain": "home.example", "to": "home"}],
        "final": "direct",
    }))
    .await;
    let running = |machine: &Machine| {
        machine.engine.snapshot().instance_id(&ComponentId {
            kind: ComponentKind::Endpoint,
            tag: Tag::new("home").unwrap(),
        })
    };
    let before = running(&machine);
    assert!(before.is_some());

    provider.serve(TITLED, &clash(&["hk"], port));
    let url = json!({"url": provider.url, "select": true});
    create(&machine, url).await.unwrap();
    assert_eq!(running(&machine), before);
    let view = machine.engine.config_view();
    let own = json!({"managed": {"url": provider.url}, "endpoints": [endpoint],
        "latency_test": latency});
    assert_eq!(view.file.config, own);
    assert_eq!(view.config["endpoints"], json!([endpoint]));
    machine.connect().await;
    // They stay when the provider sends something new.
    provider.serve(TITLED, &clash(&["hk", "jp"], port));
    assert!(machine.update().await.failure.is_none());
    assert_eq!(running(&machine), before);

    // So with an address that has nodes only, whose name gives way.
    let nodes = format!("http://127.0.0.1:{port}#hk\nhttp://127.0.0.1:{port}#home\n");
    provider.serve("Profile-Title: home\r\n", &nodes);
    let of = |what: &str| json!({"url": format!("{}&{what}", provider.url), "select": true});
    create(&machine, of("nodes")).await.unwrap();
    let config = machine.engine.config_view().file.config;
    assert_eq!(config["endpoints"], json!([endpoint]));
    assert_eq!(config["latency_test"], latency);
    assert_eq!(config["subscriptions"][0]["name"], "home 2");
    assert_eq!(config["final"], "节点选择");
    assert_eq!(running(&machine), before);
    machine.connect().await;

    // Of two with the same name neither could be left out.
    provider.serve(TITLED, &clash(&["home"], port));
    let names = || rivulet_engine::profile_names(&Machine::file(&machine.dir)).unwrap();
    let there = names();
    let refused = ask(&machine, "profile.create", of("both"))
        .await
        .unwrap_err();
    assert_eq!(refused.reason_code, Some(ReasonCode::ImportNameTaken));
    assert_eq!(names(), there);

    // One that brings its own endpoints is what it says.
    let whole = json!({"endpoints": [{"type": "fake", "name": "theirs", "listen": "E2",
        "label": "theirs"}], "final": "theirs"})
    .to_string();
    provider.serve(TITLED, &whole);
    let name = create(&machine, of("whole")).await;
    let text = ask(&machine, "profile.read", json!({"name": name.unwrap()}));
    assert_eq!(text.await.unwrap(), json!(whole));
}

/// The generations retained, or the versions of a configuration.
async fn history(machine: &Machine, profile: Option<&str>) -> Vec<u64> {
    let list = ask(machine, "config.history", json!({"profile": profile}))
        .await
        .unwrap();
    let entries = list.as_array().unwrap().iter();
    entries.map(|e| e["generation"].as_u64().unwrap()).collect()
}

/// How often to ask is what the configuration says, else what the provider
/// said last, else the default.
#[tokio::test]
async fn a_provider_says_how_often_it_is_asked() {
    const HOUR: u64 = 3_600_000;
    let (provider, port) = (Provider::start().await, proxy().await);
    let body = clash(&["hk"], port);
    provider.serve("", &body);
    let mut machine = Machine::following(&provider).await;
    let interval = async |machine: &Machine| machine.update().await.update_interval_ms.unwrap();
    assert_eq!(interval(&machine).await, 12 * HOUR);
    provider.serve("Profile-Update-Interval: 6\r\n", &body);
    assert_eq!(interval(&machine).await, 6 * HOUR);
    provider.fail();
    machine = machine.restart().await;
    assert_eq!(interval(&machine).await, 6 * HOUR);
    provider.serve("Profile-Update-Interval: 0\r\n", &body);
    assert_eq!(interval(&machine).await, 12 * HOUR);
    provider.serve("", &format!("#profile-update-interval: 48\n{body}"));
    assert_eq!(interval(&machine).await, 48 * HOUR);

    // Known from the first download on, also of nodes alone.
    let feed = async |machine: &Machine| {
        let query = Request::SubscriptionList(ProfileQuery::default());
        let Reply::SubscriptionList(list) = machine.call(query).await else {
            panic!("subscription.list")
        };
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        let left = list[0].next_update_ms.unwrap() - now.unwrap().as_millis() as u64;
        let interval = list[0].update_interval_ms.unwrap();
        // Up to a tenth sooner or later.
        assert!(
            (interval * 8 / 10..=interval * 12 / 10).contains(&left),
            "{left}"
        );
        interval
    };
    let nodes = format!("http://127.0.0.1:{port}#hk\n");
    let alone = Provider::start().await;
    alone.serve("Profile-Update-Interval: 2\r\n", &nodes);
    let url = json!({"url": alone.url, "select": true});
    create(&machine, url).await.unwrap();
    assert_eq!(feed(&machine).await, 2 * HOUR);
    alone.serve("", &nodes);
    machine.refresh("127.0.0.1").await;
    assert_eq!(feed(&machine).await, 24 * HOUR);

    // The user's own stays, whatever the provider says.
    provider.serve("Profile-Update-Interval: 6\r\n", &body);
    let own = json!({"managed": {"url": provider.url, "download_detour": "direct",
        "update_interval": "3h"}});
    assert_eq!(interval(&Machine::start(&own).await).await, 3 * HOUR);
}

/// The provider a configuration follows tells of its expiry and its traffic
/// as a subscription's does, whether or not the content changed.
#[tokio::test]
async fn a_followed_provider_tells_of_its_expiry_and_traffic() {
    const DAY: u64 = 24 * 3600;
    let (provider, port) = (Provider::start().await, proxy().await);
    let body = clash(&["hk"], port);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let says = |used: u64, expire: u64| {
        let info =
            format!("Subscription-Userinfo: download={used}; total=100; expire={expire}\r\n");
        provider.serve(&info, &body);
    };
    let held = async |machine: &Machine| -> Vec<(String, Value)> {
        let list = ask(machine, "attention.list", json!({})).await.unwrap();
        let items = list.as_array().unwrap().iter();
        items
            .map(|i| (i["key"].as_str().unwrap().into(), i["data"].clone()))
            .collect()
    };
    says(10, now + 30 * DAY);
    let mut machine = Machine::following(&provider).await;
    assert!(held(&machine).await.is_empty());

    // The same content.
    says(95, now + 2 * DAY);
    let status = machine.update().await;
    assert_eq!(status.name.as_deref(), Some("127.0.0.1"));
    assert_eq!(status.expiring_ms, Some(3 * DAY * 1000));
    let soon = json!({"subscription": "127.0.0.1", "expire_ms": (now + 2 * DAY) * 1000,
        "managed": true});
    let low = json!({"subscription": "127.0.0.1", "used_bytes": 95, "total_bytes": 100,
        "managed": true});
    let mut items = held(&machine).await;
    items.sort_by(|a, b| a.0.cmp(&b.0));
    let expected = [
        ("subscription_expiring:127.0.0.1".to_owned(), soon),
        ("subscription_quota_low:127.0.0.1".to_owned(), low),
    ];
    assert_eq!(items, expected);
    let told = ask(&machine, "conclusions.list", json!({})).await.unwrap();
    let told = told.as_array().unwrap().iter();
    let mut told = told.filter(|c| c["kind"] == "subscription_expiring");
    let args = &told.next().unwrap()["args"];
    assert_eq!(args["managed"], "true");

    // New content, and still so after a restart without the provider.
    provider.serve(
        &format!("Subscription-Userinfo: expire={}\r\n", now - DAY),
        &clash(&["hk", "jp"], port),
    );
    machine.update().await;
    let keys = async |machine: &Machine| -> Vec<String> {
        held(machine)
            .await
            .into_iter()
            .map(|(key, _)| key)
            .collect()
    };
    assert_eq!(keys(&machine).await, ["subscription_expired:127.0.0.1"]);
    provider.fail();
    machine = machine.restart().await;
    let expired = "subscription_expired:127.0.0.1".to_owned();
    assert!(keys(&machine).await.contains(&expired));

    // Renewed; and a configuration of the user's own has no such provider.
    says(0, now + 60 * DAY);
    machine.update().await;
    assert!(held(&machine).await.is_empty());
    says(100, now + 60 * DAY);
    machine.update().await;
    assert_eq!(keys(&machine).await, ["subscription_used_up:127.0.0.1"]);
    let own = json!({"name": "own", "config": "{\"final\": \"direct\"}", "select": true});
    create(&machine, own).await.unwrap();
    assert!(held(&machine).await.is_empty());
}

/// Taking its rules over leaves the provider's nodes, so its expiry and its
/// traffic are still told, by the same name, also after a restart.
#[tokio::test]
async fn a_provider_taken_over_still_tells_of_its_expiry_and_traffic() {
    let (provider, port) = (Provider::start().await, proxy().await);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let expire = now + 2 * 24 * 3600;
    let says = |used: u64| {
        let info =
            format!("Subscription-Userinfo: download={used}; total=100; expire={expire}\r\n");
        provider.serve(&info, &clash(&["hk"], port));
    };
    let held = async |machine: &Machine| -> Vec<(String, Value)> {
        let list = ask(machine, "attention.list", json!({})).await.unwrap();
        let mut items: Vec<_> = list
            .as_array()
            .unwrap()
            .iter()
            .map(|i| (i["key"].as_str().unwrap().to_owned(), i["data"].clone()))
            .filter(|(key, _)| key.starts_with("subscription_"))
            .collect();
        items.sort_by(|a, b| a.0.cmp(&b.0));
        items
    };
    let expiring = json!({"subscription": "127.0.0.1", "expire_ms": expire * 1000});
    says(10);
    let machine = Machine::following(&provider).await;
    assert_eq!(held(&machine).await.len(), 1);
    machine.take_over(&first_change()).await;

    // Nothing was downloaded since.
    let soon = ("subscription_expiring:127.0.0.1".to_owned(), expiring);
    assert_eq!(held(&machine).await, std::slice::from_ref(&soon));
    let list = ask(&machine, "subscription.list", json!({})).await.unwrap();
    assert_eq!(
        list[0]["userinfo"],
        json!({"upload": null, "download": 10, "total": 100, "expire": expire})
    );
    let told = ask(&machine, "conclusions.list", json!({})).await.unwrap();
    let told = told.as_array().unwrap();
    assert!(told.iter().any(|c| c["kind"] == "subscription_expiring"));

    provider.fail();
    let machine = machine.restart().await;
    assert_eq!(held(&machine).await, std::slice::from_ref(&soon));

    // And what later updates bring.
    says(100);
    machine.refresh("127.0.0.1").await;
    let used_up = json!({"subscription": "127.0.0.1", "used_bytes": 100, "total_bytes": 100});
    assert_eq!(
        held(&machine).await,
        [soon, ("subscription_used_up:127.0.0.1".to_owned(), used_up)]
    );
}

/// Another subscription added to a provider's configuration leaves the provider's nodes under the
/// provider's name and before it, and goes again as it came.
#[tokio::test]
async fn a_subscription_added_beside_the_providers_can_be_deleted_again() {
    let (provider, port) = (Provider::start().await, proxy().await);
    provider.serve(TITLED, &clash(&["hk", "jp"], port));
    let other = Provider::start().await;
    other.serve(TITLED, &clash(&["sg"], port));
    let machine = Machine::following(&provider).await;
    let pick = |members: Value| {
        json!({"op": "upsert", "section": "groups", "name": "pick",
            "value": {"name": "pick", "members": members}})
    };
    let added = format!("{TITLE} (2)");
    machine
        .take_over(&json!([
            {"op": "upsert", "section": "subscriptions", "name": added, "value": {"name": added,
                "type": "remote", "url": other.url, "download_detour": "direct", "create_group": false}},
            pick(json!(["hk", "jp", "direct", {"subscription": added}])),
        ]))
        .await;
    let names = async || {
        let page = ask(&machine, "config.get", json!({})).await.unwrap();
        let shown: Value = serde_json::from_str(page["text"].as_str().unwrap()).unwrap();
        shown["config"]["subscriptions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["name"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(names().await, [TITLE, added.as_str()]);

    let own = json!({"subscription": TITLE, "include": "^(?:hk|jp)$"});
    let patch = json!([
        {"op": "remove", "section": "subscriptions", "name": added},
        pick(json!([own, "direct"])),
    ]);
    let write = json!({"patch": patch.to_string()});
    ask(&machine, "config.write", write).await.unwrap();
    assert_eq!(names().await, [TITLE]);
    assert_eq!(machine.pick().await.0, ["hk", "jp", "direct"]);
}

/// Like any other it can be deleted once another is in use, and stays away.
#[tokio::test]
async fn the_startup_configuration_can_be_deleted() {
    let machine = Machine::start(&json!({"final": "direct"})).await;
    let work = json!({"name": "work", "config": "{\"final\": \"direct\"}"});
    create(&machine, work).await.unwrap();
    ask(&machine, "profile.switch", json!({"name": "work"}))
        .await
        .unwrap();
    ask(&machine, "profile.delete", json!({"name": "默认"}))
        .await
        .unwrap();
    let names = async |machine: &Machine| {
        let list = ask(machine, "profile.list", json!({})).await.unwrap();
        let names = list.as_array().unwrap().iter().map(|p| p["name"].clone());
        names.collect::<Vec<_>>()
    };
    assert_eq!(names(&machine).await, ["work"]);
    let machine = machine.restart().await;
    assert_eq!(names(&machine).await, ["work"]);
}

/// Every download kept, by its path in the cache directory.
fn kept(dir: &TempDir) -> std::collections::BTreeSet<PathBuf> {
    ["managed", "rule-sets", "subscriptions"]
        .iter()
        .filter_map(|name| std::fs::read_dir(dir.path().join("cache").join(name)).ok())
        .flatten()
        .map(|file| file.unwrap().path())
        .collect()
}

async fn reached(what: &str, ready: impl Fn() -> bool) {
    let waited = async {
        while !ready() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    };
    let limit = std::time::Duration::from_secs(10);
    let waited = tokio::time::timeout(limit, waited).await;
    waited.unwrap_or_else(|_| panic!("{what} within {limit:?}"));
}

/// What a configuration downloaded goes once none has used it for a month:
/// not while another one here refers to it, and nothing at all while one
/// cannot be read.
#[tokio::test]
async fn downloads_no_configuration_uses_are_removed() {
    let (nodes, rules) = (Provider::start().await, Provider::start().await);
    nodes.serve("", &clash(&["hk"], 1));
    rules.serve(
        "",
        r#"{"version": 3, "rules": [{"domain": ["a.example"]}]}"#,
    );
    let sources = |name: &str| {
        json!({
            "final": "direct",
            "subscriptions": [{"name": name, "type": "remote", "url": format!("{}&{name}", nodes.url),
                "download_detour": "direct"}],
            "rule_sets": [{"name": name, "type": "remote", "format": "json",
                "url": format!("{}&{name}", rules.url), "download_detour": "direct"}],
        })
    };
    let managed = json!({"managed": {"url": nodes.url, "download_detour": "direct"}});

    // Each downloads what it refers to: a subscription, a rule set with its
    // metadata, or what the provider sends.
    let mut machine = Machine::start(&sources("gone")).await;
    let gone = kept(&machine.dir);
    assert_eq!(gone.len(), 3, "{gone:?}");
    let mut expected = 3;
    for (config, files) in [
        (managed.clone(), 1),
        (sources("other"), 3),
        (sources("mine"), 3),
    ] {
        std::fs::write(Machine::file(&machine.dir), config.to_string()).unwrap();
        machine = machine.restart().await;
        expected += files;
        reached("the downloads", || kept(&machine.dir).len() == expected).await;
    }
    let profiles = machine.dir.path().join("profiles");
    std::fs::create_dir_all(&profiles).unwrap();
    std::fs::write(profiles.join("other.jsonc"), sources("other").to_string()).unwrap();
    std::fs::write(profiles.join("airport.jsonc"), managed.to_string()).unwrap();
    let all = kept(&machine.dir);

    // Gone from every configuration, but not for long.
    machine = machine.restart().await;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(kept(&machine.dir), all);

    let month = std::time::SystemTime::now() - std::time::Duration::from_secs(31 * 86_400);
    for file in &all {
        let file = std::fs::File::options().write(true).open(file).unwrap();
        file.set_modified(month).unwrap();
    }
    // One cannot be read: who knows what it refers to.
    std::fs::write(profiles.join("broken.jsonc"), "{").unwrap();
    machine = machine.restart().await;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(kept(&machine.dir), all);

    std::fs::remove_file(profiles.join("broken.jsonc")).unwrap();
    machine = machine.restart().await;
    let left: std::collections::BTreeSet<_> = all.difference(&gone).cloned().collect();
    reached("the old downloads gone", || kept(&machine.dir) == left).await;
}

#[tokio::test]
async fn refused_refresh_keeps_the_profile_without_an_attention_item() {
    let provider = Provider::start().await;
    let body = clash(&["hk", "jp"], proxy().await);
    provider.serve(TITLED, &body);
    let machine = Machine::following(&provider).await;
    let prior = machine.update().await;
    let attention = async || {
        let Reply::AttentionList(items) = machine.call(Request::AttentionList(Empty {})).await
        else {
            panic!()
        };
        items
            .into_iter()
            .any(|i| matches!(i.kind, AttentionKind::ManagedFailed(_)))
    };
    provider.fail();
    let temporary = machine.update().await;
    assert!(temporary.failure.unwrap().next_attempt_ms - temporary.checked_at_ms.unwrap() < 40_000);
    let mut failures = machine
        .engine
        .events()
        .subscribe(&[rivulet_control::EventKind::ManagedFailed]);
    *provider.answer.lock().unwrap() = Provider::error(401);
    for _ in 0..2 {
        let status = machine.update().await;
        assert_eq!(status.updated_at_ms, prior.updated_at_ms);
        let failure = status.failure.unwrap();
        assert_eq!(failure.details.unwrap().code, ReasonCode::DownloadRefused);
        assert!(
            failure.next_attempt_ms - status.checked_at_ms.unwrap()
                >= status.update_interval_ms.unwrap()
        );
        assert!(!attention().await);
    }
    assert!(
        tokio::time::timeout(Duration::from_secs(1), failures.recv())
            .await
            .is_ok()
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(50), failures.recv())
            .await
            .is_err()
    );
    provider.serve(TITLED, &body);
    assert!(machine.update().await.failure.is_none());
}
