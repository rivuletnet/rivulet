//! Standby: no inbound listens, endpoints are placeholders, nothing captures;
//! it lasts across restarts, and resuming builds everything again.
mod support;
use rivulet_control::{
    Handler,
    methods::{Reply, Request},
    types::{Empty, Selection, Standby},
};
use rivulet_core::component::ComponentKind::Endpoint;
use rivulet_engine::Engine;
use serde_json::json;
use support::*;

fn config() -> String {
    json!({
        "nodes": [{"type": "fake", "name": "out", "label": "out"}],
        "endpoints": [{"type": "fake", "name": "ep", "listen": "E1", "label": "ep"}],
        "final": "out",
    })
    .to_string()
}

async fn info(engine: &Engine) -> rivulet_control::types::DaemonInfo {
    let Reply::DaemonInfoMethod(info) = engine
        .handle(Request::DaemonInfoMethod(Empty {}))
        .await
        .unwrap()
    else {
        unreachable!()
    };
    info
}

async fn status(engine: &Engine, name: &str) -> String {
    let Reply::StateGet(state) = engine.handle(Request::StateGet(Empty {})).await.unwrap() else {
        unreachable!()
    };
    state
        .components
        .into_iter()
        .find(|c| c.tag == name)
        .unwrap_or_else(|| panic!("no component {name}"))
        .status
}

async fn set(engine: &Engine, standby: bool) -> Standby {
    let Reply::StandbySet(reply) = engine
        .handle(Request::StandbySet(Standby { standby }))
        .await
        .unwrap()
    else {
        unreachable!()
    };
    reply
}

async fn capture(engine: &Engine) -> rivulet_control::types::CaptureStatus {
    let Reply::CaptureGet(status) = engine.handle(Request::CaptureGet(Empty {})).await.unwrap()
    else {
        unreachable!()
    };
    status
}

#[tokio::test]
async fn shutdown_keeps_the_endpoint_for_the_last_message() {
    let f = start_listening(&config()).await;
    f.hub.sink("L1", None).await;
    f.hub.sink("E1", None).await;
    let local = f.hub.running("L1").unwrap();
    let endpoint = f.hub.running("E1").unwrap();

    f.engine.release_network();
    assert!(!f.engine.is_accepting());
    assert_eq!(*f.hub.stopped_listening.lock().unwrap(), [local]);
    f.engine.leave_links().await;
    f.engine.stop_accepting();
    assert_eq!(*f.hub.stopped_listening.lock().unwrap(), [local, endpoint]);
}

#[tokio::test]
async fn standby_stops_inbounds_and_endpoints_and_resuming_starts_them() {
    let f = start_listening(&config()).await;
    let (inbound_run, _) = f.hub.sink("L1", None).await;
    let (endpoint_run, _) = f.hub.sink("E1", None).await;
    let endpoint = f.instance(Endpoint, "ep");
    let (mut client, _remote) = f.connect("L1", domain("example.com", 80)).await;
    let generation = f.engine.generation();

    assert_eq!(set(&f.engine, true).await, Standby { standby: true });
    f.hub.wait_stopped(inbound_run).await;
    f.hub.wait_stopped(endpoint_run).await;
    assert_eq!(f.hub.running("L1"), None);
    assert_eq!(f.hub.running("E1"), None);
    // The connection through the stopped inbound is closed.
    assert!(read_to_end(&mut client).await.is_empty());
    assert_eq!(f.engine.flow_count(), 0);
    let daemon = info(&f.engine).await;
    assert!(daemon.standby);
    assert_eq!(daemon.active_since_ms, None);
    assert!(daemon.listeners.is_empty(), "{:?}", daemon.listeners);
    assert_eq!(status(&f.engine, "ep").await, "unavailable");
    assert_ne!(f.instance(Endpoint, "ep"), endpoint);
    let captured = capture(&f.engine).await;
    assert!(captured.standby);
    assert_ne!(captured.actual.system_proxy, Some(true));
    assert_ne!(captured.actual.tun, Some(true));
    // One device generation; asking again changes nothing.
    assert_eq!(f.engine.generation(), generation + 1);
    assert_eq!(set(&f.engine, true).await, Standby { standby: true });
    assert_eq!(f.engine.generation(), generation + 1);

    // A restart keeps standby.
    let f = f.restart(&config()).await;
    assert!(f.engine.standby().standby);
    assert!(info(&f.engine).await.listeners.is_empty());
    assert_eq!(f.hub.running("L1"), None);
    assert_eq!(f.hub.running("E1"), None);
    assert_eq!(status(&f.engine, "ep").await, "unavailable");

    // The clock of its start and of its return tell apart.
    tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    assert_eq!(set(&f.engine, false).await, Standby { standby: false });
    f.hub.sink("L1", None).await;
    f.hub.sink("E1", None).await;
    let resumed = info(&f.engine).await;
    assert!(!resumed.standby);
    assert!(resumed.active_since_ms > Some(resumed.started_at_ms));
    assert_eq!(status(&f.engine, "ep").await, "running");
    assert!(!capture(&f.engine).await.standby);
    // Resuming removed the setting rather than writing `false`.
    let device = std::fs::read_to_string(f.dir.path().join("state/device.jsonc")).unwrap();
    assert!(!device.contains("standby"), "{device}");
    let (mut client, mut remote) = f.connect("L1", domain("example.com", 80)).await;
    use tokio::io::AsyncWriteExt;
    client.write_all(b"again").await.unwrap();
    assert_eq!(read_exact(&mut remote.io, 5).await, b"again");
}

#[tokio::test]
async fn config_changes_on_standby_build_no_inbound() {
    let f = start_listening(&config()).await;
    let (inbound_run, _) = f.hub.sink("L1", None).await;
    let (endpoint_run, _) = f.hub.sink("E1", None).await;
    set(&f.engine, true).await;
    f.hub.wait_stopped(inbound_run).await;
    f.hub.wait_stopped(endpoint_run).await;
    f.engine
        .set_device(rivulet_control::types::DeviceUpdate {
            base_generation: f.engine.generation(),
            changes: json!({"inbounds": [
                {"type": "fake", "name": "in", "listen": "L1"},
                {"type": "fake", "name": "in2", "listen": "L2"},
            ]})
            .as_object()
            .unwrap()
            .clone(),
        })
        .await
        .unwrap();
    f.apply(
        &json!({
            "nodes": [{"type": "fake", "name": "out", "label": "out", "rev": 2}],
            "endpoints": [{"type": "fake", "name": "ep", "listen": "E2", "label": "ep"}],
            "final": "out",
        })
        .to_string(),
        None,
    )
    .await
    .unwrap();
    assert!(f.engine.standby().standby);
    assert!(info(&f.engine).await.listeners.is_empty());
    for listen in ["L1", "L2", "E1", "E2"] {
        assert_eq!(f.hub.running(listen), None, "{listen}");
    }
    set(&f.engine, false).await;
    for listen in ["L1", "L2", "E2"] {
        f.hub.sink(listen, None).await;
    }
}

/// A node chosen while stopped is the one it goes on with, also after the
/// kernel itself was started again meanwhile.
#[tokio::test]
async fn a_node_chosen_on_standby_is_used_from_the_start() {
    let config = json!({
        "nodes": [
            {"type": "fake", "name": "a", "label": "a"},
            {"type": "fake", "name": "b", "label": "b"},
        ],
        "groups": [{"type": "selector", "name": "pick", "members": ["a", "b"]}],
        "final": "pick",
    })
    .to_string();
    let picked = async |engine: &Engine| {
        let Reply::StateGet(state) = engine.handle(Request::StateGet(Empty {})).await.unwrap()
        else {
            unreachable!()
        };
        state.selectors["pick"].clone()
    };
    let f = start_listening(&config).await;
    set(&f.engine, true).await;
    assert_eq!(picked(&f.engine).await, "a");
    f.engine
        .handle(Request::SelectorSelect(Selection {
            replaced: None,
            group: "pick".into(),
            member: "b".into(),
            connection_policy: None,
        }))
        .await
        .unwrap();
    assert_eq!(picked(&f.engine).await, "b");
    let f = f.restart(&config).await;
    assert_eq!(picked(&f.engine).await, "b");
    set(&f.engine, false).await;
    f.hub.sink("L1", None).await;
    let (_client, remote) = f.connect("L1", domain("example.com", 80)).await;
    assert_eq!(remote.name, "b");
}
