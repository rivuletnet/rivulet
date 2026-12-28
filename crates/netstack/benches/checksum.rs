//! Checksum throughput per kernel, and incremental update versus
//! recomputation.
//!
//! `cargo bench -p rivulet-netstack --bench checksum`. Without `--bench`
//! (as under `cargo test --all-targets`) it runs one quick pass as a smoke
//! test.
use rivulet_netstack::checksum::{self, Kernel};
use std::{hint::black_box, time::Instant};

fn main() {
    let full = std::env::args().any(|a| a == "--bench");
    let budget = if full { 300_000_000usize } else { 100_000 };
    let mut x: u64 = 0x9e37_79b9_7f4a_7c15;
    let data: Vec<u8> = (0..70_000)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect();
    println!(
        "{:<9} {:>6} {:>10} {:>9}",
        "kernel", "bytes", "GB/s", "ns/op"
    );
    for len in [20usize, 64, 576, 1500, 4064, 9000, 65_535] {
        let iters = (budget / len).max(100);
        for kernel in Kernel::available() {
            // Odd start offsets so loads are unaligned, as in real packets.
            let start = Instant::now();
            let mut acc = 0u16;
            for i in 0..iters {
                let off = i & 7;
                acc ^= kernel.checksum(black_box(&data[off..off + len]));
            }
            let elapsed = start.elapsed().as_secs_f64();
            black_box(acc);
            println!(
                "{:<9} {:>6} {:>10.2} {:>9.1}",
                format!("{kernel:?}"),
                len,
                (iters * len) as f64 / elapsed / 1e9,
                elapsed * 1e9 / iters as f64
            );
        }
    }
    // NAT-style rewrite of an IPv4 destination: update versus recompute.
    let mut header = [
        0x45, 0, 0, 0x73, 0, 0, 0x40, 0, 0x40, 0x11, 0, 0, 192, 168, 0, 1, 192, 168, 0, 199,
    ];
    let sum = checksum::checksum(&header);
    let iters = (budget / 20).max(100);
    let start = Instant::now();
    let mut acc = 0u16;
    for i in 0..iters {
        let new = (i as u32).to_be_bytes();
        acc ^= checksum::update(black_box(sum), &header[16..20], &new);
    }
    let update = start.elapsed().as_secs_f64() * 1e9 / iters as f64;
    let start = Instant::now();
    for i in 0..iters {
        header[16..20].copy_from_slice(&(i as u32).to_be_bytes());
        header[10..12].fill(0);
        acc ^= checksum::checksum(black_box(&header));
    }
    let recompute = start.elapsed().as_secs_f64() * 1e9 / iters as f64;
    black_box(acc);
    println!("ipv4 address rewrite: incremental {update:.1} ns, recompute {recompute:.1} ns");
}
