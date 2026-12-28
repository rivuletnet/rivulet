//! Files a user was given: subscriptions and configurations, damaged or made
//! to be a burden.
#[path = "../../core/tests/support/damage.rs"]
mod damage;

use rivulet_config::{import, subscriptions};
use std::time::{Duration, Instant};

const SAMPLES: [&str; 7] = [
    include_str!("fixtures/zoo/clash.yaml"),
    include_str!("fixtures/zoo/links.txt"),
    include_str!("fixtures/zoo/nodes.yaml"),
    include_str!("fixtures/zoo/sing-box-new.json"),
    include_str!("fixtures/zoo/sing-box-old.json"),
    include_str!("fixtures/zoo/sip008.json"),
    include_str!("fixtures/zoo/surge.conf"),
];

#[test]
fn damaged_files_are_refused_or_read() {
    let threads = SAMPLES.into_iter().enumerate().map(|(i, good)| {
        std::thread::spawn(move || {
            let good = good
                .replace("@PROXY@", "1")
                .replace("@HERE@", "http://127.0.0.1:9");
            let registry = rivulet_cli::registry();
            let mut damage = damage::Damage::new(20 + i as u64);
            if let Err(error) = import::parse(&good, &registry) {
                panic!("sample {i}: {error}");
            }
            for _ in 0..150 {
                let bytes = damage.of(good.as_bytes());
                let text = String::from_utf8_lossy(&bytes);
                let _ = import::parse(&text, &registry);
                let _ = import::parse_download(&text, &registry);
                let _ = subscriptions::parse(&text, &registry);
            }
        })
    });
    for thread in threads.collect::<Vec<_>>() {
        thread.join().unwrap();
    }
}

#[test]
fn damaged_links_are_refused_or_read() {
    let registry = rivulet_cli::registry();
    let mut damage = damage::Damage::new(30);
    for link in SAMPLES[1].lines().filter(|line| line.contains("://")) {
        for _ in 0..150 {
            let bytes = damage.of(link.as_bytes());
            let _ = subscriptions::parse(&String::from_utf8_lossy(&bytes), &registry);
        }
    }
}

#[test]
fn deep_and_repeating_files_end_soon() {
    let deep = |open: &str, close: &str| format!("{}{}", open.repeat(50_000), close.repeat(50_000));
    let mut bomb = String::from("a0: &a0 [x, x, x, x, x, x, x, x, x]\n");
    for i in 1..12 {
        let before = format!("*a{},", i - 1).repeat(9);
        bomb += &format!("a{i}: &a{i} [{before}]\n");
    }
    let rule = format!(
        "[Rule]\n{}DOMAIN,a.test{},DIRECT\n",
        "AND,((".repeat(50_000),
        "))".repeat(50_000)
    );
    let clash = format!(
        "proxies: []\nrules:\n  - '{}DOMAIN,a.test{},DIRECT'\n",
        "NOT,((".repeat(50_000),
        "))".repeat(50_000)
    );
    let nested = format!(
        "{{\"outbounds\":[],\"route\":{{\"rules\":[{}{}]}}}}",
        "{\"type\":\"logical\",\"rules\":[".repeat(20_000),
        "]}".repeat(20_000)
    );
    let lines = format!(
        "[Rule]\n{}FINAL,DIRECT\n",
        "DOMAIN,a.test,DIRECT\n".repeat(200_000)
    );
    // Each group takes every node.
    let mut every = String::from("proxies:\n");
    for i in 0..5_000 {
        every += &format!("  - {{name: n{i}, type: socks5, server: a.test, port: 1}}\n");
    }
    every += "proxy-groups:\n";
    for i in 0..5_000 {
        every += &format!("  - {{name: g{i}, type: select, include-all: true}}\n");
    }
    let files = [
        lines,
        every,
        deep("[", "]"),
        deep("{\"a\":", "}"),
        deep("- ", ""),
        format!("proxies: {}", deep("[", "]")),
        format!("proxies:\n{}", deep("{a: ", "}")),
        format!("{bomb}proxies: *a11\n"),
        rule,
        clash,
        nested,
    ];
    let threads = files.map(|file| {
        // The stack a worker of the kernel has, where too deep a recursion
        // ends the process.
        let thread = std::thread::Builder::new().stack_size(2 << 20);
        let read = move || {
            let started = Instant::now();
            let registry = rivulet_cli::registry();
            let _ = import::parse(&file, &registry);
            let _ = import::parse_download(&file, &registry);
            let _ = subscriptions::parse(&file, &registry);
            started.elapsed()
        };
        thread.spawn(read).unwrap()
    });
    for (i, thread) in threads.into_iter().enumerate() {
        let took = thread.join().unwrap();
        assert!(took < Duration::from_secs(30), "file {i} took {took:?}");
    }
}
