//! A UDP association may carry arbitrarily many packets to a FakeIP address.
//! Only the routes and the address used for replies should stay with it.
mod support;
use rivulet_control::types::{DnsOrigin, DnsQuery};
use serde_json::json;
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};
use std::alloc::System;
use support::*;

#[global_allocator]
static ALLOC: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

#[tokio::test]
async fn fakeip_session_memory_does_not_follow_the_packet_count() {
    let config = json!({
        "nodes": [{"type": "fake", "name": "a", "label": "a"}],
        "rules": [{"domain": "echo.test", "to": "a"}],
        "final": "direct",
        "dns": {"servers": [{"type": "fakeip", "name": "fake"}], "final": "fake"},
    });
    let f = start_listening(&config.to_string()).await;
    let answer = f
        .engine
        .dns_query(&DnsQuery {
            domain: "echo.test".into(),
            query_type: None,
            origin: Some(DnsOrigin::Hijack),
        })
        .await
        .unwrap();
    let ip = answer["result"]["addresses"][0].as_str().unwrap();
    let target = socket(&format!("{ip}:443"));
    let (_, sink) = f.hub.sink("L1", None).await;
    let (mut client, rx) = offer_datagrams(&f.hub, &sink, "in");
    assert!(matches!(outcome(rx).await, Outcome::Accepted(_)));
    let mut region = Region::new(ALLOC);
    for i in 0..=8192 {
        client.send(target.clone(), b"echo");
        assert_eq!(
            client.recv(WAIT).await,
            Some((target.clone(), b"echo".to_vec()))
        );
        if i == 0 {
            region.change_and_reset();
        }
    }
    let stats = region.change();
    let kept = stats
        .bytes_allocated
        .saturating_sub(stats.bytes_deallocated);
    eprintln!("8192 more datagrams to one FakeIP address: {kept} bytes kept");
    assert!(kept < 64 << 10, "{kept} bytes");
}
