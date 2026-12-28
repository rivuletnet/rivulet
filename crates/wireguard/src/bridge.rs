//! The bridge between a userspace network stack (its `channel` device) and
//! WireGuard: packets the stack sends go to the device task, packets the
//! device decrypted go to the stack.
//!
//! Neither direction drops: towards the device the bridge waits for room
//! (the stack meanwhile keeps what its device cannot take), towards the
//! stack it waits for the channel. Loss here would be taken for congestion
//! by the stack's TCP and backed off from, for minutes under sustained load.
//!
//! The channel declares TCP segmentation and checksum offload
//! ([`channel_config`]): the stack sends super-segments of up to 64 KiB,
//! which the bridge cuts to the MTU and completes; received segments that
//! follow each other are coalesced before the stack (see [`crate::offload`]).
//! What else the bridge does to packets is the protocol's, through
//! [`Hooks`].
use crate::offload::{self, Coalescer};
use rivulet_core::{
    buf::BufPool,
    packet::{OffloadCaps, Packet},
};
use rivulet_netstack::channel::{ChannelConfig, ChannelPort, FeedError};
use std::{future::poll_fn, time::Instant};
use tokio::sync::mpsc;

/// Received packets the bridge takes in one go.
const INBOUND_BATCH: usize = 64;

/// What a protocol does to the packets crossing the bridge.
pub trait Hooks: Send + Sync + 'static {
    /// A packet the stack sent, on its way to WireGuard: the first of the
    /// segments cut from it (they share its headers).
    fn outbound(&self, packet: &[u8], now: Instant) {
        let _ = (packet, now);
    }
    /// A packet from WireGuard on its way to the stack. Returns it to let
    /// it on; an answer can go back through `reply` (best effort).
    fn inbound(&self, packet: Vec<u8>, reply: &mpsc::Sender<Vec<u8>>) -> Option<Vec<u8>> {
        let _ = reply;
        Some(packet)
    }
}

/// No filtering: everything passes.
#[derive(Debug, Default)]
pub struct NoHooks;
impl Hooks for NoHooks {}

/// The stack's channel for a bridge, with packets of `mtu` bytes.
pub fn channel_config(mtu: usize) -> ChannelConfig {
    let mut caps = OffloadCaps::default();
    caps.tcp_gso = true;
    caps.checksum = true;
    caps.max_packet = 65_535;
    ChannelConfig::default().with_mtu(mtu).with_offload(caps)
}

/// Runs the bridge until either side is gone: `port` is the stack's
/// channel (made with [`channel_config`]), `packets` what the device task
/// decrypted, `to_device` where packets to encrypt go.
pub async fn run(
    port: ChannelPort,
    mut packets: mpsc::Receiver<Vec<u8>>,
    to_device: mpsc::Sender<Vec<u8>>,
    hooks: &dyn Hooks,
    pool: BufPool,
) {
    let outbound = async {
        let mut batch = Vec::new();
        let mut segments = Vec::new();
        loop {
            let n = poll_fn(|cx| port.poll_recv(cx, &mut batch, 64)).await;
            if n == 0 && batch.is_empty() {
                return;
            }
            let now = Instant::now();
            for packet in batch.drain(..) {
                segments.clear();
                offload::segment(&packet, |bytes| segments.push(bytes));
                if let Some(first) = segments.first() {
                    hooks.outbound(first, now);
                }
                for bytes in segments.drain(..) {
                    if to_device.send(bytes).await.is_err() {
                        return;
                    }
                }
            }
        }
    };
    let inbound = async {
        let mut coalescer = Coalescer::default();
        while let Some(first) = packets.recv().await {
            // Take what else is waiting, so segments that follow each other
            // reach the stack as one.
            let mut next = Some(first);
            let mut taken = 0;
            while let Some(packet) = next.take() {
                taken += 1;
                if let Some(packet) = hooks.inbound(packet, &to_device) {
                    coalescer.push(packet);
                }
                if taken < INBOUND_BATCH {
                    next = packets.try_recv().ok();
                }
            }
            for (bytes, offload) in coalescer.drain() {
                let mut buf = pool.allocate(0, bytes.len(), 0);
                buf.append(&bytes);
                let mut packet = Packet::new(buf, offload);
                loop {
                    match port.try_send(packet) {
                        Ok(()) => break,
                        Err(FeedError::Full(back)) => {
                            packet = back;
                            poll_fn(|cx| port.poll_send_ready(cx)).await;
                        }
                        Err(FeedError::Closed(_)) => return,
                    }
                }
            }
        }
    };
    tokio::select! {
        () = outbound => {}
        () = inbound => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_core::buf::BufPool;
    use rivulet_netstack::{
        channel,
        stack::{Offer, Stack, StackConfig},
    };
    use std::{sync::Arc, time::Duration};

    /// The tailnet MTU, as the Tailscale endpoint uses.
    const MTU: usize = 1280;

    /// Notices what a stack sent that never came: the end of each connection's
    /// data so far, by its port, and how often data started beyond it.
    #[derive(Default)]
    struct Missing {
        ends: std::collections::HashMap<u16, u32>,
        gaps: usize,
    }

    impl Missing {
        /// Takes in an IPv4 packet with TCP.
        fn look(&mut self, packet: &[u8]) {
            let tcp = &packet[usize::from(packet[0] & 0xf) * 4..];
            let port = u16::from_be_bytes([tcp[0], tcp[1]]);
            let start = u32::from_be_bytes(tcp[4..8].try_into().unwrap());
            let data = tcp.len() - usize::from(tcp[12] >> 4) * 4;
            let flags = u32::from(tcp[13] & 1) + u32::from(tcp[13] >> 1 & 1); // FIN, SYN
            let end = start.wrapping_add(data as u32 + flags);
            let had = self.ends.entry(port).or_insert(start);
            if start.wrapping_sub(*had) as i32 > 0 {
                self.gaps += 1;
            }
            if end.wrapping_sub(*had) as i32 > 0 {
                *had = end;
            }
        }
    }

    /// Many uploads through the bridge to a node that cannot keep up (the
    /// data task encrypting slower than the stack sends): the bridge must
    /// hold the stack back rather than drop. Dropping made TCP back off for
    /// minutes (the multi-minute stalls of the ruler's `tailscale` suite);
    /// with the default timers a stall far outlives the limit here.
    #[test]
    fn a_slow_node_holds_the_stack_back() {
        use rivulet_core::{
            offer::{AcceptReply, StreamOffer},
            stream::Duplex,
        };
        use rivulet_netstack::channel::FeedError;
        use std::future::poll_fn;
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .build()
            .unwrap();
        let (qa, pa) = channel::pair(channel_config(MTU)).unwrap();
        let (qb, pb) = channel::pair(ChannelConfig::default().with_mtu(MTU)).unwrap();
        let pb = Arc::new(pb);
        // The node: takes packets at 10 a millisecond (about 100 Mbit/s)
        // and hands them to stack B; B's packets go back without delay.
        let (to_node, mut from_bridge) = tokio::sync::mpsc::channel::<Vec<u8>>(1024);
        let (to_bridge, from_node) = tokio::sync::mpsc::channel::<Vec<u8>>(1024);
        let pool = BufPool::new(16 << 20);
        let (node_b, node_pool) = (pb.clone(), pool.clone());
        let missing = Arc::new(std::sync::Mutex::new(Missing::default()));
        let seen = missing.clone();
        rt.spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_millis(1));
            loop {
                tick.tick().await;
                for _ in 0..10 {
                    let Ok(bytes) = from_bridge.try_recv() else {
                        break;
                    };
                    seen.lock().unwrap().look(&bytes);
                    let mut buf = node_pool.allocate(0, bytes.len(), 0);
                    buf.append(&bytes);
                    let mut packet = Packet::new(buf, rivulet_core::packet::Offload::none());
                    loop {
                        match node_b.try_send(packet) {
                            Ok(()) => break,
                            Err(FeedError::Full(back)) => {
                                packet = back;
                                poll_fn(|cx| node_b.poll_send_ready(cx)).await;
                            }
                            Err(FeedError::Closed(_)) => return,
                        }
                    }
                }
            }
        });
        rt.spawn(async move {
            let mut batch = Vec::new();
            loop {
                if poll_fn(|cx| pb.poll_recv(cx, &mut batch, 64)).await == 0 {
                    return;
                }
                for packet in batch.drain(..) {
                    let bytes = packet.to_vec();
                    if to_bridge.send(bytes).await.is_err() {
                        return;
                    }
                }
            }
        });
        let bridge_pool = pool.clone();
        rt.spawn(async move { run(pa, from_node, to_node, &NoHooks, bridge_pool).await });
        // B counts what each connection carried and answers with it.
        let handle = rt.handle().clone();
        let a = Stack::spawn(qa, |_| {}, StackConfig::default()).unwrap();
        let _b = Stack::spawn(
            qb,
            move |offer: Offer| {
                if let Offer::Tcp(offer) = offer {
                    handle.spawn(async move {
                        let Ok(Duplex { mut recv, mut send }) =
                            Box::new(offer).accept(AcceptReply::new()).await
                        else {
                            return;
                        };
                        let mut n = 0u64;
                        while let Ok(Some(buf)) = poll_fn(|cx| recv.as_mut().poll_recv(cx)).await {
                            n += buf.as_slice().len() as u64;
                        }
                        let pool = BufPool::new(1 << 16);
                        let mut buf = pool.allocate(0, 8, 0);
                        buf.append(&n.to_be_bytes());
                        if poll_fn(|cx| send.as_mut().poll_ready(cx)).await.is_ok() {
                            let _ = send.as_mut().start_send(buf);
                            let _ = poll_fn(|cx| send.as_mut().poll_close(cx)).await;
                        }
                    });
                }
            },
            StackConfig::default(),
        )
        .unwrap();
        const BYTES: u64 = 1 << 20;
        let h = a.handle();
        let uploads: Vec<_> = (0..32)
            .map(|_| {
                let connect = h.connect_tcp(
                    "100.64.0.1:0".parse().unwrap(),
                    "100.64.0.2:80".parse().unwrap(),
                );
                rt.spawn(async move {
                    let Duplex { mut recv, mut send } = connect.await.unwrap();
                    let pool = BufPool::new(4 << 20);
                    let chunk = vec![7u8; 16_384];
                    for _ in 0..BYTES / chunk.len() as u64 {
                        let mut buf = pool.allocate(0, chunk.len(), 0);
                        buf.append(&chunk);
                        poll_fn(|cx| send.as_mut().poll_ready(cx)).await.unwrap();
                        send.as_mut().start_send(buf).unwrap();
                    }
                    poll_fn(|cx| send.as_mut().poll_close(cx)).await.unwrap();
                    let answer = poll_fn(|cx| recv.as_mut().poll_recv(cx))
                        .await
                        .unwrap()
                        .unwrap();
                    u64::from_be_bytes(answer.as_slice()[..8].try_into().unwrap())
                })
            })
            .collect();
        rt.block_on(async {
            for (i, upload) in uploads.into_iter().enumerate() {
                let carried = tokio::time::timeout(Duration::from_secs(60), upload)
                    .await
                    .unwrap_or_else(|_| panic!("upload {i} stalled; stack A: {:?}", a.stats()))
                    .unwrap();
                assert_eq!(carried, BYTES, "upload {i}");
            }
        });
        let stats = a.stats();
        // Not what was sent again: where the node is late to run, a timer goes
        // off without a loss.
        let missing = missing.lock().unwrap();
        assert_eq!(missing.ends.len(), 32);
        assert_eq!(missing.gaps, 0, "nothing was lost: {stats:?}");
    }

    /// The bridge between the endpoint's stack (which sends super-segments
    /// and leaves checksums to the bridge) and a plain stack on the other
    /// side of a node that passes packets straight through: data both ways
    /// arrives intact, with valid checksums, in fewer packets on the
    /// endpoint's side than on the plain one's.
    #[test]
    fn the_bridge_cuts_and_coalesces_segments() {
        use rivulet_core::{
            offer::{AcceptReply, StreamOffer},
            stream::Duplex,
        };
        use rivulet_netstack::channel::FeedError;
        use std::future::poll_fn;
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .build()
            .unwrap();
        let (qa, pa) = channel::pair(channel_config(MTU)).unwrap();
        let (qb, pb) = channel::pair(ChannelConfig::default().with_mtu(MTU)).unwrap();
        let pb = Arc::new(pb);
        let (to_node, mut from_bridge) = tokio::sync::mpsc::channel::<Vec<u8>>(1024);
        let (to_bridge, from_node) = tokio::sync::mpsc::channel::<Vec<u8>>(1024);
        let pool = BufPool::new(16 << 20);
        let (node_b, node_pool) = (pb.clone(), pool.clone());
        rt.spawn(async move {
            while let Some(bytes) = from_bridge.recv().await {
                assert!(bytes.len() <= MTU, "a packet of {} bytes", bytes.len());
                let mut buf = node_pool.allocate(0, bytes.len(), 0);
                buf.append(&bytes);
                let mut packet = Packet::new(buf, rivulet_core::packet::Offload::none());
                loop {
                    match node_b.try_send(packet) {
                        Ok(()) => break,
                        Err(FeedError::Full(back)) => {
                            packet = back;
                            poll_fn(|cx| node_b.poll_send_ready(cx)).await;
                        }
                        Err(FeedError::Closed(_)) => return,
                    }
                }
            }
        });
        rt.spawn(async move {
            let mut batch = Vec::new();
            loop {
                if poll_fn(|cx| pb.poll_recv(cx, &mut batch, 64)).await == 0 {
                    return;
                }
                for packet in batch.drain(..) {
                    if to_bridge.send(packet.to_vec()).await.is_err() {
                        return;
                    }
                }
            }
        });
        let bridge_pool = pool.clone();
        rt.spawn(async move { run(pa, from_node, to_node, &NoHooks, bridge_pool).await });
        // B echoes.
        let handle = rt.handle().clone();
        let a = Stack::spawn(qa, |_| {}, StackConfig::default()).unwrap();
        let b = Stack::spawn(
            qb,
            move |offer: Offer| {
                if let Offer::Tcp(offer) = offer {
                    handle.spawn(async move {
                        let Ok(Duplex { mut recv, mut send }) =
                            Box::new(offer).accept(AcceptReply::new()).await
                        else {
                            return;
                        };
                        while let Ok(Some(buf)) = poll_fn(|cx| recv.as_mut().poll_recv(cx)).await {
                            if poll_fn(|cx| send.as_mut().poll_ready(cx)).await.is_err() {
                                return;
                            }
                            let _ = send.as_mut().start_send(buf);
                        }
                        let _ = poll_fn(|cx| send.as_mut().poll_close(cx)).await;
                    });
                }
            },
            StackConfig::default(),
        )
        .unwrap();
        let data: Vec<u8> = (0..4u32 << 20).map(|i| ((i * 31) >> 3) as u8).collect();
        let sent = data.clone();
        let connect = a.handle().connect_tcp(
            "100.64.0.1:0".parse().unwrap(),
            "100.64.0.2:80".parse().unwrap(),
        );
        let echoed = rt.block_on(async move {
            let Duplex { mut recv, mut send } = connect.await.unwrap();
            let writer = tokio::spawn(async move {
                let pool = BufPool::new(4 << 20);
                for chunk in sent.chunks(16_384) {
                    let mut buf = pool.allocate(0, chunk.len(), 0);
                    buf.append(chunk);
                    poll_fn(|cx| send.as_mut().poll_ready(cx)).await.unwrap();
                    send.as_mut().start_send(buf).unwrap();
                }
                poll_fn(|cx| send.as_mut().poll_close(cx)).await.unwrap();
                send
            });
            let mut got = Vec::new();
            let read = async {
                while let Some(buf) = poll_fn(|cx| recv.as_mut().poll_recv(cx)).await.unwrap() {
                    got.extend_from_slice(buf.as_slice());
                }
            };
            tokio::time::timeout(Duration::from_secs(60), read)
                .await
                .expect("the echo completes");
            drop(writer.await.unwrap());
            got
        });
        assert!(
            echoed == data,
            "echoed {} of {} bytes",
            echoed.len(),
            data.len()
        );
        let (a, b) = (a.stats(), b.stats());
        assert_eq!((b.rx_bad_checksum, a.rx_bad_checksum), (0, 0));
        assert!(
            a.tx_packets * 4 < b.rx_packets,
            "A sent super-segments: {} packets, B received {}",
            a.tx_packets,
            b.rx_packets
        );
        assert!(
            a.rx_packets * 4 < b.tx_packets,
            "A received coalesced segments: {} packets, B sent {}",
            a.rx_packets,
            b.tx_packets
        );
    }
}
