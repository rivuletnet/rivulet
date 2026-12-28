//! The system may take half a minute over a name nobody has, such as the
//! `.local` one of a pairing code, and cannot be told to stop. Nobody waits
//! for it once the answer is there.
#![cfg(unix)]
// The system's lookup is replaced for this whole test program.
#![allow(unsafe_code)]
use rivulet_control::{Handler, methods::Request};
use rivulet_engine::{Engine, EngineOptions};
use serde_json::{Value, json};
use std::{
    ffi::{c_char, c_int, c_void},
    path::Path,
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

static ASKED: AtomicUsize = AtomicUsize::new(0);
const STUCK: Duration = Duration::from_secs(30);

/// Takes the place of the system's function of this name.
// SAFETY: it has the signature of POSIX, and as it fails nobody reads what
// `_found` points to.
#[unsafe(no_mangle)]
extern "C" fn getaddrinfo(
    _name: *const c_char,
    _service: *const c_char,
    _hints: *const c_void,
    _found: *mut *mut c_void,
) -> c_int {
    ASKED.fetch_add(1, Ordering::Relaxed);
    std::thread::sleep(STUCK);
    // `EAI_AGAIN` or its like: any but 0 is a failure.
    -3
}

fn ask(dir: &Path, method: &str, params: &Value) -> Value {
    let start = Instant::now();
    let path = |name: &str| dir.join(name).display().to_string();
    let text = rivulet_embed::offline_request(
        path("config.jsonc"),
        path("state"),
        path("cache"),
        method.into(),
        params.to_string(),
    );
    let took = start.elapsed();
    assert!(took < STUCK / 3, "{method} took {took:?}: {text}");
    serde_json::from_str(&text).unwrap()
}

#[test]
fn a_name_that_is_looked_up_for_long_keeps_nobody() {
    let (mac, phone) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let options = EngineOptions::new(mac.path().join("state"), mac.path().join("cache"));
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let engine = runtime
        .block_on(Engine::start(
            rivulet_embed::registry(),
            options,
            r#"{"final": "direct"}"#,
        ))
        .unwrap();
    let call = |method: &str, params: Value| {
        let request = Request::parse(method, params).unwrap();
        let reply = runtime.block_on(engine.handle(request));
        reply.and_then(|reply| reply.encode(method)).unwrap()
    };
    let join = || {
        let code = call("link.pair", json!({}))["code"].take();
        let joined = ask(
            phone.path(),
            "link.join",
            &json!({"code": code, "name": "Pixel"}),
        );
        assert!(joined["result"]["device"]["id"].is_string(), "{joined}");
    };
    let state = || {
        let mut status = ask(phone.path(), "link.status", &json!({}));
        status["result"]["devices"][0]["state"].take()
    };
    join();
    assert!(ASKED.load(Ordering::Relaxed) > 0, "a name was looked up");
    assert_eq!(state(), "idle");

    // Removed there while it was not connected: it shows once somebody looks.
    call("link.remove", json!({"device": "Pixel"}));
    assert_eq!(state(), "removed");

    // Nor does it take long to find nobody there.
    join();
    engine.shutdown();
    drop(runtime);
    assert_ne!(state(), "removed");
}
