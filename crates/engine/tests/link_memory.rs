//! What following costs a phone in memory: a kept connection, a check that
//! finds nothing new, and a download. The host runs in another process, and
//! the C allocator is asked, which also serves BoringSSL. A phone's network
//! extension may use about 50 MB for everything.
#![cfg(all(target_os = "linux", target_env = "gnu"))]
mod support;
use rivulet_control::{Handler, methods::Request};
use rivulet_engine::{Engine, Platform, PlatformNetwork};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    },
    time::Duration,
};
use support::*;

const NODES: usize = 500;
const FILE: usize = 12 << 20;

async fn call(engine: &Engine, method: &str, params: Value) -> Value {
    let reply = engine.handle(Request::parse(method, params).unwrap()).await;
    reply.and_then(|reply| reply.encode(method)).unwrap()
}

async fn started(dir: &Path, config: &Value, phone: bool) -> Engine {
    let path = dir.join("rivulet.jsonc");
    std::fs::write(&path, config.to_string()).unwrap();
    let mut options = rivulet_engine::EngineOptions::new(dir.join("state"), dir.join("cache"));
    options.config_dir = Some(dir.into());
    options.config_file = Some(path);
    if phone {
        let network = PlatformNetwork::default();
        options.platform = Some(Platform::new(Arc::new(|_| Ok(())), None, network));
        options.apply_phone_shape();
        options.apply_ios_shape();
    }
    Engine::start_from_file(Hub::new().registry(), options)
        .await
        .unwrap()
}

fn node(i: usize) -> Value {
    let name = format!("node {i}");
    json!({"type": "fake", "name": name, "label": name, "password": "x".repeat(64)})
}

#[test]
#[ignore = "the host's process, started by the other test"]
fn host() {
    let dir = tempfile::tempdir().unwrap();
    // Mostly remarks: what is measured is the file, not its names.
    let remark = format!("# {}\n", "x".repeat(97));
    let text = format!("a.example\n{}", remark.repeat(FILE / 100));
    std::fs::write(dir.path().join("big.txt"), text).unwrap();
    let nodes: Vec<_> = (0..NODES).map(node).collect();
    let config = json!({
        "nodes": nodes, "final": "node 0",
        "rule_sets": [{"type": "local", "name": "big", "format": "surge-domain", "path": "big.txt"}],
    });
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let engine = started(dir.path(), &config, false).await;
        let code = call(&engine, "link.pair", json!({})).await;
        println!("\ncode {}", code["code"].as_str().unwrap());
        std::io::stdout().flush().unwrap();
        // Until the other test ends.
        tokio::task::spawn_blocking(|| std::io::stdin().read_to_end(&mut Vec::new()))
            .await
            .unwrap()
            .unwrap();
    });
}

#[allow(unsafe_code)]
fn in_use() -> usize {
    // SAFETY: takes no arguments and only reads the allocator's counters.
    let info = unsafe { libc::mallinfo2() };
    info.uordblks + info.hblkhd
}

/// Runs `work` and tells how far memory rose above what it was before, and
/// what stayed.
async fn cost<T>(work: impl Future<Output = T>) -> (T, usize, usize) {
    let before = in_use();
    let (peak, done) = (
        Arc::new(AtomicUsize::new(0)),
        Arc::new(AtomicBool::new(false)),
    );
    let watch = {
        let (peak, done) = (peak.clone(), done.clone());
        std::thread::spawn(move || {
            while !done.load(Relaxed) {
                peak.fetch_max(in_use(), Relaxed);
                std::thread::sleep(Duration::from_micros(200));
            }
        })
    };
    let result = work.await;
    done.store(true, Relaxed);
    watch.join().unwrap();
    let over = |now: usize| now.saturating_sub(before) >> 10;
    (result, over(peak.load(Relaxed)), over(in_use()))
}

#[tokio::test]
async fn following_costs_a_phone_little_memory() {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "host", "--ignored", "--nocapture"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let code = BufReader::new(child.stdout.as_mut().unwrap())
        .lines()
        .map_while(Result::ok)
        .find_map(|line| line.strip_prefix("code ").map(str::to_owned))
        .expect("the host shows a code");
    let dir = tempfile::tempdir().unwrap();
    let phone = started(
        dir.path(),
        &json!({"nodes": [node(0)], "final": "node 0"}),
        true,
    )
    .await;
    let (joined, pairing, _) = cost(call(
        &phone,
        "link.join",
        json!({"code": code, "follow": true}),
    ))
    .await;
    let device = joined["device"]["id"].clone();
    let follow = |name: &str| json!({"device": device, "profile": "默认", "name": name});
    let (_, first, _) = cost(call(&phone, "follow.start", follow("Mac"))).await;
    // Once more, with the file here already: what checking it costs, as with
    // any configuration that has such a rule set.
    let (_, checked, _) = cost(call(&phone, "follow.start", follow("again"))).await;
    call(&phone, "profile.switch", json!({"name": "Mac"})).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let (status, check, _) = cost(call(&phone, "follow.update", json!({}))).await;
    assert_eq!(status["state"], "current", "{status}");
    let allow = json!({"device": device});
    let (_, _, kept) = cost(async {
        call(&phone, "link.allow", allow).await;
        for _ in 0..100 {
            let status = call(&phone, "link.status", json!({})).await;
            if status["devices"][0]["state"] == "connected" {
                tokio::time::sleep(Duration::from_millis(300)).await;
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("not connected");
    })
    .await;
    // Closing stdin ends the host. Keep reading until its test runner finishes.
    assert!(child.wait_with_output().unwrap().status.success());
    println!(
        "KiB over what was there: pairing {pairing}, first version with a 12 MiB file {first}, \
         of that checking it {checked}, a check {check}, a kept connection {kept}"
    );
    assert!(kept < 512, "a kept connection: {kept} KiB");
    assert!(check < 4 << 10, "a check: {check} KiB");
    assert!(pairing < 4 << 10, "pairing: {pairing} KiB");
    let download = first.saturating_sub(checked);
    assert!(download < 8 << 10, "downloading: {download} KiB");
}
