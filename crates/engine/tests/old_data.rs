//! Frozen directories produced by each release. Generate only from an empty
//! temporary store and fake transports. Never copy a developer's installation.
mod support;

use rivulet_control::{
    EventKind, EventSource, Handler,
    methods::{Reply, Request},
    types::{DeviceUpdate, InsightServicesQuery, NetworkKind, TrafficQuery, TrafficResolution},
};
use rivulet_engine::{Clock, Engine, Platform, PlatformNetwork};
use rivulet_tun::{DefaultInterface, DefaultRoutes};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use support::*;
use tokio::io::AsyncWriteExt;

const NOW: u64 = 1_800_001_234_000;
const UPLOAD: &[u8] = b"fixture request";
const DOWNLOAD: &[u8] = b"fixture response";

fn samples() -> PathBuf {
    PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("tests/fixtures/releases")
}

fn copy(from: &Path, to: &Path) {
    if from.is_dir() {
        fs::create_dir_all(to).unwrap();
        for child in fs::read_dir(from).unwrap() {
            let child = child.unwrap();
            copy(&child.path(), &to.join(child.file_name()));
        }
    } else {
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::copy(from, to).unwrap();
    }
}

async fn call(engine: &Engine, method: &str, params: Value) -> Value {
    engine
        .handle(Request::parse(method, params).unwrap())
        .await
        .unwrap()
        .encode(method)
        .unwrap()
}

async fn open(dir: tempfile::TempDir) -> Fixture {
    let hub = Hub::new();
    let mut opts = options(&dir);
    opts.config_file = Some(dir.path().join("config.jsonc"));
    // There are no relative file references. Keep the temporary path out of history.
    opts.config_dir = None;
    opts.clock = Some(Clock(Arc::new(|| NOW)));
    let mut routes = DefaultRoutes {
        ipv4: Some(DefaultInterface {
            index: 0,
            name: "sample0".into(),
            gateway: Some("192.0.2.1".parse().unwrap()),
        }),
        ..DefaultRoutes::default()
    };
    routes.set_addresses(&["192.0.2.2".parse().unwrap()]);
    opts.platform = Some(Platform::new(
        Arc::new(|_| Ok(())),
        None,
        PlatformNetwork {
            routes,
            kind: Some(NetworkKind::Wifi),
            wifi_name: Some("Example".into()),
            subnets: vec!["192.0.2.0/24".parse().unwrap()],
            ..PlatformNetwork::default()
        },
    ));
    let engine = Engine::start_from_file(hub.registry(), opts).await.unwrap();
    Fixture { dir, hub, engine }
}

// Only persist the host's address book. The pair's throwaway TLS keys and
// the guest's list of local addresses must never enter the source tree.
async fn paired_book(target: &Path) {
    let peer = async || {
        let dir = tempfile::tempdir().unwrap();
        let mut opts = options(&dir);
        let file = dir.path().join("config.jsonc");
        fs::write(&file, r#"{"final":"direct"}"#).unwrap();
        opts.config_file = Some(file);
        let hub = Hub::new();
        let engine = Engine::start_from_file(hub.registry(), opts).await.unwrap();
        Fixture { dir, hub, engine }
    };
    let (host, guest) = (peer().await, peer().await);
    let code = call(&host.engine, "link.pair", json!({})).await;
    call(
        &guest.engine,
        "link.join",
        json!({"code":code["code"], "name":"Sample"}),
    )
    .await;
    call(
        &host.engine,
        "link.allow_manage",
        json!({"device":"Sample"}),
    )
    .await;
    copy(&host.dir.path().join("state/link/devices.json"), target);
    guest.stop().await;
    host.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "run scripts/generate-old-data.sh once per release"]
async fn generate() {
    let output = samples().join(env!("CARGO_PKG_VERSION"));
    assert!(!output.exists(), "never replace a released fixture");
    let dir = tempfile::tempdir().unwrap();
    let mut config = json!({
        "nodes":[{"type":"fake","name":"one","label":"one"},{"type":"fake","name":"two","label":"two"}],
        "groups":[{"name":"choose","type":"selector","members":["one","two"]}],
        "final":"one"
    });
    fs::write(
        dir.path().join("config.jsonc"),
        format!("// first\n{config}"),
    )
    .unwrap();
    fs::create_dir(dir.path().join("state")).unwrap();
    fs::write(dir.path().join("state/network-salt"), [42; 32]).unwrap();
    let f = open(dir).await;
    f.engine
        .set_device(DeviceUpdate {
            base_generation: f.engine.device_settings().generation,
            changes: json!({"inbounds":[{"type":"fake","name":"in","listen":"L1"}]})
                .as_object()
                .unwrap()
                .clone(),
        })
        .await
        .unwrap();
    config["final"] = json!("choose");
    call(
        &f.engine,
        "config.write",
        json!({"config":format!("// second\n{config}")}),
    )
    .await;
    f.engine.select("choose", "two").await.unwrap();
    let mut ends = f.engine.events().subscribe(&[EventKind::FlowClosed]);
    let (mut client, mut remote) = f.connect("L1", domain("video.example.com", 443)).await;
    client.write_all(UPLOAD).await.unwrap();
    read_exact(&mut remote.io, UPLOAD.len()).await;
    remote.io.write_all(DOWNLOAD).await.unwrap();
    read_exact(&mut client, DOWNLOAD.len()).await;
    client.shutdown().await.unwrap();
    remote.io.shutdown().await.unwrap();
    flow_end(&mut ends).await;
    f.engine.set_mode("global").await.unwrap();
    f.stop().await;
    fs::create_dir_all(samples()).unwrap();
    let staged = tempfile::tempdir_in(samples()).unwrap();
    for path in [
        "config.jsonc",
        "state/state-format",
        "state/device.jsonc",
        "state/runtime-state.json",
        "state/config-history.json",
        "state/config-versions",
        "state/traffic.json",
        "state/network-salt",
        "state/insight/current.bin",
    ] {
        copy(&f.dir.path().join(path), &staged.path().join(path));
    }
    paired_book(&staged.path().join("state/link/devices.json")).await;
    verify(staged.path()).await;
    fs::rename(staged.path(), output).unwrap();
}

async fn verify(source: &Path) {
    let dir = tempfile::tempdir().unwrap();
    copy(source, dir.path());
    // Traffic uses wall time, independently of the insight clock. Move
    // only the bucket times on the disposable copy inside its retention.
    let path = dir.path().join("state/traffic.json");
    let mut traffic: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    for (i, quarter) in traffic["quarters"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .rev()
        .enumerate()
    {
        quarter["time_ms"] = json!((now / 900_000 - 1 - i as u64) * 900_000);
    }
    fs::write(path, serde_json::to_vec(&traffic).unwrap()).unwrap();
    // A successful first read alone could mask a destructive migration or
    // an incompatible rewrite on shutdown.
    let first = open(dir).await;
    check(&first.engine).await;
    first.stop().await;
    let f = open(first.dir).await;
    let history = check(&f.engine).await;
    let path = f.dir.path().join("config.jsonc");
    let current = fs::read(&path).unwrap();
    for (index, comment) in [(0, "// first"), (1, "// second")] {
        call(
            &f.engine,
            "config.rollback",
            json!({"profile":"默认","generation":history[index]["generation"]}),
        )
        .await;
        assert!(fs::read_to_string(&path).unwrap().starts_with(comment));
    }
    assert_eq!(fs::read(path).unwrap(), current);
    f.stop().await;
}

async fn check(e: &Engine) -> Value {
    assert_eq!(e.device_settings().settings["inbounds"][0]["listen"], "L1");
    assert_eq!(e.selected("choose").as_deref(), Some("two"));
    assert_eq!(e.mode(), "global");
    assert_eq!(e.snapshot().config().value()["final"], "choose");
    let history = call(e, "config.history", json!({"profile":"默认"})).await;
    assert_eq!(history.as_array().unwrap().len(), 2, "{history}");
    let revisions = e.revisions().await;
    assert_eq!(revisions.len(), 3);
    assert_eq!(revisions[0].snapshot.config["final"], "one");
    assert_eq!(revisions[2].snapshot.config["final"], "choose");
    assert_eq!(
        revisions[1].source,
        Some(rivulet_control::types::HistorySource::Device)
    );
    let links = call(e, "link.status", json!({})).await;
    assert_eq!(links["devices"].as_array().unwrap().len(), 1);
    assert_eq!(links["devices"][0]["name"], "Sample", "{links}");
    assert_eq!(links["devices"][0]["access"]["manage"], true);
    let Reply::TrafficHistoryMethod(traffic) = e
        .handle(Request::TrafficHistoryMethod(TrafficQuery {
            resolution: TrafficResolution::QuarterHour,
            ..Default::default()
        }))
        .await
        .unwrap()
    else {
        panic!()
    };
    let sum = traffic
        .points
        .iter()
        .filter_map(|p| p.outbounds.get("two"))
        .fold((0, 0), |(up, down), n| {
            (up + n.uploaded_bytes, down + n.downloaded_bytes)
        });
    assert_eq!(sum, (UPLOAD.len() as u64, DOWNLOAD.len() as u64));
    let Reply::InsightServicesMethod(services) = e
        .handle(Request::InsightServicesMethod(
            InsightServicesQuery::default(),
        ))
        .await
        .unwrap()
    else {
        panic!()
    };
    let row = services
        .rows
        .iter()
        .find(|r| r.key.name.as_deref() == Some("example.com"))
        .expect("saved service");
    assert_eq!(row.counts.flows, 1);
    assert_eq!(row.counts.downloaded_bytes, DOWNLOAD.len() as u64);
    history
}

#[tokio::test]
async fn opens_every_release() {
    let mut dirs: Vec<_> = fs::read_dir(samples())
        .unwrap()
        .map(|p| p.unwrap().path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    assert!(!dirs.is_empty());
    for dir in dirs {
        eprintln!("Opening {}", dir.display());
        verify(&dir).await;
    }
}

fn backups(path: &Path) -> Vec<PathBuf> {
    let prefix = format!(
        "{}.unreadable-",
        path.file_name().unwrap().to_string_lossy()
    );
    fs::read_dir(path.parent().unwrap())
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
        .map(|entry| entry.path())
        .collect()
}

#[tokio::test]
async fn a_bad_file_still_allows_edits_and_a_second_start() {
    for (name, bad) in [
        ("state-format", "bad"),
        ("runtime-state.json", "{"),
        ("runtime-state.json", r#"{"version":99}"#),
        ("overlays.json", "{"),
        ("overlays.json", r#"{"version":99,"overlays":{}}"#),
        ("config-history.json", "{"),
        ("config-versions/默认/index.json", "{"),
        ("link/unconfirmed.json", "{"),
        ("profile selection", r#"{"version":99,"name":"work"}"#),
    ] {
        let dir = tempfile::tempdir().unwrap();
        copy(&samples().join("0.6.0"), dir.path());
        let path = if name == "profile selection" {
            // The profile catalog resolves the parent before logging the backup.
            // TEMP can use a short name or different casing on Windows.
            let profiles = dir.path().canonicalize().unwrap().join("profiles");
            fs::create_dir(&profiles).unwrap();
            let anchor = dir.path().join("config.jsonc");
            fs::copy(&anchor, profiles.join("work.jsonc")).unwrap();
            rivulet_engine::select_profile(&anchor, "work").unwrap();
            fs::read_dir(profiles)
                .unwrap()
                .flatten()
                .find(|e| e.file_name().to_string_lossy().starts_with(".current-"))
                .unwrap()
                .path()
        } else {
            let relative: PathBuf = name.split('/').collect();
            dir.path().join("state").join(relative)
        };
        fs::write(&path, bad).unwrap();
        let f = open(dir).await;
        let copies = backups(&path);
        assert_eq!(copies.len(), 1, "{name}");
        let logs = f.engine.logs(&Default::default());
        let log = logs
            .entries
            .iter()
            .find(|entry| entry.message.contains(&*copies[0].to_string_lossy()))
            .unwrap_or_else(|| panic!("no recovery warning for {name}: {logs:?}"));
        if name == "link/unconfirmed.json" {
            assert_eq!(log.level, rivulet_control::types::LogLevel::Error);
        }
        if name == "profile selection" {
            call(&f.engine, "profile.switch", json!({"name":"work"})).await;
            call(&f.engine, "profile.switch", json!({"name":"默认"})).await;
            assert!(path.is_file());
        }
        if name.ends_with("index.json") {
            let history = call(&f.engine, "config.history", json!({"profile":"默认"})).await;
            assert_eq!(history[0]["generation"], 1);
            assert_eq!(history[1]["generation"], 3);
            call(
                &f.engine,
                "config.rollback",
                json!({"profile":"默认","generation":1}),
            )
            .await;
            assert!(
                fs::read_to_string(f.dir.path().join("config.jsonc"))
                    .unwrap()
                    .starts_with("// first")
            );
        }
        let text = fs::read_to_string(f.dir.path().join("config.jsonc")).unwrap();
        let changed = format!("// edited\n{text}");
        call(&f.engine, "config.write", json!({"config":changed})).await;
        f.engine.select("choose", "one").await.unwrap();
        f.stop().await;
        let f = open(f.dir).await;
        assert_eq!(
            f.engine.selected("choose").as_deref(),
            Some("one"),
            "{name}"
        );
        assert_eq!(
            fs::read_to_string(f.dir.path().join("config.jsonc")).unwrap(),
            changed
        );
        assert_eq!(fs::read_to_string(&copies[0]).unwrap(), bad);
        assert_eq!(backups(&path), copies);
        f.stop().await;
    }
}

#[tokio::test]
async fn failed_handover_leaves_the_old_engine_and_its_files_alone() {
    use rivulet_engine::upgrade::{Inheritance, InheritanceSlot, Parcel};
    let dir = tempfile::tempdir().unwrap();
    copy(&samples().join("0.6.0"), dir.path());
    let f = open(dir).await;
    let old = f.engine.begin_handover().await.unwrap();
    let mut descriptors = Parcel::new();
    let offer = old.offer(&mut descriptors).unwrap();
    let mut opts = options(&f.dir);
    opts.inherit = Some(InheritanceSlot::new(
        Inheritance::from_offer(offer, &mut descriptors).unwrap(),
    ));
    opts.hold_inbounds = true;
    opts.config_file = Some(f.dir.path().join("config.jsonc"));
    let path = opts.state_dir.join("runtime-state.json");
    fs::write(&path, "{").unwrap();
    assert!(
        Engine::start_from_file(Hub::new().registry(), opts)
            .await
            .is_err()
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), "{");
    assert!(backups(&path).is_empty());
    old.resume();
    f.engine.select("choose", "one").await.unwrap();
    f.stop().await;
}
