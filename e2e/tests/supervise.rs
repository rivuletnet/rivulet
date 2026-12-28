//! `rivulet supervise`: restarts after a hang and a crash, backs off and
//! gives up, and tries again on SIGHUP. Without a TUN inbound there is
//! nothing to restore in the network; `service.rs` covers that as root.
mod support;
use rustix::process::{Pid, kill_process};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use support::*;

const SLOW: Duration = Duration::from_secs(30);

fn status(daemon: &Daemon) -> Value {
    std::fs::read(daemon.path("state/supervisor.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(Value::Null)
}

fn wait_for(daemon: &Daemon, what: &str, mut condition: impl FnMut(&Value) -> bool) -> Value {
    let deadline = Instant::now() + SLOW;
    loop {
        let s = status(daemon);
        if condition(&s) {
            return s;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {what}: {s}\n{}",
            daemon.log()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn kernel(s: &Value) -> Option<i32> {
    s["kernel_pid"].as_i64().map(|p| p as i32)
}

fn alive(pid: i32) -> bool {
    // Signal 0 only checks; a reaped child is gone.
    rustix::process::test_kill_process(Pid::from_raw(pid).unwrap()).is_ok()
}

fn running(s: &Value) -> bool {
    s["state"] == "running" && kernel(s).is_some()
}

/// Waits up to `limit` for `pid` to be gone.
fn gone_within(pid: i32, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    while alive(pid) {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    true
}

#[test]
fn the_kernel_stops_when_its_supervisor_is_killed() {
    let mut daemon = listening(&standard_profile(json!([]))).supervise(&[]);
    let pid = kernel(&wait_for(&daemon, "the kernel to answer", running)).unwrap();
    assert!(daemon.socket().exists());
    // SIGKILL: the supervisor cannot stop the kernel itself.
    daemon.signal(Signal::KILL);
    daemon.wait_exit(SLOW);
    assert!(
        gone_within(pid, Duration::from_secs(5)),
        "the kernel {pid} outlived its supervisor"
    );
    // It stopped as on SIGTERM, which removes the control socket; SIGKILL
    // would have left it.
    assert!(!daemon.socket().exists(), "the kernel did not stop cleanly");
}

#[test]
fn dropping_the_harness_stops_the_supervisor_and_its_kernel() {
    let daemon = listening(&standard_profile(json!([]))).supervise(&[]);
    let pid = kernel(&wait_for(&daemon, "the kernel to answer", running)).unwrap();
    let supervisor = daemon.pid() as i32;
    drop(daemon);
    assert!(!alive(supervisor));
    assert!(
        gone_within(pid, Duration::from_secs(5)),
        "the kernel {pid} outlived the harness"
    );
}

#[test]
fn a_hung_or_crashed_kernel_is_restarted() {
    let echo = echo_server();
    let mut daemon = listening(&standard_profile(json!([]))).supervise(&[
        "--check-interval",
        "1",
        "--hang-timeout",
        "1",
        "--restart-delay-ms",
        "100",
    ]);
    let first = wait_for(&daemon, "the kernel to answer", running);
    let pid = kernel(&first).unwrap();
    let ports = daemon.ports();
    roundtrip(&mut socks5(ports.socks(), echo).unwrap(), b"served");

    // Stopped: it no longer answers, is killed and replaced.
    let stopped = Instant::now();
    kill_process(Pid::from_raw(pid).unwrap(), Signal::STOP).unwrap();
    let second = wait_for(&daemon, "a new kernel", |s| {
        running(s) && kernel(s) != Some(pid)
    });
    assert!(stopped.elapsed() < Duration::from_secs(10));
    assert!(!alive(pid), "the hung kernel was killed");
    assert_eq!(second["restarts"], 1);
    let reason = second["last_failure"]["reason"].as_str().unwrap();
    assert!(
        reason.contains("hung") && reason.contains("within 1 s"),
        "{reason}"
    );
    let ports = daemon.ports();
    roundtrip(&mut socks5(ports.socks(), echo).unwrap(), b"served again");

    // Killed: replaced too.
    let pid = kernel(&second).unwrap();
    kill_process(Pid::from_raw(pid).unwrap(), Signal::KILL).unwrap();
    let third = wait_for(&daemon, "another kernel", |s| {
        running(s) && kernel(s) != Some(pid)
    });
    assert_eq!(third["restarts"], 2);
    assert!(
        third["last_failure"]["reason"]
            .as_str()
            .unwrap()
            .contains("SIGKILL"),
        "{third}"
    );
    let text = daemon.ok(&["service", "status"]);
    assert!(
        text.contains("supervisor: running") && text.contains("2 restarts"),
        "{text}"
    );

    // SIGTERM stops both.
    let pid = kernel(&third).unwrap();
    daemon.signal(Signal::TERM);
    assert!(daemon.wait_exit(SLOW).success(), "{}", daemon.log());
    assert!(!alive(pid));
    assert_eq!(status(&daemon)["state"], "stopped");
}

#[test]
fn a_kernel_that_cannot_start_is_given_up_on_until_sighup() {
    let busy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let device = json!({"proxy":{"name":"in","port":busy.local_addr().unwrap().port()}});
    let fixture = FixtureConfig {
        profile: json!({"final":"direct"}),
        device,
    };
    let mut daemon = fixture.supervise(&["--restart-delay-ms", "50", "--max-restarts", "2"]);
    let gave_up = wait_for(&daemon, "the supervisor to give up", |s| {
        s["state"] == "stopped"
    });
    assert_eq!(gave_up["restarts"], 2);
    assert_eq!(gave_up["failures"], 3);
    let reason = gave_up["reason"].as_str().unwrap();
    assert!(reason.contains("gave up after 3 failures"), "{reason}");
    assert!(reason.contains("exit status: 1"), "{reason}");
    assert!(
        daemon.running(),
        "the supervisor stays, so the service manager does not loop"
    );
    let text = daemon.ok(&["service", "status"]);
    assert!(text.contains("stopped: gave up"), "{text}");

    // Fixed, then SIGHUP: it tries again.
    drop(busy);
    daemon.signal(Signal::HUP);
    let back = wait_for(&daemon, "the kernel to run", running);
    assert_eq!(back["failures"], 0);
    daemon.signal(Signal::TERM);
    assert!(daemon.wait_exit(SLOW).success());
}

#[test]
fn the_log_file_is_rotated_by_size() {
    // A restart logs 200 to 400 bytes: the supervisor's messages, and the
    // kernel's start unless it is killed before writing it. A few restarts
    // fill this limit twice; restarts back off exponentially, so needing many
    // of them would take minutes.
    const LIMIT: usize = 400;
    let logs = tempfile::tempdir().unwrap();
    let file = logs.path().join("svc.log");
    let daemon = listening(&standard_profile(json!([]))).supervise(&[
        "--restart-delay-ms",
        "50",
        "--max-restarts",
        "100",
        "--log-file",
        file.to_str().unwrap(),
        "--log-max-size",
        &LIMIT.to_string(),
        "--log-keep",
        "2",
    ]);
    let numbered = |n: u32| logs.path().join(format!("svc.log.{n}"));
    let mut s = wait_for(&daemon, "the kernel to answer", running);
    let mut restarts = 0;
    while !numbered(2).exists() {
        assert!(restarts < 8, "no second rotation after {restarts} restarts");
        let pid = kernel(&s).unwrap();
        kill_process(Pid::from_raw(pid).unwrap(), Signal::KILL).unwrap();
        s = wait_for(&daemon, "a new kernel", |s| {
            running(s) && kernel(s) != Some(pid)
        });
        restarts += 1;
    }
    let text = std::fs::read_to_string(&file).unwrap();
    let older = std::fs::read_to_string(numbered(1)).unwrap();
    assert!(older.contains("supervisor:"), "{older}");
    assert!(!numbered(3).exists(), "more than two copies kept");
    // Rotated after the write that crossed the limit: one line over at most.
    for copy in [numbered(1), numbered(2)] {
        let len = std::fs::metadata(&copy).unwrap().len();
        assert!(
            (LIMIT as u64..LIMIT as u64 + 4096).contains(&len),
            "{}: {len}",
            copy.display()
        );
    }
    assert!(text.len() < LIMIT + 4096);
    // Nothing went to the harness's standard error but what came before the
    // file was open.
    assert!(
        !daemon.log().contains("supervisor: kernel"),
        "{}",
        daemon.log()
    );
}
