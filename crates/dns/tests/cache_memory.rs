//! Heap retained by a population of short DNS answers, including both
//! indexes, names and record data.
mod common;
use common::{Fake, FakeReply, name};
use rivulet_core::addr::DomainName;
use rivulet_dns::{Cache, Question, ReverseMap, Upstream, hickory_proto::rr::RecordType};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};
use std::{alloc::System, net::Ipv4Addr, sync::Arc};

#[global_allocator]
static ALLOC: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

#[tokio::test(start_paused = true)]
async fn short_answers_share_their_keys_and_release_storage_on_network_change() {
    let server: Arc<dyn Upstream> = Fake::new("test", FakeReply::ips(&["192.0.2.1"]));
    let cache = Cache::default();
    let reverse = ReverseMap::new(Default::default());
    let region = Region::new(ALLOC);
    let kept = || {
        let stats = region.change();
        stats
            .bytes_allocated
            .saturating_sub(stats.bytes_deallocated)
    };

    for i in 0..4096 {
        let q = Question::new(&name(&format!("n{i:06}.example.test")), RecordType::A);
        cache.query(&server, &q).await.unwrap();
    }
    assert_eq!(cache.stats().entries, 4096);
    let answers = kept();
    eprintln!("4096 single-address answers: {answers} bytes");
    assert!(answers < 1500 << 10, "{answers} bytes");
    assert!(cache.estimated_bytes().abs_diff(answers) < answers / 5);
    cache.update_network(|| true);
    assert!(kept() < 64 << 10, "{} bytes after network change", kept());

    for i in 0..4096 {
        let domain = DomainName::new(&format!("n{i:06}.example.test")).unwrap();
        reverse.record(&domain, &[(Ipv4Addr::from(i as u32).into(), 60)]);
    }
    let mappings = kept();
    eprintln!("4096 single-name addresses: {mappings} bytes");
    assert!(mappings < 1200 << 10, "{mappings} bytes");
    reverse.clear();
    assert!(kept() < 64 << 10, "{} bytes after clear", kept());

    // Reconstructed names arrive in separate allocations on handover.
    for i in 0..4096u32 {
        let domain = DomainName::new("shared.example.test").unwrap();
        reverse.record(&domain, &[(Ipv4Addr::from(i).into(), 60)]);
    }
    let shared = kept();
    assert!(shared < 800 << 10, "{shared} bytes");
    assert!(reverse.estimated_bytes().abs_diff(shared) < shared / 5);
    reverse.clear();

    let server: Arc<dyn Upstream> = Fake::new("test", FakeReply::ips(&["192.0.2.1"; 12]));
    for i in 0..16_000 {
        let q = Question::new(&name(&format!("n{i:06}.example.test")), RecordType::A);
        cache.query(&server, &q).await.unwrap();
    }
    let full = kept();
    eprintln!(
        "full cache of twelve-address replies: {} entries, {full} bytes",
        cache.stats().entries
    );
    assert!(cache.stats().entries >= 8200);
    assert!(full < 5 << 20, "{full} bytes");
    assert!(cache.estimated_bytes().abs_diff(full) < full / 5);
}
