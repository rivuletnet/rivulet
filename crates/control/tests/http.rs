//! The HTTP port: login, sessions, the WebSocket transport and TLS, driven
//! by independent clients over loopback.
mod local;

use futures_util::{SinkExt, StreamExt};
use rivulet_config::control::{AccessLevel, Account, PasswordHash};
use rivulet_control::{
    Auth, EventHub, Handler, LoginLimits, RpcError, Server, ServerOptions, Update,
    http::{Assets, HttpOptions, HttpServer},
    methods::*,
    types::*,
};
use serde_json::{Value, json};
use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::TcpStream,
    time::timeout,
};
use tokio_tungstenite::{
    WebSocketStream, client_async,
    tungstenite::{Message, client::IntoClientRequest, http::HeaderValue},
};

/// Records the actor and account of every change and answers a few methods.
#[derive(Default)]
struct Recorder {
    actors: Mutex<Vec<Option<String>>>,
    accounts: Mutex<Vec<Option<String>>>,
    origins: Mutex<Vec<rivulet_control::Origin>>,
}

const SECRET: &str = "$argon2id$v=19$m=8,t=1,p=1$c29tZXNhbHQ$AAECAwQFBgcICQoLDA0ODw";

fn secret_config() -> Value {
    json!({"control": {"accounts": [{"username": "a", "password_hash": SECRET, "level": "read_only"}]}})
}

fn empty_plan() -> Value {
    json!({"components": [], "affected": [], "route_rules_changed": false,
        "dns_rules_changed": false, "route_settings_changed": false,
        "dns_settings_changed": false, "control_changed": true})
}

impl Handler for Recorder {
    async fn handle_from(
        &self,
        req: Request,
        origin: rivulet_control::Origin,
    ) -> Result<Reply, RpcError> {
        self.origins.lock().unwrap().push(origin);
        self.handle(req).await
    }
    async fn handle(&self, req: Request) -> Result<Reply, RpcError> {
        match req {
            Request::DaemonInfoMethod(_) => Ok(Reply::DaemonInfoMethod(DaemonInfo {
                standby: false,
                block_when_down: None,
                fakeip_grace_remaining_s: None,
                profile: None,
                locations: None,
                version: "fixture".into(),
                build: "fixture+0".into(),
                handover_version: None,
                started_at_ms: 0,
                active_since_ms: None,
                pid: 0,
                previous: None,
                generation: 3,
                features: vec!["x".into()],
                listeners: Vec::new(),
                overlays: Default::default(),
                service_catalog: None,
                network: None,
                network_resolving: false,
            })),
            Request::ConfigApply(apply) => {
                self.actors.lock().unwrap().push(apply.actor);
                self.accounts.lock().unwrap().push(apply.account);
                Ok(Reply::ConfigApply(Version { generation: 4 }))
            }
            Request::ModeSet(mode) => {
                self.actors.lock().unwrap().push(mode.actor);
                self.accounts.lock().unwrap().push(mode.account);
                Ok(Reply::ModeSet(Empty {}))
            }
            Request::ConfigRollback(rollback) => {
                self.actors.lock().unwrap().push(rollback.actor);
                self.accounts.lock().unwrap().push(rollback.account);
                Ok(Reply::ConfigRollback(Version { generation: 5 }))
            }
            Request::ConfigPlan(_) => Ok(Reply::ConfigPlan(
                serde_json::from_value(json!({
                    "base_generation": 1,
                    "diff": empty_plan(),
                    "affected_flows": 0,
                    "file": format!("{{\n  // comment\n  \"control\": {{\"accounts\": [{{\"username\": \"a\", \"password_hash\": \"{SECRET}\", \"level\": \"read_only\"}}]}}\n}}\n"),
                }))
                .unwrap(),
            )),
            Request::ConfigGet(query) => Ok(Reply::ConfigGet(ConfigPage::new(ConfigView {
                generation: 3,
                config: {
                    let mut config = secret_config();
                    config["final"] = "c".repeat(2048).into();
                    config
                },
                file: FileLayer {
                    profile: None,
                    config: json!({}),
                    path: None,
                    from_file: false,
                    text: None,
                },
                overlays: Vec::new(),
                rule_blocks: Vec::new(),
                rule_comments: Vec::new(),
                managed_sections: Vec::new(),
                subscriptions: Default::default(),
                conversion_report: None,
            }, query.offset))),
            _ => Err(RpcError::new(
                rivulet_control::ErrorCode::Unsupported,
                "Unavailable",
            )),
        }
    }
}

fn account(name: &str, password: &str, level: AccessLevel) -> Account {
    Account {
        username: name.into(),
        password_hash: PasswordHash::parse(
            &rivulet_control::hash_password_with(password, 8, 1, 1).unwrap(),
        )
        .unwrap(),
        level,
    }
}

fn accounts() -> Vec<Account> {
    vec![
        account("admin", "admin-pw", AccessLevel::Destructive),
        account("phone", "phone-pw", AccessLevel::ReadOnly),
    ]
}

struct Fixture {
    server: HttpServer,
    handler: Arc<Recorder>,
    hub: Arc<EventHub>,
    auth: Arc<Auth>,
    accounts: Vec<Account>,
}
impl Fixture {
    async fn start(tls: Option<rivulet_tls::ServerConfig>, assets: Option<Assets>) -> Self {
        Self::with(
            tls,
            assets,
            LoginLimits::default(),
            Duration::from_secs(60),
            2048,
        )
        .await
    }
    async fn with(
        tls: Option<rivulet_tls::ServerConfig>,
        assets: Option<Assets>,
        limits: LoginLimits,
        ttl: Duration,
        message_limit: usize,
    ) -> Self {
        let handler = Arc::new(Recorder::default());
        let hub = Arc::new(EventHub::new(8.try_into().unwrap()));
        let auth = Arc::new(Auth::new(limits));
        let accounts = accounts();
        auth.configure(&accounts, ttl);
        let server = HttpServer::bind(
            "127.0.0.1:0".parse().unwrap(),
            tls,
            handler.clone(),
            hub.clone(),
            auth.clone(),
            assets,
            HttpOptions {
                message_limit: message_limit.try_into().unwrap(),
                reply_limit: message_limit.try_into().unwrap(),
                ..HttpOptions::default()
            },
        )
        .await
        .unwrap();
        Self {
            server,
            handler,
            hub,
            auth,
            accounts,
        }
    }
    fn addr(&self) -> SocketAddr {
        self.server.local_addr()
    }
}

/// A raw HTTP/1.1 exchange on a fresh connection; returns the status, the
/// headers (lower-cased names) and the body.
async fn exchange<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    request: &str,
) -> (u16, Vec<(String, String)>, String) {
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut reader = BufReader::new(stream);
    let mut status = String::new();
    reader.read_line(&mut status).await.unwrap();
    let code = status.split(' ').nth(1).unwrap().parse().unwrap();
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        let (name, value) = line.split_once(':').unwrap();
        headers.push((name.to_ascii_lowercase(), value.trim().to_owned()));
    }
    let length = headers
        .iter()
        .find(|(n, _)| n == "content-length")
        .map_or(0, |(_, v)| v.parse().unwrap());
    let mut body = vec![0; length];
    reader.read_exact(&mut body).await.unwrap();
    (code, headers, String::from_utf8(body).unwrap())
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| v.as_str())
}

fn login_request(addr: SocketAddr, user: &str, password: &str, extra: &str) -> String {
    let body = json!({"username": user, "password": password}).to_string();
    format!(
        "POST /api/login HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n{extra}\r\n{body}",
        body.len()
    )
}

/// Logs in and returns the session cookie value.
async fn login(addr: SocketAddr, user: &str, password: &str) -> String {
    let stream = TcpStream::connect(addr).await.unwrap();
    let (code, headers, body) = exchange(stream, &login_request(addr, user, password, "")).await;
    assert_eq!(code, 200, "{body}");
    cookie_of(&headers)
}

fn cookie_of(headers: &[(String, String)]) -> String {
    let set = header(headers, "set-cookie").expect("session cookie");
    set.split(';')
        .next()
        .unwrap()
        .strip_prefix("rivulet_session=")
        .unwrap()
        .to_owned()
}

async fn ws_with<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    url: &str,
    cookie: Option<&str>,
    origin: Option<&str>,
) -> Result<WebSocketStream<S>, tokio_tungstenite::tungstenite::Error> {
    let mut request = url.into_client_request().unwrap();
    if let Some(cookie) = cookie {
        request.headers_mut().insert(
            "cookie",
            HeaderValue::from_str(&format!("rivulet_session={cookie}")).unwrap(),
        );
    }
    if let Some(origin) = origin {
        request
            .headers_mut()
            .insert("origin", HeaderValue::from_str(origin).unwrap());
    }
    client_async(request, stream).await.map(|(ws, _)| ws)
}

async fn ws(addr: SocketAddr, cookie: &str) -> WebSocketStream<TcpStream> {
    let stream = TcpStream::connect(addr).await.unwrap();
    ws_with(
        stream,
        &format!("ws://{addr}/api/control"),
        Some(cookie),
        Some(&format!("http://{addr}")),
    )
    .await
    .unwrap()
}

async fn call<S: AsyncRead + AsyncWrite + Unpin>(
    ws: &mut WebSocketStream<S>,
    request: Value,
) -> Value {
    ws.send(Message::text(request.to_string())).await.unwrap();
    loop {
        match timeout(Duration::from_secs(5), ws.next()).await.unwrap() {
            Some(Ok(Message::Text(text))) => return serde_json::from_str(&text).unwrap(),
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
            other => panic!("unexpected {other:?}"),
        }
    }
}

fn status_of(error: tokio_tungstenite::tungstenite::Error) -> u16 {
    match error {
        tokio_tungstenite::tungstenite::Error::Http(response) => response.status().as_u16(),
        other => panic!("expected an HTTP refusal, got {other:?}"),
    }
}

#[tokio::test]
async fn login_session_and_logout() {
    let fx = Fixture::start(None, None).await;
    let addr = fx.addr();
    let stream = TcpStream::connect(addr).await.unwrap();
    let (code, headers, body) =
        exchange(stream, &login_request(addr, "admin", "admin-pw", "")).await;
    assert_eq!(code, 200);
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["username"], "admin");
    assert_eq!(body["level"], "destructive");
    let set = header(&headers, "set-cookie").unwrap();
    for attribute in ["HttpOnly", "SameSite=Strict", "Path=/", "Max-Age=60"] {
        assert!(set.contains(attribute), "{set}");
    }
    assert!(!set.contains("Secure"), "{set}");
    let cookie = cookie_of(&headers);

    let session = |cookie: String| async move {
        let stream = TcpStream::connect(addr).await.unwrap();
        exchange(
            stream,
            &format!(
                "GET /api/session HTTP/1.1\r\nHost: {addr}\r\nCookie: rivulet_session={cookie}\r\nConnection: close\r\n\r\n"
            ),
        )
        .await
    };
    let (code, _, body) = session(cookie.clone()).await;
    assert_eq!(code, 200);
    assert!(body.contains("\"admin\""), "{body}");

    // Wrong password, unknown account: the same answer.
    for (user, password) in [("admin", "nope"), ("nobody", "admin-pw")] {
        let stream = TcpStream::connect(addr).await.unwrap();
        let (code, headers, _) = exchange(stream, &login_request(addr, user, password, "")).await;
        assert_eq!(code, 401);
        assert!(header(&headers, "set-cookie").is_none());
    }
    // Not JSON, wrong origin.
    let stream = TcpStream::connect(addr).await.unwrap();
    let (code, _, _) = exchange(
        stream,
        &format!("POST /api/login HTTP/1.1\r\nHost: {addr}\r\nContent-Type: text/plain\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
    )
    .await;
    assert_eq!(code, 415);
    let stream = TcpStream::connect(addr).await.unwrap();
    let (code, _, _) = exchange(
        stream,
        &login_request(addr, "admin", "admin-pw", "Origin: http://evil.example\r\n"),
    )
    .await;
    assert_eq!(code, 403);

    let stream = TcpStream::connect(addr).await.unwrap();
    let (code, headers, _) = exchange(
        stream,
        &format!(
            "POST /api/logout HTTP/1.1\r\nHost: {addr}\r\nCookie: rivulet_session={cookie}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ),
    )
    .await;
    assert_eq!(code, 204);
    assert!(
        header(&headers, "set-cookie")
            .unwrap()
            .contains("Max-Age=0")
    );
    assert_eq!(session(cookie).await.0, 401);
}

#[tokio::test]
async fn failed_logins_are_throttled() {
    let fx = Fixture::with(
        None,
        None,
        LoginLimits {
            free_failures: 2,
            base_delay: Duration::from_secs(2),
            ..LoginLimits::default()
        },
        Duration::from_secs(60),
        2048,
    )
    .await;
    let addr = fx.addr();
    for expected in [401, 401, 429, 429] {
        let stream = TcpStream::connect(addr).await.unwrap();
        let (code, headers, _) = exchange(stream, &login_request(addr, "admin", "x", "")).await;
        assert_eq!(code, expected);
        if code == 429 {
            assert_eq!(header(&headers, "retry-after"), Some("2"));
        }
    }
    // The right password does not get through the lockout either.
    let stream = TcpStream::connect(addr).await.unwrap();
    let (code, _, _) = exchange(stream, &login_request(addr, "admin", "admin-pw", "")).await;
    assert_eq!(code, 429);
}

#[tokio::test]
async fn websocket_matches_the_local_socket() {
    let fx = Fixture::start(None, None).await;
    let cookie = login(fx.addr(), "admin", "admin-pw").await;
    let mut ws = ws(fx.addr(), &cookie).await;

    let dir = tempfile::tempdir().unwrap();
    let path = local::socket_path(dir.path());
    let server = Server::bind(&path, ServerOptions::default()).await.unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let task = tokio::spawn(server.serve(fx.handler.clone(), fx.hub.clone(), async {
        let _ = stopped.await;
    }));
    let mut local = BufReader::new(local::connect(&path).await.unwrap());

    for request in [
        json!({"jsonrpc":"2.0","id":1,"method":"daemon.info"}),
        json!({"jsonrpc":"2.0","id":"x","method":"no.such"}),
        json!({"jsonrpc":"2.0","id":2,"method":"mode.set","params":{"bogus":1}}),
        json!([{"jsonrpc":"2.0","id":3,"method":"daemon.info"},{"jsonrpc":"2.0","method":"daemon.info"}]),
        json!(5),
    ] {
        let over_ws = call(&mut ws, request.clone()).await;
        local
            .get_mut()
            .write_all(format!("{request}\n").as_bytes())
            .await
            .unwrap();
        let mut line = String::new();
        local.read_line(&mut line).await.unwrap();
        assert_eq!(
            over_ws,
            serde_json::from_str::<Value>(&line).unwrap(),
            "{request}"
        );
    }
    // Events reach WebSocket subscribers as notifications.
    let reply = call(
        &mut ws,
        json!({"jsonrpc":"2.0","id":9,"method":"events.subscribe","params":{"kinds":["rule_set_updated"]}}),
    )
    .await;
    assert_eq!(reply["result"], json!({}));
    fx.hub
        .publish(1, rivulet_control::Event::RuleSetUpdated("careful".into()));
    let Some(Ok(Message::Text(text))) = timeout(Duration::from_secs(5), ws.next()).await.unwrap()
    else {
        panic!("expected a notification")
    };
    let note: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(note["method"], "events.notification");
    let update: Update = serde_json::from_value(note["params"].clone()).unwrap();
    assert!(
        matches!(update, Update::Event(rivulet_control::Notice { event: rivulet_control::Event::RuleSetUpdated(ref m), .. }) if m == "careful")
    );

    // No writer can run during this burst. Both transports must report
    // the same loss from retained flow capacity, even for tiny wire frames.
    let subscribe =
        json!({"jsonrpc":"2.0","id":12,"method":"events.subscribe","params":{"kinds":["traffic"]}});
    assert_eq!(call(&mut ws, subscribe.clone()).await["result"], json!({}));
    local
        .get_mut()
        .write_all(format!("{subscribe}\n").as_bytes())
        .await
        .unwrap();
    let mut line = String::new();
    local.read_line(&mut line).await.unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&line).unwrap()["result"],
        json!({})
    );
    let slots = rivulet_control::DEFAULT_REPLY_LIMIT / 2 / size_of::<FlowTraffic>() + 1;
    for generation in 1..=4 {
        fx.hub.publish(
            generation,
            rivulet_control::Event::Traffic(TrafficSample {
                point: TrafficPoint::default(),
                flows: Vec::with_capacity(slots),
            }),
        );
    }
    for i in 0..2 {
        line.clear();
        timeout(Duration::from_secs(5), local.read_line(&mut line))
            .await
            .unwrap()
            .unwrap();
        let on_socket: Value = serde_json::from_str(&line).unwrap();
        let Some(Ok(Message::Text(text))) =
            timeout(Duration::from_secs(5), ws.next()).await.unwrap()
        else {
            panic!("expected traffic notification")
        };
        let on_ws: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(on_socket, on_ws);
        if i == 0 {
            assert_eq!(on_ws["params"], json!({"lost":3}));
        } else {
            assert_eq!(on_ws["params"]["event"]["generation"], 4);
        }
    }

    // An oversized reply fails only its request; the connection stays.
    let reply = call(
        &mut ws,
        json!({"jsonrpc":"2.0","id":10,"method":"config.get"}),
    )
    .await;
    assert_eq!(reply["error"]["code"], -32005);
    assert_eq!(reply["id"], 10);
    let reply = call(
        &mut ws,
        json!({"jsonrpc":"2.0","id":11,"method":"daemon.info"}),
    )
    .await;
    assert_eq!(reply["id"], 11);
    assert!(reply.get("result").is_some());
    let _ = stop.send(());
    task.await.unwrap().unwrap();
}

#[tokio::test]
async fn levels_and_actor_follow_the_account() {
    let fx = Fixture::start(None, None).await;
    let phone = login(fx.addr(), "phone", "phone-pw").await;
    let mut ws_phone = ws(fx.addr(), &phone).await;
    let apply = json!({"jsonrpc":"2.0","id":1,"method":"config.apply",
        "params":{"base_generation":3,"input":{"config":"{}"},"actor":"spoofed"}});
    let reply = call(&mut ws_phone, apply.clone()).await;
    assert_eq!(reply["error"]["code"], -32007, "{reply}");
    let reply = call(
        &mut ws_phone,
        json!({"jsonrpc":"2.0","id":2,"method":"daemon.info"}),
    )
    .await;
    assert_eq!(reply["result"]["generation"], 3);
    // A route explanation that resolves is test traffic.
    let reply = call(
        &mut ws_phone,
        json!({"jsonrpc":"2.0","id":3,"method":"route.explain","params":{"destination":"example.com:443","resolve":true}}),
    )
    .await;
    assert_eq!(reply["error"]["code"], -32007, "{reply}");
    // Neither may it preview a change it could not make: previewing one reads the files it names.
    for method in ["config.plan", "route.preview"] {
        for params in [
            json!({"config": "{}"}),
            json!({"patch": r#"[{"op":"remove"}]"#}),
        ] {
            let request = json!({"jsonrpc":"2.0","id":4,"method":method,"params":params});
            let reply = call(&mut ws_phone, request).await;
            assert_eq!(reply["error"]["code"], -32007, "{reply}");
        }
    }
    let as_it_is = json!({"jsonrpc":"2.0","id":5,"method":"config.plan","params":{"patch":"[]"}});
    let reply = call(&mut ws_phone, as_it_is).await;
    assert_eq!(reply["result"]["base_generation"], 1, "{reply}");

    let admin = login(fx.addr(), "admin", "admin-pw").await;
    let mut ws_admin = ws(fx.addr(), &admin).await;
    let reply = call(&mut ws_admin, apply).await;
    assert_eq!(reply["result"]["generation"], 4, "{reply}");
    let mode = json!({"jsonrpc":"2.0","id":9,"method":"mode.set",
        "params":{"mode":"global","actor":"spoofed"}});
    let reply = call(&mut ws_admin, mode).await;
    assert!(reply.get("error").is_none(), "{reply}");
    assert_eq!(
        *fx.handler.actors.lock().unwrap(),
        vec![Some("admin".to_string()), Some("admin".to_string())]
    );
    // The panel's changes carry the account; a request cannot name one.
    assert_eq!(
        *fx.handler.accounts.lock().unwrap(),
        vec![Some("admin".to_string()), Some("admin".to_string())]
    );
    let forged = json!({"jsonrpc":"2.0","id":10,"method":"mode.set",
        "params":{"mode":"rule","account":"spoofed"}});
    let reply = call(&mut ws_admin, forged).await;
    assert_eq!(reply["error"]["code"], -32602, "{reply}");

    // Promoting the phone account applies to its open connection.
    fx.auth.configure(
        &[
            fx.accounts[0].clone(),
            Account {
                level: AccessLevel::ModifyState,
                ..fx.accounts[1].clone()
            },
        ],
        Duration::from_secs(60),
    );
    let reply = call(
        &mut ws_phone,
        json!({"jsonrpc":"2.0","id":4,"method":"mode.set","params":{"mode":"rule"}}),
    )
    .await;
    assert_eq!(reply["result"], json!({}), "{reply}");
}

#[tokio::test]
async fn files_need_full_control_and_the_local_socket() {
    let fx = Fixture::start(None, None).await;
    let send = json!({"jsonrpc":"2.0","id":1,"method":"tailscale.file.send",
        "params":{"target":"phone","name":"ts","filename":"a.txt"}});
    let take = json!({"jsonrpc":"2.0","id":2,"method":"tailscale.file.take",
        "params":{"name":"ts","filename":"a.txt"}});
    let delete = json!({"jsonrpc":"2.0","id":3,"method":"tailscale.file.delete",
        "params":{"name":"ts","filename":"a.txt"}});
    let phone = login(fx.addr(), "phone", "phone-pw").await;
    let mut ws_phone = ws(fx.addr(), &phone).await;
    for request in [&send, &take, &delete] {
        let reply = call(&mut ws_phone, request.clone()).await;
        assert_eq!(reply["error"]["code"], -32007, "{reply}");
    }
    // Full control over HTTP still has no way to pass a file.
    let admin = login(fx.addr(), "admin", "admin-pw").await;
    let mut ws_admin = ws(fx.addr(), &admin).await;
    for request in [&send, &take] {
        let reply = call(&mut ws_admin, request.clone()).await;
        assert_eq!(reply["error"]["code"], -32602, "{reply}");
        assert!(
            reply["error"]["message"]
                .as_str()
                .unwrap()
                .contains("local control"),
            "{reply}"
        );
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        // A live read/write handle in the server process is still meaningless over HTTP.
        let file = tempfile::tempfile().unwrap();
        for mut request in [send, take] {
            request["file_handle"] = (file.as_raw_handle() as usize).into();
            let denied = call(&mut ws_phone, request.clone()).await;
            assert_eq!(denied["error"]["code"], -32007, "{denied}");
            let reply = call(&mut ws_admin, request).await;
            assert_eq!(reply["error"]["code"], -32602, "{reply}");
        }
    }
    // A path in the parameters is not a way around it.
    let with_path = json!({"jsonrpc":"2.0","id":4,"method":"tailscale.file.send",
        "params":{"target":"phone","name":"ts","filename":"a.txt","file":"/etc/shadow"}});
    let reply = call(&mut ws_admin, with_path).await;
    assert_eq!(reply["error"]["code"], -32602, "{reply}");
    assert!(
        reply["error"]["message"]
            .as_str()
            .unwrap()
            .contains("unknown field"),
        "{reply}"
    );
}

#[tokio::test]
async fn handshake_checks_session_and_origin() {
    let fx = Fixture::with(
        None,
        None,
        LoginLimits::default(),
        Duration::from_secs(1),
        2048,
    )
    .await;
    let addr = fx.addr();
    let url = format!("ws://{addr}/api/control");
    let connect = || TcpStream::connect(addr);
    let same = format!("http://{addr}");
    let err = ws_with(connect().await.unwrap(), &url, None, Some(&same))
        .await
        .unwrap_err();
    assert_eq!(status_of(err), 401);
    let err = ws_with(connect().await.unwrap(), &url, Some("forged"), Some(&same))
        .await
        .unwrap_err();
    assert_eq!(status_of(err), 401);
    let cookie = login(addr, "admin", "admin-pw").await;
    let err = ws_with(
        connect().await.unwrap(),
        &url,
        Some(&cookie),
        Some("http://evil.example"),
    )
    .await
    .unwrap_err();
    assert_eq!(status_of(err), 403);
    let err = ws_with(
        connect().await.unwrap(),
        &url,
        Some(&cookie),
        Some(&format!("https://{addr}")),
    )
    .await
    .unwrap_err();
    assert_eq!(status_of(err), 403);
    // Without Origin (not a browser) the cookie alone is enough.
    let mut ws = ws_with(connect().await.unwrap(), &url, Some(&cookie), None)
        .await
        .unwrap();
    let reply = call(
        &mut ws,
        json!({"jsonrpc":"2.0","id":1,"method":"daemon.info"}),
    )
    .await;
    assert_eq!(reply["result"]["version"], "fixture");

    // The session expires after a second: the open connection is closed and
    // the cookie no longer opens a new one.
    let closed = timeout(Duration::from_secs(5), async {
        loop {
            match ws.next().await {
                Some(Ok(Message::Close(frame))) => return frame,
                None | Some(Err(_)) => return None,
                _ => continue,
            }
        }
    })
    .await
    .expect("connection closed at expiry");
    assert_eq!(closed.map(|f| u16::from(f.code)), Some(1008));
    let err = ws_with(connect().await.unwrap(), &url, Some(&cookie), Some(&same))
        .await
        .unwrap_err();
    assert_eq!(status_of(err), 401);
}

#[tokio::test]
async fn removing_an_account_closes_its_connections() {
    let fx = Fixture::start(None, None).await;
    let cookie = login(fx.addr(), "phone", "phone-pw").await;
    let mut ws = ws(fx.addr(), &cookie).await;
    fx.auth
        .configure(&fx.accounts[..1], Duration::from_secs(60));
    let end = timeout(Duration::from_secs(5), async {
        loop {
            match ws.next().await {
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return,
                _ => continue,
            }
        }
    })
    .await;
    assert!(
        end.is_ok(),
        "connection closed after the account was removed"
    );
}

#[tokio::test]
async fn panel_files_or_placeholder() {
    static FILES: &[(&str, &[u8])] = &[("index.html", b"<!doctype html><title>panel</title>")];
    let get = |addr: SocketAddr, path: &str| {
        let request = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
        async move { exchange(TcpStream::connect(addr).await.unwrap(), &request).await }
    };
    let with = Fixture::start(None, Some(Assets::new(FILES))).await;
    let (code, headers, body) = get(with.addr(), "/").await;
    assert_eq!(code, 200);
    assert_eq!(
        header(&headers, "content-type"),
        Some("text/html; charset=utf-8")
    );
    assert!(body.contains("<title>panel</title>"));
    assert_eq!(get(with.addr(), "/api/nothing").await.0, 404);

    let without = Fixture::start(None, None).await;
    let (code, _, body) = get(without.addr(), "/").await;
    assert_eq!(code, 404);
    assert!(
        body.contains("without the <code>panel</code> feature"),
        "{body}"
    );
}

#[tokio::test]
async fn stop_closes_the_port() {
    let fx = Fixture::start(None, None).await;
    let addr = fx.addr();
    let cookie = login(addr, "admin", "admin-pw").await;
    let mut ws = ws(addr, &cookie).await;
    fx.server.stop().await;
    assert!(TcpStream::connect(addr).await.is_err());
    let end = timeout(Duration::from_secs(5), ws.next()).await.unwrap();
    assert!(!matches!(end, Some(Ok(Message::Text(_)))));
}

mod tls {
    use super::*;
    use boring::{
        asn1::Asn1Time,
        bn::{BigNum, MsbOption},
        ec::{EcGroup, EcKey},
        hash::MessageDigest,
        nid::Nid,
        pkey::{PKey, Private},
        x509::{
            X509, X509NameBuilder,
            extension::{BasicConstraints, KeyUsage, SubjectAlternativeName},
        },
    };

    fn key() -> PKey<Private> {
        let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).unwrap();
        PKey::from_ec_key(EcKey::generate(&group).unwrap()).unwrap()
    }

    fn cert(key: &PKey<Private>, issuer: Option<(&X509, &PKey<Private>)>) -> X509 {
        let mut name = X509NameBuilder::new().unwrap();
        name.append_entry_by_text("CN", if issuer.is_some() { "leaf" } else { "test ca" })
            .unwrap();
        let name = name.build();
        let mut x = X509::builder().unwrap();
        x.set_version(2).unwrap();
        let mut serial = BigNum::new().unwrap();
        serial.rand(64, MsbOption::MAYBE_ZERO, false).unwrap();
        x.set_serial_number(&serial.to_asn1_integer().unwrap())
            .unwrap();
        x.set_subject_name(&name).unwrap();
        x.set_issuer_name(issuer.map_or(&*name, |(ca, _)| ca.subject_name()))
            .unwrap();
        x.set_pubkey(key).unwrap();
        x.set_not_before(&Asn1Time::from_unix(1).unwrap()).unwrap();
        x.set_not_after(&Asn1Time::days_from_now(1).unwrap())
            .unwrap();
        if let Some((ca, _)) = issuer {
            let san = SubjectAlternativeName::new()
                .dns("localhost")
                .ip("127.0.0.1")
                .build(&x.x509v3_context(Some(ca), None))
                .unwrap();
            x.append_extension(&san).unwrap();
        } else {
            x.append_extension(&BasicConstraints::new().critical().ca().build().unwrap())
                .unwrap();
            x.append_extension(&KeyUsage::new().critical().key_cert_sign().build().unwrap())
                .unwrap();
        }
        x.sign(issuer.map_or(key, |(_, k)| k), MessageDigest::sha256())
            .unwrap();
        x.build()
    }

    /// A CA (PEM) and a server configuration for 127.0.0.1.
    pub fn server() -> (Vec<u8>, rivulet_tls::ServerConfig) {
        let ca_key = key();
        let ca = cert(&ca_key, None);
        let leaf_key = key();
        let leaf = cert(&leaf_key, Some((&ca, &ca_key)));
        let config = rivulet_tls::ServerConfig::builder(
            &leaf.to_pem().unwrap(),
            &leaf_key.private_key_to_pem_pkcs8().unwrap(),
        )
        .alpn(&[b"http/1.1"])
        .build()
        .unwrap();
        (ca.to_pem().unwrap(), config)
    }

    async fn connect(addr: SocketAddr, ca: &[u8]) -> rivulet_tls::TlsStream<TcpStream> {
        let client = rivulet_tls::ClientConfig::builder(rivulet_tls::ChromeProfile::v154())
            .alpn(&[b"http/1.1"])
            .root_store(rivulet_tls::RootStore::from_pem(ca).unwrap())
            .build()
            .unwrap();
        client
            .connect(
                &rivulet_tls::ServerName::Ip(addr.ip()),
                TcpStream::connect(addr).await.unwrap(),
            )
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn login_and_websocket_over_tls() {
        let (ca, config) = server();
        let fx = Fixture::start(Some(config), None).await;
        let addr = fx.addr();
        let (code, headers, _) = exchange(
            connect(addr, &ca).await,
            &login_request(
                addr,
                "admin",
                "admin-pw",
                &format!("Origin: https://{addr}\r\n"),
            ),
        )
        .await;
        assert_eq!(code, 200);
        assert!(header(&headers, "set-cookie").unwrap().contains("; Secure"));
        let cookie = cookie_of(&headers);
        let mut ws = ws_with(
            connect(addr, &ca).await,
            &format!("wss://{addr}/api/control"),
            Some(&cookie),
            Some(&format!("https://{addr}")),
        )
        .await
        .unwrap();
        let reply = call(
            &mut ws,
            json!({"jsonrpc":"2.0","id":1,"method":"daemon.info"}),
        )
        .await;
        assert_eq!(reply["result"]["generation"], 3);

        // Plain HTTP is refused while TLS is on; switching it off applies to
        // new connections.
        let mut plain = TcpStream::connect(addr).await.unwrap();
        plain
            .write_all(format!("GET / HTTP/1.1\r\nHost: {addr}\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut buf = [0; 16];
        let n = timeout(Duration::from_secs(5), plain.read(&mut buf))
            .await
            .unwrap()
            .unwrap_or(0);
        assert!(!buf[..n].starts_with(b"HTTP/1.1 "));
        fx.server.set_tls(None);
        let (code, _, _) = exchange(
            TcpStream::connect(addr).await.unwrap(),
            &format!("GET / HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"),
        )
        .await;
        assert_eq!(code, 404);
    }
}

#[tokio::test]
async fn accounts_see_no_password_hashes() {
    let fx = Fixture::with(
        None,
        None,
        LoginLimits::default(),
        Duration::from_secs(60),
        8192,
    )
    .await;
    let cookie = login(fx.addr(), "admin", "admin-pw").await;
    let mut ws = ws(fx.addr(), &cookie).await;
    let dir = tempfile::tempdir().unwrap();
    let path = local::socket_path(dir.path());
    let server = Server::bind(&path, ServerOptions::default()).await.unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let task = tokio::spawn(server.serve(fx.handler.clone(), fx.hub.clone(), async {
        let _ = stopped.await;
    }));
    let mut local = BufReader::new(local::connect(&path).await.unwrap());
    let mut local_call = async |request: Value| {
        local
            .get_mut()
            .write_all(format!("{request}\n").as_bytes())
            .await
            .unwrap();
        let mut line = String::new();
        local.read_line(&mut line).await.unwrap();
        serde_json::from_str::<Value>(&line).unwrap()
    };

    let get = json!({"jsonrpc":"2.0","id":1,"method":"config.get"});
    let password = |reply: &Value| {
        let page: ConfigPage = serde_json::from_value(reply["result"].clone()).unwrap();
        let mut pages = ConfigPages::default();
        assert_eq!(pages.add(0, &page).unwrap(), None);
        let view: Value = serde_json::from_str(&pages.into_text()).unwrap();
        view["config"]["control"]["accounts"][0]["password_hash"].clone()
    };
    assert_eq!(password(&call(&mut ws, get.clone()).await), "(redacted)");
    assert_eq!(password(&local_call(get).await), SECRET);

    let plan = json!({"jsonrpc":"2.0","id":2,"method":"config.plan",
        "params":{"config":"{}"}});
    let over_ws = call(&mut ws, plan.clone()).await;
    let file = over_ws["result"]["file"].as_str().unwrap();
    assert!(file.contains("\"password_hash\": \"(redacted)\""), "{file}");
    assert!(
        file.contains("// comment") && !file.contains(SECRET),
        "{file}"
    );
    assert!(
        over_ws["result"]["diff"]["control_changed"]
            .as_bool()
            .unwrap()
    );
    let locally = local_call(plan).await;
    assert!(locally["result"]["file"].as_str().unwrap().contains(SECRET));

    // A rollback runs as the account, and the handler learns the origin.
    let reply = call(
        &mut ws,
        json!({"jsonrpc":"2.0","id":3,"method":"config.rollback","params":{"generation":1,"actor":"spoofed"}}),
    )
    .await;
    assert_eq!(reply["result"]["generation"], 5, "{reply}");
    assert_eq!(
        *fx.handler.actors.lock().unwrap(),
        vec![Some("admin".to_string())]
    );
    use rivulet_control::Origin;
    let origins = fx.handler.origins.lock().unwrap().clone();
    assert_eq!(
        origins,
        [
            Origin::Account,
            Origin::Local,
            Origin::Account,
            Origin::Local,
            Origin::Account
        ]
    );
    let _ = stop.send(());
    task.await.unwrap().unwrap();
}

#[tokio::test]
async fn accounts_get_error_categories_in_events() {
    let fx = Fixture::start(None, None).await;
    let cookie = login(fx.addr(), "admin", "admin-pw").await;
    let mut ws = ws(fx.addr(), &cookie).await;
    let dir = tempfile::tempdir().unwrap();
    let path = local::socket_path(dir.path());
    let server = Server::bind(&path, ServerOptions::default()).await.unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let task = tokio::spawn(server.serve(fx.handler.clone(), fx.hub.clone(), async {
        let _ = stopped.await;
    }));
    let subscribe = json!({"jsonrpc":"2.0","id":1,"method":"events.subscribe",
        "params":{"kinds":["component_error"]}});
    assert_eq!(call(&mut ws, subscribe.clone()).await["result"], json!({}));
    let mut local = BufReader::new(local::connect(&path).await.unwrap());
    local
        .get_mut()
        .write_all(format!("{subscribe}\n").as_bytes())
        .await
        .unwrap();
    let mut line = String::new();
    local.read_line(&mut line).await.unwrap();
    fx.hub.publish(
        1,
        rivulet_control::Event::ComponentError(rivulet_control::ComponentError {
            tag: "proxy".into(),
            message: "example.com:443: Refused: user:hunter2 rejected".into(),
            details: Some(rivulet_core::reason::Reason::outbound_connect_refused()),
            category: "refused".into(),
            target: None,
        }),
    );
    let Some(Ok(Message::Text(text))) = timeout(Duration::from_secs(5), ws.next()).await.unwrap()
    else {
        panic!("expected a notification")
    };
    let note: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        note["params"]["event"]["data"]["message"], "refused",
        "{note}"
    );
    assert_eq!(
        note["params"]["event"]["data"]["code"],
        "outbound.connect_refused"
    );
    assert_eq!(note["params"]["event"]["data"]["params"], json!({}));
    assert!(!text.contains("hunter2"), "{text}");
    let mut line = String::new();
    local.read_line(&mut line).await.unwrap();
    assert!(
        line.contains("hunter2"),
        "local clients keep the message: {line}"
    );
    let _ = stop.send(());
    task.await.unwrap().unwrap();
}
