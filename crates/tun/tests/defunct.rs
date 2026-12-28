//! A separate test executable because the Darwin operation affects the whole process.
#![cfg(target_os = "macos")]

use rivulet_tun::DefaultRouteMonitor;
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

#[allow(unsafe_code)]
fn invalidate_own_sockets() {
    unsafe extern "C" {
        fn pid_shutdown_sockets(pid: i32, level: i32) -> i32;
    }
    // SAFETY: only the current test executable is targeted. Level 2 asks
    // Darwin to disconnect its sockets. No route or interface is changed.
    let result = unsafe { pid_shutdown_sockets(std::process::id() as i32, 2) };
    assert_eq!(result, 0);
}

#[test]
fn defunct_route_subscription_is_reopened() {
    let (report, failures) = mpsc::channel();
    let _monitor = DefaultRouteMonitor::spawn_observed(
        Vec::new(),
        |_| {},
        move || {
            report.send(()).unwrap();
        },
    )
    .unwrap();
    invalidate_own_sockets();
    failures
        .recv_timeout(Duration::from_secs(5))
        .expect("first route socket loss");
    // Only a newly subscribed socket can notify a second loss. Wait for
    // reopening without depending on other activity in the routing table.
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        invalidate_own_sockets();
        if failures.recv_timeout(Duration::from_millis(250)).is_ok() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "route monitor did not resubscribe"
        );
    }
}
