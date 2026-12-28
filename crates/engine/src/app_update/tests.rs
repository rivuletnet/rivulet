use super::*;
use boring::{
    pkey::{Id, PKey, Private},
    sign::Signer,
};
use rivulet_config::rules::HttpUrl;
use rivulet_control::types::Empty;
use serde_json::json;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};

const DATA: &[u8] = b"this is the release";

struct Feed {
    key: PKey<Private>,
    address: String,
    requests: Arc<Mutex<Vec<String>>>,
    response: Arc<Mutex<Response>>,
}

#[derive(Default)]
struct Response {
    manifest: Option<Signed>,
    package: Vec<u8>,
    disconnect: bool,
    stall: bool,
    ignore_range: bool,
    bad_range: bool,
}

impl Feed {
    async fn new() -> Self {
        Self::with_redirect_host("localhost").await
    }

    async fn with_redirect_host(host: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let feed = Self {
            key: PKey::generate(Id::ED25519).unwrap(),
            address: address.clone(),
            requests: Arc::default(),
            response: Arc::default(),
        };
        let address = address.replace("127.0.0.1", host);
        let requests = feed.requests.clone();
        let response = feed.response.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let mut io = BufReader::new(stream);
                let mut request = String::new();
                while !request.ends_with("\r\n\r\n") {
                    if io.read_line(&mut request).await.unwrap() == 0 {
                        break;
                    }
                }
                let path = request.split_whitespace().nth(1).unwrap();
                requests.lock().unwrap().push(request.clone());
                let (header, body, stall) = {
                    let response = response.lock().unwrap();
                    if response.disconnect {
                        continue;
                    }
                    let redirect =
                        |target: &str| (format!("302 Found\r\nLocation: {target}"), vec![], false);
                    match path {
                        "/latest/update.json" => redirect("/hop"),
                        "/hop" => redirect(&format!("{address}/cdn/feed")),
                        "/latest/update.json.sig" => redirect("/cdn/signature"),
                        "/cdn/feed" | "/cdn/signature" => {
                            if let Some(signed) = &response.manifest {
                                let data = if path == "/cdn/feed" {
                                    &signed.bytes
                                } else {
                                    &signed.signature
                                };
                                ("200 OK".into(), data.clone(), false)
                            } else {
                                ("404 Not Found".into(), vec![], false)
                            }
                        }
                        "/latest/app.bin" => redirect(&format!("{address}/storage/asset")),
                        "/storage/asset" => {
                            let offset = request
                                .lines()
                                .find_map(|s| s.strip_prefix("range: bytes="))
                                .and_then(|s| s.strip_suffix('-'))
                                .map(|s| s.parse::<usize>().unwrap());
                            let data = &response.package;
                            if let Some(n) = offset.filter(|_| !response.ignore_range) {
                                let start = n + usize::from(response.bad_range);
                                (
                                    format!(
                                        "206 Partial Content\r\nContent-Range: bytes {start}-{}/{}",
                                        data.len() - 1,
                                        data.len()
                                    ),
                                    data[n..].to_vec(),
                                    false,
                                )
                            } else {
                                ("200 OK".into(), data.clone(), response.stall)
                            }
                        }
                        _ => panic!("unexpected URL {path}"),
                    }
                };
                let _ = io
                    .write_all(
                        format!(
                            "HTTP/1.1 {header}\r\nContent-Length: {}\r\n\r\n",
                            body.len()
                        )
                        .as_bytes(),
                    )
                    .await;
                let _ = io.write_all(if stall { &body[..6] } else { &body }).await;
                if stall {
                    tokio::spawn(async move {
                        let _ = io.read_line(&mut String::new()).await;
                    });
                }
            }
        });
        feed.publish("10.0.0", now_ms() / 1000);
        feed
    }

    fn source(&self) -> Source {
        let mut key = [0; 32];
        self.key.raw_public_key(&mut key).unwrap();
        Source {
            platform: "test",
            url: HttpUrl::parse(&format!("{}/latest/update.json", self.address)).unwrap(),
            keys: vec![[1; 32], key],
        }
    }

    fn updates(&self, dir: &Path) -> Arc<Updates> {
        Updates::open(dir, Weak::new(), false, Some(self.source()))
    }

    fn publish(&self, version: &str, published: u64) {
        let sha256: String = rivulet_tls::crypto::sha256(&[DATA])
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let bytes = serde_json::to_vec(&json!({
            "version": version, "published": published, "summary": "new", "future": true,
            "artifacts": {"test": {"filename":"app.bin", "size":DATA.len(), "sha256": sha256, "minimum_os":"test", "kernel":{"size":DATA.len(),"sha256":sha256}, "extra":{}}, "future":42}
        })).unwrap();
        let signature = Signer::new_without_digest(&self.key)
            .unwrap()
            .sign_oneshot_to_vec(&bytes)
            .unwrap();
        *self.response.lock().unwrap() = Response {
            manifest: Some(Signed { bytes, signature }),
            package: DATA.to_vec(),
            ..Default::default()
        };
    }
}

async fn do_job(updates: &Arc<Updates>, job: Job) -> AppUpdate {
    let cancel = updates.begin(job, false).unwrap();
    updates.run(job, cancel).await;
    updates.status()
}

#[tokio::test]
async fn signed_redirected_download_and_restart_reverify_every_byte() {
    let feed = Feed::new().await;
    let dir = tempfile::tempdir().unwrap();
    let updates = feed.updates(dir.path());
    assert!(updates.status().daily);
    updates.set(false).unwrap();
    let available = do_job(&updates, Job::Check).await;
    assert_eq!(available.phase, Phase::Available, "{available:?}");
    let due = updates.state.lock().unwrap().record.due;
    assert!(due >= now_ms() + DAY - 1000);
    let old = updates.dir.join("verified-old");
    fs::write(&old, DATA).unwrap();
    let saved = do_job(&updates, Job::Download).await;
    assert_eq!(saved.phase, Phase::Ready, "{saved:?}");
    assert!(!old.exists());
    let path = saved.path.unwrap();
    assert_eq!(fs::read(&path).unwrap(), DATA);
    let restarted = feed.updates(dir.path());
    assert_eq!(restarted.state.lock().unwrap().record.due, due);
    assert!(!restarted.status().daily);
    assert_eq!(do_job(&restarted, Job::Restore).await.phase, Phase::Ready);
    let mut corrupt = DATA.to_vec();
    corrupt[0] ^= 1;
    fs::write(&path, corrupt).unwrap();
    let changed = do_job(&feed.updates(dir.path()), Job::Restore).await;
    assert_eq!(changed.phase, Phase::Available);
    assert!(changed.path.is_none());
    let requests = feed.requests.lock().unwrap();
    assert_eq!(requests.len(), 7);
    for request in requests.iter() {
        assert!(request.contains("user-agent: Rivulet\r\n"));
        assert!(!request.contains(env!("CARGO_PKG_VERSION")));
        assert!(!request.to_lowercase().contains("cookie"));
    }
}

#[tokio::test]
async fn bad_signature_before_json_and_tampered_package() {
    let feed = Feed::new().await;
    let dir = tempfile::tempdir().unwrap();
    let updates = feed.updates(dir.path());
    for signature in [true, false] {
        feed.publish("1.0.0", now_ms() / 1000);
        {
            let mut response = feed.response.lock().unwrap();
            let signed = response.manifest.as_mut().unwrap();
            if signature {
                signed.signature[0] ^= 1;
            } else {
                signed.bytes[0] ^= 1;
            }
        }
        let failed = do_job(&updates, Job::Check).await;
        assert_eq!(failed.error.as_deref(), Some("invalid update signature"));
        assert!(failed.release.is_none());
    }
    assert!(updates.state.lock().unwrap().record.due >= now_ms() + 2 * DAY - 1000);
    feed.publish("1.0.0", now_ms() / 1000);
    do_job(&updates, Job::Check).await;
    feed.response.lock().unwrap().package[1] ^= 1;
    let failed = do_job(&updates, Job::Download).await;
    assert_eq!(failed.phase, Phase::Failed);
    assert!(failed.path.is_none());
    assert!(failed.error.unwrap().contains("SHA-256"));
    assert_eq!(
        do_job(&feed.updates(dir.path()), Job::Restore).await.phase,
        Phase::Failed
    );
}

#[tokio::test]
async fn rejects_downgrades_and_future_dates_but_accepts_quiet_releases() {
    let feed = Feed::new().await;
    let dir = tempfile::tempdir().unwrap();
    let updates = feed.updates(dir.path());
    let now = now_ms() / 1000;
    for (version, published) in [("0.0.0", now), ("9.0.0", now + 7200), ("1.02.0", now)] {
        feed.publish(version, published);
        assert_eq!(do_job(&updates, Job::Check).await.phase, Phase::Failed);
    }
    feed.publish(env!("CARGO_PKG_VERSION"), now);
    assert_eq!(do_job(&updates, Job::Check).await.phase, Phase::Current);
    feed.response.lock().unwrap().manifest = None;
    assert_eq!(do_job(&updates, Job::Check).await.phase, Phase::Unpublished);
    feed.publish("1.10.0", now - 365 * 86400);
    assert_eq!(do_job(&updates, Job::Check).await.phase, Phase::Available);
    feed.publish("1.9.0", now);
    let kept = do_job(&updates, Job::Check).await;
    assert_eq!(kept.phase, Phase::Available);
    assert_eq!(kept.release.unwrap().version, "1.10.0");
    assert!(kept.error.unwrap().contains("older"));
}

#[tokio::test]
async fn disconnected_check_only_recovers_an_authenticated_cache() {
    let feed = Feed::new().await;
    let dir = tempfile::tempdir().unwrap();
    let updates = feed.updates(dir.path());
    do_job(&updates, Job::Check).await;
    let ready = do_job(&updates, Job::Download).await;
    feed.response.lock().unwrap().disconnect = true;
    let offline = do_job(&updates, Job::Check).await;
    assert_eq!(offline.phase, Phase::Ready);
    assert_eq!(offline.path, ready.path);
    assert!(offline.error.is_some());
    {
        let mut s = updates.state.lock().unwrap();
        s.record.signed.as_mut().unwrap().signature[0] ^= 1;
        updates.save(&s.record).unwrap();
    }
    let failed = do_job(&updates, Job::Check).await;
    assert_eq!(failed.phase, Phase::Failed);
    assert!(failed.release.is_none() && failed.path.is_none());
}

#[tokio::test]
async fn failed_check_keeps_verified_release_across_restart_and_allows_install() {
    let feed = Feed::new().await;
    let dir = tempfile::tempdir().unwrap();
    let updates = feed.updates(dir.path());
    do_job(&updates, Job::Check).await;
    let ready = do_job(&updates, Job::Download).await;
    feed.response.lock().unwrap().manifest = None;
    let missing = do_job(&updates, Job::Check).await;
    assert_eq!(missing.phase, Phase::Ready);
    assert_eq!(missing.path, ready.path);
    assert_eq!(missing.release, ready.release);
    assert_eq!(missing.downloaded, DATA.len() as u64);
    assert!(missing.error.as_ref().unwrap().contains("404"));

    let restarted = feed.updates(dir.path());
    restarted.launch.set(|_| Ok(())).unwrap();
    let restored = do_job(&restarted, Job::Restore).await;
    assert_eq!(restored.phase, Phase::Ready);
    assert_eq!(restored.error, missing.error);
    assert_eq!(restored.path, ready.path);
    restarted.install().await.unwrap();
    fs::write(restarted.dir.join("install-error"), "Setup failed").unwrap();
    assert_eq!(restarted.status().phase, Phase::Failed);
    assert!(restarted.install().await.is_err());
    feed.publish("11.0.0", now_ms() / 1000);
    feed.response
        .lock()
        .unwrap()
        .manifest
        .as_mut()
        .unwrap()
        .signature[0] ^= 1;
    let retry = do_job(&restarted, Job::Check).await;
    assert_eq!(retry.phase, Phase::Ready);
    assert_eq!(retry.error.as_deref(), Some("invalid update signature"));
    assert_eq!(retry.release, ready.release);
    assert_eq!(retry.path, ready.path);
    restarted.install().await.unwrap();
    assert_eq!(
        feed.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.contains("GET /storage/asset "))
            .count(),
        1
    );

    restarted
        .interactive
        .set(|r| (r.version == "10.0.0").then(|| PathBuf::from("Setup.exe")))
        .unwrap();
    let interactive = restarted.status();
    assert_eq!(interactive.phase, Phase::Ready);
    assert_eq!(interactive.path.as_deref(), Some("Setup.exe"));
    assert_eq!(
        interactive.reason_code.as_deref(),
        Some("update.license_changed")
    );
    assert!(interactive.error.is_none());
    assert!(restarted.install().await.is_err());

    fs::write(ready.path.unwrap(), [0; DATA.len()]).unwrap();
    let damaged = do_job(&restarted, Job::Check).await;
    assert_eq!(damaged.phase, Phase::Available);
    assert!(damaged.path.is_none());
    assert!(restarted.install().await.is_err());
    let cold = feed.updates(dir.path());
    let available = do_job(&cold, Job::Check).await;
    assert_eq!(available.phase, Phase::Available);
    assert_eq!(available.release, ready.release);
    assert!(available.error.is_some());
    feed.publish("11.0.0", now_ms() / 1000);
    let next = do_job(&cold, Job::Check).await;
    assert_eq!(next.phase, Phase::Available);
    assert_eq!(next.release.unwrap().version, "11.0.0");
    assert!(next.error.is_none());
}

#[tokio::test]
async fn cancel_mid_body_resume_through_redirects_and_validate_range() {
    let feed = Feed::new().await;
    let dir = tempfile::tempdir().unwrap();
    for ignore in [false, true] {
        let subdir = dir.path().join(ignore.to_string());
        let updates = feed.updates(&subdir);
        let release = do_job(&updates, Job::Check).await.release.unwrap();
        feed.response.lock().unwrap().stall = true;
        let part = updates.dir.join(format!("{}.part", release.sha256));
        updates.start(Job::Download, false);
        tokio::time::timeout(Duration::from_secs(5), async {
            while !part.metadata().is_ok_and(|m| m.len() == 6) {
                tokio::task::yield_now().await;
            }
            assert_eq!(updates.status().phase, Phase::Downloading);
            updates
                .answer(Request::UpdateCancel(Empty {}))
                .await
                .unwrap();
            while updates.status().phase == Phase::Downloading {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(updates.status().phase, Phase::Available);
        assert!(updates.status().path.is_none());
        {
            let mut response = feed.response.lock().unwrap();
            response.stall = false;
            response.bad_range = true;
            response.ignore_range = false;
        }
        let restarted = feed.updates(&subdir);
        assert_eq!(do_job(&restarted, Job::Download).await.phase, Phase::Failed);
        assert_eq!(fs::read(&part).unwrap(), &DATA[..6]);
        {
            let mut response = feed.response.lock().unwrap();
            response.ignore_range = ignore;
            response.bad_range = false;
        }
        let saved = do_job(&restarted, Job::Download).await;
        assert_eq!(saved.phase, Phase::Ready, "{saved:?}");
        assert_eq!(fs::read(saved.path.unwrap()).unwrap(), DATA);
        for request in feed.requests.lock().unwrap().iter().rev().take(2) {
            assert!(request.contains("range: bytes=6-"), "{request}");
        }
    }
}

#[tokio::test]
async fn insufficient_space_stops_before_requesting_the_package() {
    let feed = Feed::new().await;
    let dir = tempfile::tempdir().unwrap();
    let source = feed.source();
    let tag = Tag::new("test").unwrap();
    let system = System::new().unwrap();
    let signed = source.fetch(system.road(), &tag).await.unwrap().unwrap();
    let package = source.verify(&signed, now_ms() / 1000).unwrap().unwrap();
    let error = files::download(dir.path(), &package, system.road(), &tag, 1, |_| {})
        .await
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::StorageFull);
    assert_eq!(feed.requests.lock().unwrap().len(), 5);
}

#[tokio::test]
async fn no_source_has_no_side_effects() {
    let dir = tempfile::tempdir().unwrap();
    let updates = Updates::open(dir.path(), Weak::new(), false, None);
    for method in ["status", "check", "download", "set", "cancel"] {
        let method = format!("update.{method}");
        let params = if method == "update.set" {
            json!({"daily":true})
        } else {
            json!({})
        };
        let request = Request::parse(&method, params).unwrap();
        assert!(!rivulet_control::viewable(&request));
        assert!(rivulet_control::manageable(&method, &request).is_err());
        let result = updates
            .answer(request)
            .await
            .unwrap()
            .encode(&method)
            .unwrap();
        assert_eq!(result["phase"], "no_source");
        assert_eq!(result["daily"], false);
    }
    assert!(!updates.dir.exists());
}

#[tokio::test]
async fn automatic_prefetch_requires_unmetered_wifi_and_an_awake_phone() {
    use crate::{EngineOptions, Platform, PlatformNetwork, Registry};
    use rivulet_control::{EventKind, EventSource, Update};
    let feed = Feed::with_redirect_host("127.0.0.1").await;
    let dir = tempfile::tempdir().unwrap();
    let mut options = EngineOptions::new(dir.path().join("state"), dir.path().join("cache"));
    let network = |kind, unmetered| PlatformNetwork {
        kind: Some(kind),
        unmetered,
        ..Default::default()
    };
    options.platform = Some(Platform::new(
        Arc::new(|_| Ok(())),
        None,
        network(NetworkKind::Cellular, false),
    ));
    let engine = Engine::start(Registry::new(), options, r#"{"final":"direct"}"#)
        .await
        .unwrap();
    let mut events = engine.events().subscribe(&[EventKind::UpdateChanged]);
    let updates = Updates::open(
        dir.path(),
        Arc::downgrade(&engine.inner),
        true,
        Some(feed.source()),
    );
    updates.state.lock().unwrap().record.due = 0;
    updates.schedule(&engine.inner, now_ms());
    assert_eq!(updates.status().phase, Phase::Unchecked);
    updates.saving.store(false, Ordering::Relaxed);
    let wait = async |phase| {
        tokio::time::timeout(Duration::from_secs(10), async {
            while updates.status().phase != phase {
                assert_ne!(
                    updates.status().phase,
                    Phase::Failed,
                    "{:?}",
                    updates.status()
                );
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    };
    updates.schedule(&engine.inner, now_ms());
    wait(Phase::Available).await;
    let Update::Event(notice) = events.recv().await else {
        panic!()
    };
    assert!(matches!(notice.event,Event::UpdateChanged(s) if s.phase == Phase::Checking));
    for (kind, free) in [(NetworkKind::Cellular, true), (NetworkKind::Wifi, false)] {
        engine.platform_network_changed(network(kind, free));
        assert!(updates.schedule(&engine.inner, now_ms()).is_none());
        assert_eq!(updates.status().phase, Phase::Available);
    }
    let release = updates.status().release.unwrap();
    let part = updates.dir.join(format!("{}.part", release.sha256));
    feed.response.lock().unwrap().stall = true;
    engine.platform_network_changed(network(NetworkKind::Wifi, true));
    updates.schedule(&engine.inner, now_ms());
    tokio::time::timeout(Duration::from_secs(5), async {
        while !part.metadata().is_ok_and(|m| m.len() == 6) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    engine.platform_network_changed(network(NetworkKind::Cellular, false));
    updates.conditions_changed(&engine.inner);
    wait(Phase::Available).await;
    updates.schedule(&engine.inner, now_ms());
    assert_eq!(updates.status().phase, Phase::Available);
    feed.response.lock().unwrap().stall = false;
    engine.platform_network_changed(network(NetworkKind::Wifi, true));
    updates.schedule(&engine.inner, now_ms());
    wait(Phase::Ready).await;
    let requests = feed.requests.lock().unwrap();
    assert_eq!(requests.len(), 9);
    assert!(requests.last().unwrap().contains("range: bytes=6-"));
    updates.schedule(&engine.inner, now_ms());
    assert_eq!(updates.status().phase, Phase::Ready);
    engine.shutdown();
}

#[tokio::test]
async fn neither_web_accounts_nor_paired_managers_can_update() {
    use crate::{EngineOptions, Registry};
    use rivulet_control::{ErrorCode, Handler, Origin};
    let dir = tempfile::tempdir().unwrap();
    let options = EngineOptions::new(dir.path().join("state"), dir.path().join("cache"));
    let engine = Engine::start(Registry::new(), options, r#"{"final":"direct"}"#)
        .await
        .unwrap();
    for (method, params) in [
        (
            "daemon.update",
            json!({"binary":"App.app/Contents/Helpers/rivulet"}),
        ),
        ("update.install", json!({})),
        ("update.check", json!({})),
        ("update.download", json!({})),
        ("update.take", json!({})),
        ("update.cancel", json!({})),
        ("update.set", json!({"daily":false})),
    ] {
        let request = Request::parse(method, params.clone()).unwrap();
        let error = engine
            .handle_from(request, Origin::Account)
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden as i32);
        let peer = rivulet_control::FromDevice {
            id: "peer".into(),
            viewer: None,
            base_generation: 1,
            base_member: None,
            change: "test".into(),
            taken_back: false,
        };
        let error = rivulet_control::manage(&engine, "peer", peer, method, params.clone())
            .await
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden as i32);
        for manages in [false, true] {
            let error = rivulet_control::view(&engine, "peer", manages, method, params.clone())
                .await
                .unwrap_err();
            assert_eq!(error.code, ErrorCode::Forbidden as i32);
        }
    }
    engine.shutdown();
}

#[cfg(unix)]
#[tokio::test]
async fn take_copies_only_ready_bytes_and_truncates_a_corrupt_transfer() {
    let feed = Feed::new().await;
    let dir = tempfile::tempdir().unwrap();
    let updates = feed.updates(dir.path());
    let out = dir.path().join("user.dmg");
    let writable = || fs::File::options().write(true).open(&out).unwrap();
    fs::write(&out, [0; 64]).unwrap();
    assert!(updates.take(writable()).await.is_err());
    do_job(&updates, Job::Check).await;
    let path = do_job(&updates, Job::Download).await.path.unwrap();
    assert!(updates.take(fs::File::open(&out).unwrap()).await.is_err());
    assert!(
        updates
            .take(fs::File::open("/dev/null").unwrap())
            .await
            .is_err()
    );
    assert!(
        updates
            .take(fs::File::options().write(true).open(&path).unwrap())
            .await
            .is_err()
    );
    feed.response.lock().unwrap().manifest = None;
    assert_eq!(do_job(&updates, Job::Check).await.phase, Phase::Ready);
    updates.take(writable()).await.unwrap();
    assert_eq!(fs::read(&out).unwrap(), DATA);
    assert_eq!(fs::read(&path).unwrap(), DATA);
    for bad in [vec![1; DATA.len()], vec![2; 3], vec![3; DATA.len() + 1]] {
        fs::write(&path, bad).unwrap();
        updates.take(writable()).await.unwrap_err();
        assert_eq!(fs::metadata(&out).unwrap().len(), 0);
    }
}

#[tokio::test]
async fn restart_reauthenticates_the_release_and_both_files_before_install() {
    let feed = Feed::new().await;
    let dir = tempfile::tempdir().unwrap();
    let updates = feed.updates(dir.path());
    do_job(&updates, Job::Check).await;
    let path = do_job(&updates, Job::Download).await.path.unwrap();
    let restarted = feed.updates(dir.path());
    let package = restarted.authenticated().unwrap();
    let seal = package.kernel.unwrap();
    let private = dir.path().join("copied-kernel");
    fs::write(&private, DATA).unwrap();
    seal.check(&mut fs::File::open(&private).unwrap()).unwrap();
    let mut fake = DATA.to_vec();
    fake[0] ^= 1;
    fs::write(&private, &fake).unwrap();
    assert!(seal.check(&mut fs::File::open(&private).unwrap()).is_err());
    assert_eq!(restarted.installer().unwrap().version, "10.0.0");
    fs::write(&path, &fake).unwrap();
    assert!(restarted.installer().is_err());
    updates
        .launch
        .set(|_| panic!("unverified installer launched"))
        .unwrap();
    assert!(updates.install().await.is_err());
    let status = updates.status();
    assert_eq!(status.phase, Phase::Failed);
    assert!(status.path.is_none());
    assert!(status.error.unwrap().contains("SHA-256"));
    fs::write(&path, DATA).unwrap();
    #[cfg(unix)]
    {
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&private, &path).unwrap();
        assert!(restarted.installer().is_err());
        fs::remove_file(&path).unwrap();
        fs::write(&path, DATA).unwrap();
    }
    let mut record = restarted.state.lock().unwrap();
    record.record.signed.as_mut().unwrap().bytes[0] ^= 1;
    restarted.save(&record.record).unwrap();
    assert!(feed.updates(dir.path()).authenticated().is_err());
    for version in ["0.0.1", env!("CARGO_PKG_VERSION"), "9.9.9"] {
        feed.publish(version, now_ms() / 1000);
        record.record.signed = feed.response.lock().unwrap().manifest.clone();
        restarted.save(&record.record).unwrap();
        assert!(feed.updates(dir.path()).authenticated().is_err());
    }
}
