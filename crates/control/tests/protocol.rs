//! Exercise the public API and the bytes seen by independent socket clients.
mod local;

use futures_util::StreamExt;
use rivulet_control::{
    Client, ClientError, ErrorCode, Event, EventHub, EventKind, Handler, Notice, RpcError, Server,
    ServerOptions, Update, methods::*, types::*,
};
use serde_json::{Value, json};
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::{io, path::PathBuf, sync::Arc, time::Duration};
use tempfile::TempDir;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    sync::{Notify, oneshot},
    task::JoinHandle,
    time::timeout,
};

#[derive(Default)]
struct Fake {
    entered: Notify,
    release: Notify,
}
impl Handler for Fake {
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
                started_at_ms: 1_700_000_000_000,
                active_since_ms: None,
                pid: 7,
                previous: None,
                generation: 7,
                features: vec!["dns".into()],
                listeners: Vec::new(),
                overlays: Default::default(),
                service_catalog: None,
                network: None,
                network_resolving: false,
            })),
            Request::ModeSet(_) => {
                self.entered.notify_one();
                self.release.notified().await;
                Ok(Reply::ModeSet(Empty {}))
            }
            Request::InsightIconMethod(query) => {
                self.entered.notify_one();
                self.release.notified().await;
                Ok(Reply::InsightIconMethod(InsightIcon {
                    service: None,
                    domain: query.service,
                    image: None,
                    verified_ms: None,
                }))
            }
            Request::ConfigApply(_) => Err(RpcError::generation_conflict(7)),
            Request::ConfigPlan(PlanRequest {
                input: ConfigInput::Patch(_),
                ..
            }) => Err(RpcError::invalid_config(&[
                rivulet_config::Diagnostic {
                    line: 2,
                    column: 4,
                    path: "/0/tag".into(),
                    message: "Bad tag".into(),
                    syntax: false,
                },
                rivulet_config::Diagnostic {
                    line: 8,
                    column: 7,
                    path: "/1".into(),
                    message: "Bad operation".into(),
                    syntax: false,
                },
            ])),
            Request::ConfigPlan(_) => Ok(Reply::ConfigPlan(Preview {
                facts: Vec::new(),
                facts_unchanged: 0,
                facts_omitted: 0,
                base_generation: 7,
                affected_flows: 3,
                diff: sample_plan(),
                rebuilt: Vec::new(),
                dns: None,
                invalidated: Vec::new(),
                file: None,
                findings: Vec::new(),
                takeover: None,
            })),
            Request::FlowsClose(_) => Err(RpcError::new(ErrorCode::NotFound, "Unknown flow")),
            // Another device that would like to steer the terminal.
            Request::LinkQueryMethod(_) => {
                let view = json!({
                    "generation": 7,
                    "config": {},
                    "file": {"config": {}, "from_file": true, "text": "// a\u{1b}[2Jb\n{}"},
                    "overlays": [],
                });
                let view = serde_json::from_value(view).unwrap();
                let page = serde_json::to_value(ConfigPage::new(view, 0)).unwrap();
                Ok(Reply::LinkQueryMethod(page))
            }
            Request::ConfigGet(_) => Ok(Reply::ConfigGet(ConfigPage::new(
                ConfigView {
                    generation: 7,
                    config: json!("c".repeat(512)),
                    file: FileLayer {
                        profile: None,
                        config: json!("c".repeat(512)),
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
                },
                0,
            ))),
            Request::UpdateTake(take) => {
                use std::io::Write;
                take.file.take().unwrap().write_all(b"package").unwrap();
                Ok(Reply::UpdateTake(Empty {}))
            }
            // Writes into the passed file, as `tailscale.file.take` does.
            Request::TailscaleFileTake(take) => {
                use std::io::Write;
                let mut file = take.file.take().expect("a file");
                file.write_all(take.name.as_bytes()).unwrap();
                Ok(Reply::TailscaleFileTake(TaildropTaken {
                    size: take.name.len() as u64,
                }))
            }
            // Reads the passed file, as `tailscale.file.send` does.
            Request::TailscaleFileSend(send) => {
                use std::io::Read;
                let mut text = String::new();
                send.file
                    .take()
                    .expect("a file")
                    .read_to_string(&mut text)
                    .unwrap();
                Ok(Reply::TailscaleFileSend(TaildropSendStarted { id: text }))
            }
            _ => Err(RpcError::new(ErrorCode::Unsupported, "Unavailable")),
        }
    }
}
fn sample_plan() -> rivulet_config::Plan {
    use rivulet_config::{Change, ComponentChange, ComponentId, Impact, Plan};
    let id = ComponentId {
        kind: rivulet_core::component::ComponentKind::Outbound,
        tag: rivulet_core::tag::Tag::new("uplink").unwrap(),
    };
    Plan {
        components: vec![ComponentChange {
            id: id.clone(),
            change: Change::Modified,
        }],
        affected: vec![Impact {
            id,
            reasons: vec!["config".into()],
        }],
        route_rules_changed: true,
        dns_rules_changed: false,
        route_settings_changed: false,
        dns_settings_changed: true,
        control_changed: false,
        latency_test_changed: false,
        subscriptions_changed: false,
    }
}
struct Fixture {
    _dir: TempDir,
    path: PathBuf,
    handler: Arc<Fake>,
    hub: Arc<EventHub>,
    stop: oneshot::Sender<()>,
    task: JoinHandle<io::Result<()>>,
}
impl Fixture {
    async fn start(options: ServerOptions) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = local::socket_path(dir.path());
        let server = Server::bind(&path, options).await.unwrap();
        let handler = Arc::new(Fake::default());
        let hub = Arc::new(EventHub::new(2.try_into().unwrap()));
        let (stop, rx) = oneshot::channel();
        let task = tokio::spawn(server.serve(handler.clone(), hub.clone(), async {
            let _ = rx.await;
        }));
        Self {
            _dir: dir,
            path,
            handler,
            hub,
            stop,
            task,
        }
    }
    async fn client(&self) -> Client {
        Client::connect(&self.path).await.unwrap()
    }
}

#[tokio::test]
async fn the_configuration_of_a_device_steers_no_terminal() {
    let fx = Fixture::start(ServerOptions::default()).await;
    let mut client = fx.client().await.on_device("tablet".into());
    let view = client.config(None).await.unwrap();
    assert_eq!(view.file.text.as_deref(), Some("// a[2Jb\n{}"));
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn shutdown_control_listener_serves_again_at_the_same_private_path() {
    let dir = tempfile::tempdir().unwrap();
    let path = local::socket_path(dir.path());
    let server = Server::bind(&path, ServerOptions::default()).await.unwrap();
    let original = server.duplicate().unwrap();
    let handover = server.handover();
    let (stop, rx) = oneshot::channel();
    let task = tokio::spawn(server.serve(
        Arc::new(Fake::default()),
        Arc::new(EventHub::new(2.try_into().unwrap())),
        async {
            let _ = rx.await;
        },
    ));
    let mut client = Client::connect(&path).await.unwrap();
    client.call::<DaemonInfoMethod>(&Empty {}).await.unwrap();
    rustix::net::shutdown(&original, rustix::net::Shutdown::Both).unwrap();
    timeout(Duration::from_secs(10), async {
        loop {
            if let Ok(mut client) = Client::connect(&path).await {
                assert_eq!(
                    client
                        .call::<DaemonInfoMethod>(&Empty {})
                        .await
                        .unwrap()
                        .generation,
                    7
                );
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_ne!(
        rustix::fs::fstat(&original).unwrap().st_ino,
        rustix::fs::fstat(&*handover.lock().unwrap())
            .unwrap()
            .st_ino
    );
    stop.send(()).unwrap();
    task.await.unwrap().unwrap();
}

#[tokio::test]
async fn typed_calls_and_application_errors() {
    let fx = Fixture::start(ServerOptions::default()).await;
    let mut client = fx.client().await;
    let info = client.call::<DaemonInfoMethod>(&Empty {}).await.unwrap();
    assert_eq!(info.generation, 7);
    assert_eq!(info.started_at_ms, 1_700_000_000_000);
    // A daemon from before the field reports none; it reads as zero.
    let old: DaemonInfo =
        serde_json::from_str(r#"{"version":"0","generation":1,"features":[]}"#).unwrap();
    assert_eq!(old.started_at_ms, 0);
    let params = Apply {
        base_generation: 6,
        input: ConfigInput::Config("{}".into()),
        connection_policy: None,
        actor: None,
        account: None,
        base_dir: None,
    };
    let ClientError::Remote(conflict) = client.call::<ConfigApply>(&params).await.unwrap_err()
    else {
        panic!()
    };
    assert_eq!(conflict.code, -32001);
    assert_eq!(conflict.data.unwrap()["current_generation"], 7);
    let preview = client
        .call::<ConfigPlan>(&ConfigInput::Config("{}".into()).into())
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(preview.diff).unwrap(),
        serde_json::to_value(sample_plan()).unwrap()
    );
    let ClientError::Remote(error) = client
        .call::<ConfigPlan>(&ConfigInput::Patch("[]".into()).into())
        .await
        .unwrap_err()
    else {
        panic!()
    };
    assert_eq!(error.code, -32002);
    assert_eq!(
        error.data.unwrap()["diagnostics"],
        json!([
            {"line":2,"column":4,"path":"/0/tag","message":"Bad tag",
             "code":"config.invalid_value","params":{"line":2,"column":4,"path":"/0/tag"}},
            {"line":8,"column":7,"path":"/1","message":"Bad operation",
             "code":"config.invalid_value","params":{"line":8,"column":7,"path":"/1"}}
        ])
    );
    let raw = client
        .call_raw::<FlowsClose>(&CloseFlows {
            selection: CloseSelection::FlowId(23),
        })
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&raw).unwrap()["error"]["code"],
        -32003
    );
    assert!(raw.ends_with(b"\n"));
    let ClientError::Remote(unsupported) = client.call::<StateGet>(&Empty {}).await.unwrap_err()
    else {
        panic!()
    };
    assert_eq!(unsupported.code, -32004);
}

#[tokio::test]
async fn files_pass_with_their_requests() {
    #[cfg(windows)]
    {
        // The client and the daemon must have different handle tables.
        const PIPE: &str = "RIVULET_TEST_FILE_PIPE";
        if let Some(path) = std::env::var_os(PIPE) {
            timeout(
                Duration::from_secs(15),
                transfer_files(Client::connect(path).await.unwrap()),
            )
            .await
            .unwrap();
            return;
        }
        let fx = Fixture::start(ServerOptions::default()).await;
        let path = fx.path.clone();
        let result = tokio::task::spawn_blocking(move || {
            std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "files_pass_with_their_requests"])
                .env(PIPE, path)
                .status()
        })
        .await
        .unwrap()
        .unwrap();
        assert!(result.success());
    }
    #[cfg(unix)]
    {
        let fx = Fixture::start(ServerOptions::default()).await;
        transfer_files(fx.client().await).await;
    }
}

async fn transfer_files(mut client: Client) {
    let dir = tempfile::tempdir().unwrap();
    // Several requests in a row each get their own descriptor, in order.
    for round in 0..3 {
        let path = dir.path().join(format!("source{round}"));
        fs::write(&path, format!("content {round}")).unwrap();
        let source = fs::File::open(&path).unwrap();
        let send = TaildropSend {
            target: "peer".into(),
            name: "x".into(),
            ..TaildropSend::default()
        };
        let started = client
            .call_with_file::<TailscaleFileSend>(&send, Some(&source))
            .await
            .unwrap();
        assert_eq!(started.id, format!("content {round}"));
        // A request without a file in between.
        client.call::<DaemonInfoMethod>(&Empty {}).await.unwrap();
        let out = dir.path().join(format!("out{round}"));
        let dest = fs::File::create(&out).unwrap();
        let take = TaildropTake {
            name: format!("taken {round}"),
            ..TaildropTake::default()
        };
        let taken = client
            .call_with_file::<TailscaleFileTake>(&take, Some(&dest))
            .await
            .unwrap();
        assert_eq!(taken.size, 7);
        assert_eq!(fs::read_to_string(&out).unwrap(), format!("taken {round}"));
    }
    #[cfg(unix)]
    {
        let out = dir.path().join("package.dmg");
        let take = AppUpdateTake::default();
        assert_eq!(serde_json::to_value(&take).unwrap(), json!({}));
        client
            .call_with_file::<UpdateTake>(&take, Some(&fs::File::create(&out).unwrap()))
            .await
            .unwrap();
        assert_eq!(fs::read(&out).unwrap(), b"package");
        assert!(matches!(client.call::<UpdateTake>(&take).await,
        Err(ClientError::Remote(error)) if error.code == ErrorCode::InvalidParams as i32));
    }
    // Without a descriptor the request fails before the handler runs.
    let ClientError::Remote(error) = client
        .call::<TailscaleFileTake>(&TaildropTake {
            name: "y".into(),
            ..TaildropTake::default()
        })
        .await
        .unwrap_err()
    else {
        panic!()
    };
    assert_eq!(error.code, ErrorCode::InvalidParams as i32);
    #[cfg(unix)]
    assert!(error.message.contains("SCM_RIGHTS"), "{}", error.message);
    #[cfg(windows)]
    assert!(error.message.contains("file_handle"), "{}", error.message);
    // The descriptor is not part of the JSON.
    let schema = rivulet_control::protocol_schema();
    for name in ["TaildropSend", "TaildropTake"] {
        let properties = &schema["$defs"][name]["properties"];
        assert!(properties.is_object(), "{name}");
        assert!(properties.get("file").is_none(), "{name}");
    }
}

#[cfg(windows)]
#[tokio::test]
async fn disconnect_ends_file_passing_but_keeps_the_copy() -> io::Result<()> {
    use rivulet_windows::pipe::{FileAccess, PipeClient};
    use std::os::windows::io::{AsHandle, AsRawHandle};
    use tokio::net::windows::named_pipe::ServerOptions;

    let dir = tempfile::tempdir()?;
    let path = local::socket_path(dir.path());
    let mut server = ServerOptions::new()
        .first_pipe_instance(true)
        .reject_remote_clients(true)
        .create(&path)?;
    let mut client = local::connect(&path).await?;
    server.connect().await?;
    let peer = PipeClient::identify(server.as_handle())?;
    let file = tempfile::tempfile_in(dir.path())?;
    let handle = file.as_raw_handle() as u64;
    client.write_u64(handle).await?;
    let mut copy = peer.file(server.read_u64().await?, FileAccess::Write)?;

    // The process and the handle stay live after the connection goes away.
    drop(client);
    let end = timeout(Duration::from_secs(3), server.read_u8()).await?;
    assert!(
        matches!(end, Err(e) if matches!(e.kind(), io::ErrorKind::UnexpectedEof | io::ErrorKind::BrokenPipe))
    );
    assert!(peer.file(handle, FileAccess::Write).is_err());
    drop(file);
    std::io::Write::write_all(&mut copy, b"still open")?;
    assert_eq!(copy.metadata()?.len(), 10);
    Ok(())
}

#[cfg(windows)]
#[tokio::test]
async fn only_the_current_local_taildrop_request_can_use_a_file_handle() {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    let fx = Fixture::start(ServerOptions::default()).await;
    let mut pipe = BufReader::new(local::connect(&fx.path).await.unwrap());
    let path = fx._dir.path().join("source");
    fs::write(&path, b"contents").unwrap();
    let source = fs::File::open(&path).unwrap();
    let write = fs::OpenOptions::new().write(true).open(&path).unwrap();
    let overlapped = fs::OpenOptions::new()
        .read(true)
        .custom_flags(0x4000_0000)
        .open(&path)
        .unwrap();
    let handle = source.as_raw_handle() as usize;
    let send = |value: Value| {
        json!({
            "jsonrpc":"2.0", "id":1, "method":"tailscale.file.send", "file_handle":value,
            "params":{"target":"peer","filename":"x"}
        })
    };
    let mut nested = send(json!(handle));
    nested.as_object_mut().unwrap().remove("file_handle");
    nested["params"]["file_handle"] = handle.into();
    let batch = json!([
        send(json!(-1)), send(json!(0)), send(json!(u64::MAX)), send(json!("1")),
        send(json!(write.as_raw_handle() as usize)),
        send(json!(pipe.get_ref().as_raw_handle() as usize)),
        send(json!(overlapped.as_raw_handle() as usize)),
        nested,
        {"jsonrpc":"2.0","id":2,"method":"tailscale.file.take","file_handle":handle,"params":{"filename":"x"}},
        {"jsonrpc":"2.0","id":3,"method":"update.take","file_handle":write.as_raw_handle() as usize},
        {"jsonrpc":"2.0","id":4,"method":"daemon.info","file_handle":handle},
        send(json!(handle)),
        {"jsonrpc":"2.0","id":5,"method":"tailscale.file.send","params":{"target":"peer","filename":"x"}}
    ]);
    pipe.get_mut()
        .write_all(format!("{batch}\n").as_bytes())
        .await
        .unwrap();
    let replies = read_json(&mut pipe).await;
    let replies = replies.as_array().unwrap();
    assert_eq!(replies.len(), batch.as_array().unwrap().len());
    for (index, reply) in replies.iter().enumerate() {
        if index == replies.len() - 2 {
            assert_eq!(reply["result"]["id"], "contents", "{reply}");
        } else {
            assert_eq!(
                reply["error"]["code"],
                ErrorCode::InvalidParams as i32,
                "{reply}"
            );
        }
    }
    assert_eq!(source.metadata().unwrap().len(), 8);
    assert_eq!(fs::read(&path).unwrap(), b"contents");

    // SECURITY_ANONYMOUS cannot authorize even a valid handle in this process.
    let anonymous = tokio::net::windows::named_pipe::ClientOptions::new()
        .security_qos_flags(0)
        .open(&fx.path)
        .unwrap();
    let mut anonymous = BufReader::new(anonymous);
    anonymous
        .get_mut()
        .write_all(format!("{}\n", send(json!(handle))).as_bytes())
        .await
        .unwrap();
    assert_eq!(
        read_json(&mut anonymous).await["error"]["code"],
        ErrorCode::InvalidParams as i32
    );

    let mut remote = fx.client().await.on_device("tablet".into());
    assert!(
        matches!(remote.call_with_file::<TailscaleFileSend>(&TaildropSend::default(), Some(&source)).await,
        Err(ClientError::Io(e)) if e.kind() == io::ErrorKind::Unsupported)
    );
}

#[tokio::test]
async fn malformed_unknown_notifications_and_batch() {
    let fx = Fixture::start(ServerOptions::default()).await;
    let mut s = BufReader::new(local::connect(&fx.path).await.unwrap());
    s.get_mut()
        .write_all(
            br#"{
{"id":true,"method":"daemon.info","jsonrpc":"2.0"}
{"id":"x","method":"missing","jsonrpc":"2.0"}
{"id":2,"method":"config.apply","jsonrpc":"2.0","params":{}}
{"method":"daemon.info","jsonrpc":"2.0"}
[{"method":"daemon.info","jsonrpc":"2.0"},{"id":null,"method":"daemon.info","jsonrpc":"2.0"}]
"#,
        )
        .await
        .unwrap();
    for (id, code) in [
        (Value::Null, -32700),
        (Value::Null, -32600),
        (json!("x"), -32601),
        (json!(2), -32602),
    ] {
        let v = read_json(&mut s).await;
        assert_eq!(v["error"]["code"], code);
        assert_eq!(v["id"], id);
    }
    let batch = read_json(&mut s).await;
    assert_eq!(batch.as_array().unwrap().len(), 1);
    assert_eq!(batch[0]["result"]["version"], "fixture");
}

async fn read_json(s: &mut BufReader<local::Stream>) -> Value {
    let mut line = String::new();
    timeout(Duration::from_secs(3), s.read_line(&mut line))
        .await
        .unwrap()
        .unwrap();
    serde_json::from_str(&line).unwrap()
}

#[tokio::test]
async fn payload_limits_apply_in_both_directions() {
    let fx = Fixture::start(ServerOptions {
        message_limit: 256.try_into().unwrap(),
        reply_limit: 256.try_into().unwrap(),
        ..Default::default()
    })
    .await;
    let mut s = BufReader::new(local::connect(&fx.path).await.unwrap());
    let mut request = br#"{"id":1,"method":"daemon.info","jsonrpc":"2.0"}"#.to_vec();
    request.resize(256, b' ');
    s.get_mut().write_all(&request).await.unwrap();
    s.get_mut().write_all(b"\n").await.unwrap();
    assert_eq!(read_json(&mut s).await["id"], 1);
    request.push(b' ');
    s.get_mut().write_all(&request).await.unwrap();
    assert_eq!(read_json(&mut s).await["error"]["code"], -32005);
    assert_eq!(s.read(&mut [0]).await.unwrap(), 0);
    let mut client = fx.client().await;
    let ClientError::Remote(error) = client.config(None).await.unwrap_err() else {
        panic!()
    };
    assert_eq!(error.code, -32005);
    // Only the request whose reply did not fit fails.
    client.call::<DaemonInfoMethod>(&Empty {}).await.unwrap();
}

#[tokio::test]
async fn an_event_too_large_is_reported_lost_and_the_connection_stays() {
    let fx = Fixture::start(ServerOptions {
        message_limit: 256.try_into().unwrap(),
        reply_limit: 256.try_into().unwrap(),
        ..Default::default()
    })
    .await;
    let mut s = BufReader::new(local::connect(&fx.path).await.unwrap());
    s.get_mut()
        .write_all(b"{\"id\":1,\"method\":\"events.subscribe\",\"params\":{\"kinds\":[\"rule_set_updated\"]},\"jsonrpc\":\"2.0\"}\n")
        .await
        .unwrap();
    assert_eq!(read_json(&mut s).await["result"], json!({}));
    fx.hub.publish(1, Event::RuleSetUpdated("x".repeat(300)));
    fx.hub.publish(2, Event::RuleSetUpdated("small".into()));
    let lost = read_json(&mut s).await;
    assert_eq!(lost["method"], "events.notification");
    assert_eq!(lost["params"], json!({"lost": 1}));
    let next: Update = serde_json::from_value(read_json(&mut s).await["params"].take()).unwrap();
    assert!(matches!(
        next,
        Update::Event(Notice { generation: 2, event: Event::RuleSetUpdated(ref m), .. }) if m == "small"
    ));
}

#[tokio::test]
async fn sequential_requests_and_independent_connections() {
    let fx = Fixture::start(ServerOptions::default()).await;
    let mut s = BufReader::new(local::connect(&fx.path).await.unwrap());
    s.get_mut()
        .write_all(
            br#"{"id":1,"method":"mode.set","params":{"mode":"global"},"jsonrpc":"2.0"}
{"id":2,"method":"daemon.info","jsonrpc":"2.0"}
"#,
        )
        .await
        .unwrap();
    fx.handler.entered.notified().await;
    fx.client()
        .await
        .call::<DaemonInfoMethod>(&Empty {})
        .await
        .unwrap();
    assert_eq!(
        s.get_ref().try_read(&mut [0]).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    fx.handler.release.notify_one();
    assert_eq!(read_json(&mut s).await["id"], 1);
    assert_eq!(read_json(&mut s).await["id"], 2);
}

#[tokio::test]
async fn what_waits_for_the_network_holds_nothing_up() {
    let fx = Fixture::start(ServerOptions::default()).await;
    let mut s = BufReader::new(local::connect(&fx.path).await.unwrap());
    s.get_mut()
        .write_all(
            br#"{"id":1,"method":"insight.icon","params":{"service":"example.org"},"jsonrpc":"2.0"}
{"id":2,"method":"events.subscribe","params":{"kinds":["rule_set_updated"]},"jsonrpc":"2.0"}
"#,
        )
        .await
        .unwrap();
    fx.handler.entered.notified().await;
    assert_eq!(read_json(&mut s).await["id"], 2);
    fx.hub.publish(7, Event::RuleSetUpdated("ads".into()));
    assert_eq!(read_json(&mut s).await["method"], "events.notification");
    // A client that has said all it will still gets the answer.
    #[cfg(unix)]
    s.get_mut().shutdown().await.unwrap();
    fx.handler.release.notify_one();
    let icon = read_json(&mut s).await;
    assert_eq!(
        (&icon["id"], &icon["result"]["domain"]),
        (&json!(1), &json!("example.org"))
    );
}

#[tokio::test]
async fn filtered_subscription_reports_exact_loss_before_next_event() {
    let fx = Fixture::start(ServerOptions::default()).await;
    let stream = fx
        .client()
        .await
        .subscribe(Subscribe {
            kinds: vec![EventKind::RuleSetUpdated],
            device: None,
        })
        .await
        .unwrap();
    tokio::pin!(stream);
    let all = fx
        .client()
        .await
        .subscribe(Subscribe::default())
        .await
        .unwrap();
    tokio::pin!(all);
    // Both publishers and subscriptions share this single-thread runtime. No writer can drain mid-burst.
    for n in 0..5 {
        fx.hub.publish(n, Event::RuleSetUpdated(n.to_string()));
        fx.hub.publish(n, Event::ConfigApplied(applied(n)));
    }
    assert!(matches!(stream.next().await, Some(Ok(Update::Lost(3)))));
    for n in 3..5 {
        assert!(matches!(
            stream.next().await,
            Some(Ok(Update::Event(Notice { generation, event: Event::RuleSetUpdated(s), .. })))
                if s == n.to_string() && generation == n
        ));
    }
    assert!(matches!(all.next().await, Some(Ok(Update::Lost(8)))));
}

async fn next(
    stream: &mut (impl futures_util::Stream<Item = Result<Update, ClientError>> + Unpin),
) -> Notice {
    match stream.next().await {
        Some(Ok(Update::Event(notice))) => notice,
        other => panic!("{other:?}"),
    }
}

fn log(seq: u64, level: LogLevel) -> Event {
    Event::Log(LogEntry {
        seq,
        time_ms: 0,
        level,
        message: format!("entry {seq}"),
        event: None,
    })
}

#[tokio::test]
async fn log_and_traffic_events_are_only_sent_when_named() {
    let fx = Fixture::start(ServerOptions::default()).await;
    let subscribe = |kinds: Vec<EventKind>| async {
        fx.client()
            .await
            .subscribe(Subscribe {
                kinds,
                device: None,
            })
            .await
            .unwrap()
    };
    let all = subscribe(vec![]).await;
    let warn = subscribe(vec![EventKind::LogWarn]).await;
    let every = subscribe(vec![EventKind::Log, EventKind::Traffic]).await;
    tokio::pin!(all, warn, every);
    assert!(fx.hub.wants(EventKind::Log) && fx.hub.wants(EventKind::Traffic));
    let traffic = Event::Traffic(TrafficSample {
        point: TrafficPoint::default(),
        flows: Vec::new(),
    });
    // The fixture keeps two events per subscriber: read as they come.
    fx.hub.publish(7, traffic);
    fx.hub.publish(7, log(1, LogLevel::Debug));
    assert!(matches!(next(&mut every).await.event, Event::Traffic(_)));
    let n = next(&mut every).await;
    assert!(matches!(n.event, Event::Log(e) if e.seq == 1) && n.generation == 7);
    for (seq, level) in [
        (2, LogLevel::Error),
        (3, LogLevel::Info),
        (4, LogLevel::Warn),
    ] {
        fx.hub.publish(7, log(seq, level));
        assert!(matches!(next(&mut every).await.event, Event::Log(e) if e.seq == seq));
    }
    // A level filter passes that level and more severe ones.
    for seq in [2, 4] {
        assert!(matches!(next(&mut warn).await.event, Event::Log(e) if e.seq == seq));
    }
    // The default filter skips both streams.
    fx.hub.publish(8, Event::RuleSetUpdated("last".into()));
    let n = next(&mut all).await;
    assert!(matches!(n.event, Event::RuleSetUpdated(_)) && n.generation == 8);
}

#[tokio::test]
async fn nobody_wants_unnamed_streams() {
    let fx = Fixture::start(ServerOptions::default()).await;
    let none = fx.client().await.subscribe(Subscribe::default()).await;
    let _keep = none.unwrap();
    // Subscribing completes before the reply, so the hub knows it now.
    assert!(fx.hub.wants(EventKind::RuleSetUpdated));
    assert!(!fx.hub.wants(EventKind::Traffic));
    assert!(!fx.hub.wants(EventKind::Log));
}

#[test]
fn notices_carry_the_generation_beside_kind_and_data() {
    let notice = Notice {
        generation: 4,
        actor: None,
        account: None,
        event: Event::ConfigApplied(applied(4)),
    };
    let wire = serde_json::to_value(&notice).unwrap();
    assert_eq!(
        wire,
        json!({"generation": 4, "kind": "config_applied",
               "data": {"generation": 4, "source": "apply", "actor": "test"}})
    );
    let back: Notice = serde_json::from_value(wire).unwrap();
    assert!(matches!(back.event, Event::ConfigApplied(v) if v.generation == 4));
    // Daemons from before `source` sent the generation alone.
    let old: Notice = serde_json::from_value(
        json!({"generation": 4, "kind": "config_applied", "data": {"generation": 4}}),
    )
    .unwrap();
    assert!(matches!(old.event, Event::ConfigApplied(v) if v.source.is_none()));
}

#[cfg(unix)]
#[tokio::test]
async fn stale_live_and_non_socket_paths() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("run/s");
    let server = Server::bind(&path, Default::default()).await.unwrap();
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(
        Server::bind(&path, Default::default())
            .await
            .unwrap_err()
            .kind(),
        io::ErrorKind::AddrInUse
    );
    drop(server);
    assert!(!path.exists());
    drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
    drop(Server::bind(&path, Default::default()).await.unwrap());
    fs::write(&path, b"keep").unwrap();
    assert!(Server::bind(&path, Default::default()).await.is_err());
    assert_eq!(fs::read(&path).unwrap(), b"keep");
}

#[tokio::test]
async fn admission_and_graceful_shutdown() {
    let fx = Fixture::start(ServerOptions {
        connection_limit: 1.try_into().unwrap(),
        ..Default::default()
    })
    .await;
    let mut client = fx.client().await;
    let job = tokio::spawn(async move {
        client
            .call::<ModeSet>(&Mode {
                mode: "rule".into(),
                actor: None,
                account: None,
            })
            .await
            .unwrap();
        client
    });
    fx.handler.entered.notified().await;
    assert!(
        fx.client()
            .await
            .call::<DaemonInfoMethod>(&Empty {})
            .await
            .is_err()
    );
    fx.stop.send(()).unwrap();
    // A pipe's client connects to an instance or finds none waiting.
    timeout(Duration::from_secs(5), async {
        while Client::connect(&fx.path).await.is_ok() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    fx.handler.release.notify_one();
    let mut client = job.await.unwrap();
    fx.task.await.unwrap().unwrap();
    assert!(client.call::<DaemonInfoMethod>(&Empty {}).await.is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn other_users_are_refused() {
    let fx = Fixture::start(ServerOptions {
        local_users: rivulet_control::LocalUsers::new([
            rivulet_control::current_user().wrapping_add(1)
        ]),
        ..Default::default()
    })
    .await;
    assert!(
        fx.client()
            .await
            .call::<DaemonInfoMethod>(&Empty {})
            .await
            .is_err()
    );
}

/// The list and the console user, which here is whoever runs the tests or
/// nobody: the daemon's own user always gets in.
#[cfg(windows)]
#[tokio::test]
async fn the_pipe_belongs_to_one_server_and_its_users_can_change() {
    let users = rivulet_control::LocalUsers::current().with_console_user();
    let fx = Fixture::start(ServerOptions {
        local_users: users.clone(),
        ..Default::default()
    })
    .await;
    assert_eq!(
        Server::bind(&fx.path, Default::default())
            .await
            .unwrap_err()
            .kind(),
        io::ErrorKind::AddrInUse
    );
    let mut first = fx.client().await;
    first.call::<DaemonInfoMethod>(&Empty {}).await.unwrap();
    users.set([
        rivulet_control::current_user(),
        rivulet_control::resolve_user("Guest").unwrap_or_default(),
    ]);
    for _ in 0..20 {
        let mut client = fx.client().await;
        client.call::<DaemonInfoMethod>(&Empty {}).await.unwrap();
    }
    first.call::<DaemonInfoMethod>(&Empty {}).await.unwrap();
    fx.stop.send(()).unwrap();
    fx.task.await.unwrap().unwrap();
    drop(first);
    assert!(matches!(
        Client::connect(&fx.path).await,
        Err(ClientError::Io(e)) if e.kind() == io::ErrorKind::NotFound
    ));
}

#[tokio::test]
async fn shutdown_deadline() {
    let fx = Fixture::start(ServerOptions {
        shutdown_timeout: Duration::from_millis(10),
        ..Default::default()
    })
    .await;
    let mut client = fx.client().await;
    let job = tokio::spawn(async move {
        client
            .call::<ModeSet>(&Mode {
                mode: "rule".into(),
                actor: None,
                account: None,
            })
            .await
    });
    fx.handler.entered.notified().await;
    fx.stop.send(()).unwrap();
    timeout(Duration::from_secs(2), fx.task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(job.await.unwrap().is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn users_allowed_before_serving_open_the_socket() {
    let dir = tempfile::tempdir().unwrap();
    let socket_dir = dir.path().join("run");
    std::fs::create_dir(&socket_dir).unwrap();
    std::fs::set_permissions(&socket_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let path = socket_dir.join("s");
    let users = rivulet_control::LocalUsers::current();
    let server = Server::bind(
        &path,
        ServerOptions {
            local_users: users.clone(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    // The daemon applies its configuration between `bind` and `serve`.
    let me = rivulet_control::current_user();
    users.set([me, me.wrapping_add(1)]);
    let (stop, rx) = oneshot::channel::<()>();
    let task = tokio::spawn(server.serve(
        Arc::new(Fake::default()),
        Arc::new(EventHub::new(2.try_into().unwrap())),
        async {
            let _ = rx.await;
        },
    ));
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while mode(&path) != 0o666 && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(mode(&path), 0o666, "socket open to the allowed users");
    assert_eq!(mode(&socket_dir) & 0o011, 0o011, "directory searchable");
    stop.send(()).unwrap();
    task.await.unwrap().unwrap();
}

#[test]
fn checked_in_schema_matches_protocol() {
    let expected = format!(
        "{}\n",
        serde_json::to_string_pretty(&rivulet_control::protocol_schema()).unwrap()
    );
    assert!(
        include_str!("../schema/control.json") == expected,
        "Regenerate with cargo run -p rivulet-control --example export-schema > crates/control/schema/control.json"
    );
}

#[test]
fn checked_in_schema_words_match_protocol() {
    assert!(
        rivulet_control::SCHEMA_WORDS
            == rivulet_control::schema_words(&rivulet_control::protocol_schema()),
        "Regenerate with cargo run -p rivulet-control --example export-schema -- --words > crates/control/schema/words.txt"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn raw_client_preserves_original_bytes_and_rejects_mismatched_ids() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("raw");
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    let original = b"{ \"result\" : null, \"jsonrpc\": \"2.0\", \"id\" : 1 }\r\n";
    let peer = tokio::spawn(async move {
        let (s, _) = listener.accept().await.unwrap();
        let mut s = BufReader::new(s);
        assert_eq!(read_json(&mut s).await["id"], 1);
        s.get_mut().write_all(original).await.unwrap();
        assert_eq!(read_json(&mut s).await["id"], 2);
        s.get_mut().write_all(original).await.unwrap();
    });
    let mut client = Client::connect(path).await.unwrap();
    let params = Explain::from(ExplainSubject::FlowId(4));
    assert_eq!(
        client.call_raw::<RouteExplain>(&params).await.unwrap(),
        original
    );
    assert!(matches!(
        client.call::<RouteExplain>(&params).await,
        Err(ClientError::Protocol(_))
    ));
    peer.await.unwrap();
}

#[tokio::test]
async fn too_small_error_budget_is_rejected_before_binding() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("small");
    let options = ServerOptions {
        reply_limit: 4.try_into().unwrap(),
        ..Default::default()
    };
    assert_eq!(
        Server::bind(&path, options).await.unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
    assert!(!path.exists());
}

#[test]
fn optional_fields_sit_beside_the_original_parameters() {
    // Earlier clients' parameters still parse.
    let explain: Explain = serde_json::from_value(json!({"destination": "a.test:443"})).unwrap();
    assert!(matches!(explain.subject, ExplainSubject::Destination(_)));
    assert!(!explain.resolve && explain.network.is_none());
    let explain: Explain = serde_json::from_value(
        json!({"flow_id": 3, "network": "udp", "inbound": "in", "resolve": true}),
    )
    .unwrap();
    assert!(matches!(explain.subject, ExplainSubject::FlowId(3)));
    assert_eq!(explain.network, Some(Network::Udp));
    assert_eq!(
        serde_json::to_value(Explain::from(ExplainSubject::FlowId(3))).unwrap(),
        json!({"flow_id": 3})
    );
    let plan: PlanRequest = serde_json::from_value(json!({"patch": "[]"})).unwrap();
    assert!(matches!(plan.input, ConfigInput::Patch(_)) && plan.base_dir.is_none());
    let plan: PlanRequest =
        serde_json::from_value(json!({"config": "{}", "base_dir": "/etc/rivulet"})).unwrap();
    assert_eq!(plan.base_dir.as_deref(), Some("/etc/rivulet"));
    let rollback: Rollback = serde_json::from_value(json!({"generation": 4})).unwrap();
    assert!(rollback.connection_policy.is_none());
    // Older replies without the new fields still decode.
    let flow: Flow = serde_json::from_value(json!({
        "id": 1, "generation": 1, "inbound": "in", "source": "192.0.2.1:1",
        "destination": "a.test:443", "network": "tcp",
        "route": {"outbound": "a", "reason": "final"},
    }))
    .unwrap();
    assert_eq!(flow.state, FlowState::Established);
    // Unknown fields and ambiguous subjects are refused, as before.
    for bad in [
        json!({"destination": "a.test:443", "bogus": 1}),
        json!({"destination": "a.test:443", "flow_id": 1}),
        json!({"network": "udp"}),
    ] {
        assert!(
            serde_json::from_value::<Explain>(bad.clone()).is_err(),
            "{bad}"
        );
    }
    assert!(serde_json::from_value::<PlanRequest>(json!({"config": "{}", "patch": "[]"})).is_err());
    assert!(serde_json::from_value::<PlanRequest>(json!({"config": "{}", "extra": 1})).is_err());
    // A complete text previews as a write, not as an overlay; a write keeps
    // the current base directory.
    let plan: PlanRequest =
        serde_json::from_value(json!({"config": "{}", "target": "write"})).unwrap();
    assert_eq!(plan.target, Some(PlanTarget::Write));
    for bad in [
        json!({"config": "{}", "target": "overlay"}),
        json!({"config": "{}", "target": "write", "base_dir": "/etc/rivulet"}),
        json!({"patch": "[]", "target": "write", "base_dir": "/etc/rivulet"}),
    ] {
        assert!(
            serde_json::from_value::<PlanRequest>(bad.clone()).is_err(),
            "{bad}"
        );
    }
}

fn applied(generation: u64) -> rivulet_control::ConfigChange {
    rivulet_control::ConfigChange {
        generation,
        source: Some(HistorySource::Apply),
        actor: Some("test".into()),
        account: None,
        from_device: None,
    }
}

#[test]
fn reason_codes_are_additive_and_unknown_codes_keep_the_message() {
    use rivulet_control::types::LatencyError;
    use rivulet_core::reason::ReasonCode;

    let old = json!({"kind": "timeout", "message": "no response within 50 ms"});
    let error: LatencyError = serde_json::from_value(old.clone()).unwrap();
    assert!(error.details.is_none());
    assert_eq!(serde_json::to_value(error).unwrap(), old);

    let future: LatencyError = serde_json::from_value(json!({
        "kind": "timeout", "message": "no response within 50 ms",
        "code": "latency.future_stage", "params": {"timeout_ms": 50}
    }))
    .unwrap();
    assert_eq!(future.message, "no response within 50 ms");
    assert_eq!(
        future.details.as_ref().unwrap().code,
        ReasonCode::Unknown("latency.future_stage".into()),
    );
    assert_eq!(
        serde_json::to_value(future).unwrap()["code"],
        "latency.future_stage"
    );

    let conflict =
        serde_json::to_value(rivulet_control::RpcError::generation_conflict(42)).unwrap();
    assert_eq!(conflict["code"], ErrorCode::GenerationConflict as i32);
    assert_eq!(conflict["reason_code"], "rpc.generation_conflict");
    assert_eq!(conflict["data"], json!({"current_generation": 42}));
    assert_eq!(conflict["params"], json!({"current_generation": 42}));
}

#[test]
fn section_removal_has_a_binding_type_and_is_in_the_patch_source_schema() {
    let schema = rivulet_control::protocol_schema();
    let defs = &schema["$defs"];
    assert_eq!(
        defs["RemoveSectionPatch"]["properties"]["op"]["$ref"],
        "#/$defs/RemoveSectionOp"
    );
    assert_eq!(
        defs["RemoveSectionOp"]["oneOf"][0]["const"],
        "remove_section"
    );
    let options = defs["WritePatch"]["properties"]["patch"]["contentSchema"]["items"]["anyOf"]
        .as_array()
        .unwrap();
    assert!(
        options
            .iter()
            .any(|op| { op["properties"]["op"]["oneOf"][0]["const"] == "remove_section" })
    );
}

#[test]
fn subscription_parameter_typos_cannot_change_the_target_or_processing() {
    for (method, params) in [
        (
            "subscription.update",
            json!({"name":"feed","proflie":"other"}),
        ),
        ("subscription.parse", json!({"text":"source","proces":[]})),
    ] {
        let Err(error) = Request::parse(method, params) else {
            panic!("{method}")
        };
        assert_eq!(error.code, ErrorCode::InvalidParams as i32);
    }
}
