//! What large rule sets cost an iOS network extension, which is killed above
//! about 50 MB, counted by the allocator: downloading them, starting with
//! them, keeping them, and replacing them while the old ones are in use.
mod support;
use rivulet_control::{
    Handler,
    methods::{Reply, Request},
    types::{RuleSetResult, RuleSetStatus},
};
use rivulet_engine::{Engine, Platform, PlatformNetwork};
use serde_json::{Value, json};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
};
use support::*;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
/// What a block takes from the system's allocator.
fn size(layout: Layout) -> usize {
    layout.size().next_multiple_of(16)
}
// SAFETY: every call goes unchanged to `System`, which upholds the
// `GlobalAlloc` contract; the counters only add bookkeeping.
#[allow(unsafe_code)]
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: forwarded unchanged to the system allocator.
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            let live = LIVE.fetch_add(size(layout), Relaxed) + size(layout);
            PEAK.fetch_max(live, Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        // SAFETY: `p` came from `alloc` with this layout.
        unsafe { System.dealloc(p, layout) };
        LIVE.fetch_sub(size(layout), Relaxed);
    }
}
#[global_allocator]
static ALLOC: Counting = Counting;

/// One test at a time: they share the counters.
static ALONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Runs `work`; how far the heap rose above `base`, and what stayed.
async fn cost<T>(base: usize, work: impl Future<Output = T>) -> (T, usize, usize) {
    PEAK.store(LIVE.load(Relaxed), Relaxed);
    let result = work.await;
    let over = |n: &AtomicUsize| n.load(Relaxed).saturating_sub(base) >> 10;
    (result, over(&PEAK), over(&LIVE))
}

/// Serves the files of a directory without keeping them in memory, and
/// counts the requests.
async fn serve(dir: PathBuf) -> (SocketAddr, Arc<AtomicUsize>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let requests = Arc::new(AtomicUsize::new(0));
    let count = requests.clone();
    tokio::spawn(async move {
        while let Ok((mut io, _)) = listener.accept().await {
            let dir = dir.clone();
            count.fetch_add(1, Relaxed);
            tokio::spawn(async move {
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    head.push(io.read_u8().await.unwrap());
                }
                let head = String::from_utf8(head).unwrap();
                let name = head.split(' ').nth(1).unwrap().trim_start_matches('/');
                let mut file = tokio::fs::File::open(dir.join(name)).await.unwrap();
                let len = file.metadata().await.unwrap().len();
                let head =
                    format!("HTTP/1.1 200 X\r\ncontent-length: {len}\r\nconnection: close\r\n\r\n");
                io.write_all(head.as_bytes()).await.unwrap();
                let _ = tokio::io::copy(&mut file, &mut io).await;
            });
        }
    });
    (addr, requests)
}

/// Rule sets of these formats, `0`, `1`…, used by a traffic and a DNS rule.
fn config(server: SocketAddr, formats: &[String]) -> String {
    let names: Vec<_> = (0..formats.len()).map(|i| i.to_string()).collect();
    let set = |(i, format): (usize, &String)| {
        let mut set = json!({"name": i.to_string(), "type": "remote",
            "url": format!("http://{server}/{i}")});
        let (format, behavior) = format.split_once('/').unwrap_or((format, ""));
        set["format"] = format.into();
        if !behavior.is_empty() {
            set["behavior"] = behavior.into();
        }
        set
    };
    json!({
        "nodes": [{"type": "fake", "name": "a", "label": "a"}],
        "rule_sets": formats.iter().enumerate().map(set).collect::<Vec<_>>(),
        "rules": [
            {"ip_cidr": "127.0.0.0/8", "to": "direct"},
            {"rule_set": names, "to": "a"},
        ],
        "final": "direct",
        "dns": {
            "servers": [{"type": "udp", "name": "one", "server": "192.0.2.1"},
                        {"type": "udp", "name": "two", "server": "192.0.2.2"}],
            "rules": [{"rule_set": names, "server": "two"}],
            "final": "one",
        },
    })
    .to_string()
}

async fn started(dir: &TempDir, config: &str) -> Engine {
    started_with(&Hub::new(), dir, config).await
}
async fn started_with(hub: &Arc<Hub>, dir: &TempDir, config: &str) -> Engine {
    let mut options = listener_options(dir);
    options.platform = Some(Platform::new(
        Arc::new(|_| Ok(())),
        None,
        PlatformNetwork::default(),
    ));
    options.apply_ios_shape();
    Engine::start(hub.registry(), options, config)
        .await
        .unwrap()
}

async fn outbound(engine: &Engine, name: &str) -> Value {
    let request = Request::parse(
        "route.explain",
        json!({"destination": format!("{name}:443")}),
    )
    .unwrap();
    let Reply::RouteExplain(v) = engine.handle(request).await.unwrap() else {
        unreachable!()
    };
    v["route"]["outbound"].clone()
}

/// KiB of heap above an engine without rule sets.
#[derive(Debug)]
struct Cost {
    download: usize,
    start: usize,
    kept: usize,
    replace: usize,
    after: usize,
    gone: usize,
}

/// `files` are format and content; `change` makes the next version of one.
async fn measure(files: &[(String, PathBuf)], change: impl Fn(&Path), hit: &str) -> Cost {
    let served = tempfile::tempdir().unwrap();
    for (i, (_, path)) in files.iter().enumerate() {
        std::fs::copy(path, served.path().join(i.to_string())).unwrap();
    }
    let (server, _) = serve(served.path().to_owned()).await;
    let formats: Vec<_> = files.iter().map(|(format, _)| format.clone()).collect();
    let (empty, full) = (config(server, &[]), config(server, &formats));
    let empty = empty.replace(
        "{\"rule_set\":[],\"to\":\"a\"}",
        "{\"mode\":\"x\",\"to\":\"a\"}",
    );
    let empty = empty.replace("{\"rule_set\":[],", "{\"mode\":\"x\",");
    let dir = tempfile::tempdir().unwrap();
    let engine = started(&dir, &empty).await;
    let base = LIVE.load(Relaxed);
    engine.shutdown();
    drop(engine);
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    let (engine, download, _) = cost(base, started(&dir, &full)).await;
    assert_eq!(outbound(&engine, hit).await, "a");
    engine.shutdown();
    drop(engine);
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let hub = Hub::new();
    let (engine, start, kept) = cost(base, started_with(&hub, &dir, &full)).await;
    assert_eq!(outbound(&engine, hit).await, "a");
    // A connection that stays open does not keep the lists that decided on it.
    let (_, sink) = hub.sink("L1", None).await;
    let (_client, answer) = offer_stream(&hub, &sink, "in", domain(hit, 443));
    let _remote = hub.remote().await;
    assert!(matches!(outcome(answer).await, Outcome::Accepted(_)));
    for i in 0..files.len() {
        change(&served.path().join(i.to_string()));
    }
    let (list, replace, after) = cost(base, engine.update_rule_sets(&[])).await;
    for set in list.unwrap() {
        assert_eq!(set.result, Some(RuleSetResult::Updated), "{set:?}");
    }
    assert_eq!(outbound(&engine, hit).await, "a");
    assert_eq!(engine.flow_count(), 1);
    engine.shutdown();
    drop(engine);
    let wait = || tokio::time::sleep(std::time::Duration::from_millis(200));
    let (_, _, gone) = cost(base, wait()).await;
    Cost {
        download,
        start,
        kept,
        replace,
        after,
        gone,
    }
}

/// `RULE_SETS=surge-domain:/path,mihomo-yaml/domain:/path HIT=name`, and
/// `CHANGE=line` appended for the new version.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "for files of your own"]
async fn of_files() {
    let _one = ALONE.lock().await;
    let list = std::env::var("RULE_SETS").unwrap();
    let files: Vec<_> = list
        .split(',')
        .map(|one| one.split_once(':').unwrap())
        .map(|(format, path)| (format.to_owned(), PathBuf::from(path)))
        .collect();
    let line = std::env::var("CHANGE").unwrap_or_default();
    let change = |path: &Path| {
        use std::io::Write;
        let mut file = std::fs::File::options().append(true).open(path).unwrap();
        writeln!(file, "{line}").unwrap();
    };
    let cost = measure(&files, change, &std::env::var("HIT").unwrap()).await;
    println!("KiB {list}: {cost:?}");
}

/// Names like those of common lists, 21 characters long, no two alike.
fn name(i: usize) -> String {
    let word = i.wrapping_mul(0x9E37_79B9) & 0xffff_ffff;
    format!("{word:08x}.{:04x}.example", i / 50 % 0x1_0000)
}
fn write(dir: &TempDir, file: &str, lines: impl Iterator<Item = String>) -> PathBuf {
    use std::io::Write;
    let path = dir.path().join(file);
    let mut file = std::io::BufWriter::new(std::fs::File::create(&path).unwrap());
    for line in lines {
        writeln!(file, "{line}").unwrap();
    }
    path
}
fn append(line: &str) -> impl Fn(&Path) {
    move |path| {
        use std::io::Write;
        let mut file = std::fs::File::options().append(true).open(path).unwrap();
        writeln!(file, "{line}").unwrap();
    }
}

/// A blocking list, a list of sites reached directly and one of addresses,
/// each as large as the common ones, together.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn common_lists_fit_in_an_ios_extension() {
    let _one = ALONE.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let blocked = (0..220_000).map(|i| format!(".{}", name(i)));
    let blocked = write(&dir, "blocked", blocked);
    let direct = (0..110_000).map(|i| format!("  - '+.cn{}'", name(i)));
    let direct = std::iter::once("payload:".into()).chain(direct);
    let direct = write(&dir, "direct", direct);
    let addresses = (0..10_000).map(|i| format!("10.{}.{}.0/24", i / 200, i % 200));
    let addresses = write(&dir, "addresses", addresses);
    let files = [
        ("surge-domain".into(), blocked),
        ("mihomo-yaml/domain".into(), direct),
        ("mihomo-text/ipcidr".into(), addresses),
    ];
    // Another empty line is another version for each of them.
    let cost = measure(&files, append(""), &name(7)).await;
    println!("KiB: {cost:?}");
    assert!(cost.kept < 12 << 10, "in use: {cost:?}");
    let reading = cost.start.max(cost.download).saturating_sub(cost.kept);
    assert!(reading < 4 << 10, "reading them: {cost:?}");
    let replacing = cost.replace.saturating_sub(cost.kept);
    assert!(replacing < 12 << 10, "replacing them: {cost:?}");
    assert!(cost.after < cost.kept + (1 << 10), "after that: {cost:?}");
    assert!(cost.gone < 1 << 10, "when it ended: {cost:?}");
}

/// What does not fit is refused with the reason, without using the memory
/// first and without asking the server again on every start.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rule_set_beyond_the_memory_is_refused() {
    let _one = ALONE.lock().await;
    let served = tempfile::tempdir().unwrap();
    let small = write(&served, "small", std::iter::once(".small.example".into()));
    let large = write(&served, "0", (0..1_200_000).map(name));
    let (server, requests) = serve(served.path().to_owned()).await;
    let config = config(server, &["surge-domain".into()]);
    let dir = tempfile::tempdir().unwrap();
    let refused = |set: &RuleSetStatus| {
        assert_eq!(set.result, Some(RuleSetResult::Failed), "{set:?}");
        let why = set.details.as_ref().unwrap();
        assert_eq!(why.code.as_str(), "rule_set.too_large", "{set:?}");
        assert!(set.error.as_ref().unwrap().contains("memory"), "{set:?}");
        // Not again before its usual time, a day later.
        let wait = set.next_update_ms.unwrap() - set.checked_at_ms.unwrap();
        assert!(wait >= 24 * 3_600_000, "{set:?}");
    };
    for start in 0..2 {
        let base = LIVE.load(Relaxed);
        let (engine, peak, _) = cost(base, started(&dir, &config)).await;
        println!("start {start}: {peak} KiB");
        assert!(peak < 24 << 10, "start {start}: {peak} KiB");
        let list = engine.rule_sets().await;
        refused(&list[0]);
        assert_eq!(list[0].entries, 0);
        assert_eq!(requests.load(Relaxed), 1, "start {start}");
        engine.shutdown();
    }

    // The one in use stays when its next version does not fit.
    let dir = tempfile::tempdir().unwrap();
    std::fs::rename(&large, served.path().join("large")).unwrap();
    std::fs::rename(&small, &large).unwrap();
    let engine = started(&dir, &config).await;
    assert_eq!(outbound(&engine, "a.small.example").await, "a");
    std::fs::rename(served.path().join("large"), &large).unwrap();
    let base = LIVE.load(Relaxed);
    let (list, peak, _) = cost(base, engine.update_rule_sets(&[])).await;
    println!("update: {peak} KiB");
    assert!(peak < 24 << 10, "update: {peak} KiB");
    let list = list.unwrap();
    refused(&list[0]);
    assert_eq!(list[0].entries, 1);
    assert_eq!(outbound(&engine, "a.small.example").await, "a");
    engine.shutdown();
    drop(engine);

    // A downloaded one that no longer fits, as after an upgrade, is not
    // used, and not downloaded over and over either.
    let cache = std::fs::read_dir(dir.path().join("cache/rule-sets")).unwrap();
    let data = cache
        .map(|file| file.unwrap().path())
        .find(|path| path.extension().is_some_and(|e| e == "txt"))
        .unwrap();
    std::fs::copy(&large, &data).unwrap();
    std::fs::remove_file(data.with_extension("retry.json")).unwrap();
    let before = requests.load(Relaxed);
    for _ in 0..2 {
        let engine = started(&dir, &config).await;
        refused(&engine.rule_sets().await[0]);
        engine.shutdown();
    }
    assert_eq!(requests.load(Relaxed), before);
}
