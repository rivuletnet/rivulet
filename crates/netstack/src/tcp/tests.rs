//! Packet scripts against the connection table, with a fake clock: send a
//! segment as the application, check what the stack answers.
use super::{
    TcpConfig, TcpOffer,
    conn::{Ooo, OooInsert, shift_for},
    core::{Emitter, TcpCore},
};
use crate::{
    poller::Poller,
    stack::{Counters, StackStats, TxQueue},
    wire::{ChecksumMode, IpPacket, IpRepr, TcpFlags, TcpOption, TcpOptions, TcpRepr, TcpSegment},
};
use rivulet_core::{
    buf::{AllocHint, Buf, BufPool},
    offer::{AcceptReply, StreamOffer},
    packet::{Gso, GsoKind, Offload, OffloadCaps, Packet},
    stream::Duplex,
};
use std::{
    io,
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
    task::{Context, Poll, Wake, Waker},
    time::{Duration, Instant},
};

const ACK: TcpFlags = TcpFlags::ACK;
const SYN: TcpFlags = TcpFlags::SYN;
const FIN: TcpFlags = TcpFlags::FIN;
const RST: TcpFlags = TcpFlags::RST;
const PSH: TcpFlags = TcpFlags::PSH;

/// Our initial sequence number in these tests.
const ISS: u32 = 1000;
/// The application's.
const IRS: u32 = 5000;

/// A segment the application sends.
#[derive(Clone, Debug)]
struct Seg {
    seq: u32,
    ack: u32,
    flags: TcpFlags,
    window: u16,
    payload: Vec<u8>,
    mss: Option<u16>,
    wscale: Option<u8>,
    sack_permitted: bool,
    ts: Option<(u32, u32)>,
    sack: Vec<(u32, u32)>,
}
impl Seg {
    fn new(seq: u32, ack: u32, flags: TcpFlags) -> Self {
        Self {
            seq,
            ack,
            flags,
            window: 0xffff,
            payload: Vec::new(),
            mss: None,
            wscale: None,
            sack_permitted: false,
            ts: None,
            sack: Vec::new(),
        }
    }
    fn syn(seq: u32) -> Self {
        Self {
            mss: Some(1460),
            wscale: Some(7),
            sack_permitted: true,
            ..Self::new(seq, 0, SYN)
        }
    }
    fn data(mut self, payload: &[u8]) -> Self {
        self.payload = payload.to_vec();
        self
    }
    fn window(mut self, window: u16) -> Self {
        self.window = window;
        self
    }
    fn sack(mut self, blocks: &[(u32, u32)]) -> Self {
        self.sack = blocks.to_vec();
        self
    }
    fn ts(mut self, value: u32, echo: u32) -> Self {
        self.ts = Some((value, echo));
        self
    }
}

/// A segment the stack sent.
#[derive(Clone, Debug)]
struct Out {
    seq: u32,
    ack: u32,
    flags: TcpFlags,
    window: u16,
    payload: Vec<u8>,
    mss: Option<u16>,
    wscale: Option<u8>,
    sack_permitted: bool,
    ts: Option<(u32, u32)>,
    sack: Vec<(u32, u32)>,
    gso: Option<Gso>,
    /// Parts of the packet's tail.
    tail_parts: usize,
    tail: bool,
    src_port: u16,
    dst_port: u16,
    /// Whole packet length.
    len: usize,
}
impl Out {
    fn is(&self, flags: TcpFlags) -> bool {
        self.flags == flags
    }
}

struct T {
    core: TcpCore,
    tx: TxQueue,
    offers: Vec<TcpOffer>,
    now: Instant,
    pool: BufPool,
    counters: Arc<Counters>,
    client: SocketAddr,
    server: SocketAddr,
    _poller: Poller,
}

fn cx() -> Context<'static> {
    Context::from_waker(Waker::noop())
}

impl T {
    fn new(config: TcpConfig) -> Self {
        Self::with(
            config,
            OffloadCaps::default(),
            1500,
            "10.0.0.2:40000",
            "192.0.2.1:443",
        )
    }
    fn with(config: TcpConfig, caps: OffloadCaps, mtu: usize, client: &str, server: &str) -> Self {
        Self::with_mailbox(config, caps, mtu, client, server, 4096)
    }
    fn with_mailbox(
        config: TcpConfig,
        caps: OffloadCaps,
        mtu: usize,
        client: &str,
        server: &str,
        capacity: usize,
    ) -> Self {
        let (poller, waker) = Poller::new().unwrap();
        let pool = BufPool::new(64 << 20);
        let counters = Arc::new(Counters::default());
        let em = Emitter::new(pool.clone(), 0, caps, mtu);
        let mut core = TcpCore::new(config, em, counters.clone(), waker, capacity);
        core.isn_override = Some(ISS);
        Self {
            core,
            tx: TxQueue::default(),
            offers: Vec::new(),
            now: Instant::now(),
            pool,
            counters,
            client: client.parse().unwrap(),
            server: server.parse().unwrap(),
            _poller: poller,
        }
    }
    fn stats(&self) -> StackStats {
        self.counters.snapshot()
    }
    fn packet(&self, seg: &Seg) -> Packet {
        let mut buf = self.pool.allocate(128, seg.payload.len(), 0);
        buf.append(&seg.payload);
        let repr = TcpRepr {
            src_port: self.client.port(),
            dst_port: self.server.port(),
            seq: seg.seq,
            ack: seg.ack,
            flags: seg.flags,
            window: seg.window,
            urgent: 0,
            options: TcpOptions {
                mss: seg.mss,
                window_scale: seg.wscale,
                sack_permitted: seg.sack_permitted,
                timestamps: seg.ts,
                sack: &seg.sack,
            },
        };
        repr.emit(
            &IpRepr::new(self.client.ip(), self.server.ip()),
            &mut buf,
            ChecksumMode::Compute,
        )
        .unwrap();
        Packet::new(buf, Offload::none())
    }
    /// The application sends a segment; the stack runs one pass.
    fn send(&mut self, seg: Seg) {
        let packet = self.packet(&seg);
        self.send_packet(packet);
    }
    fn send_packet(&mut self, packet: Packet) {
        let offers = &mut self.offers;
        let _ = self
            .core
            .on_packet(packet, true, self.now, &mut self.tx, &mut |o| {
                offers.push(o)
            });
        self.step();
    }
    /// One pass of the loop after the device batch.
    fn step(&mut self) {
        self.step_with(4096, false);
    }
    fn step_with(&mut self, budget: usize, full: bool) {
        self.core.drain(self.now, &mut self.tx, 1024);
        self.core.on_timers(self.now, &mut self.tx);
        self.core.output(self.now, &mut self.tx, budget, full);
        self.core.wake();
    }
    /// Moves the clock and runs what is due.
    fn advance(&mut self, by: Duration) {
        self.now += by;
        self.step();
    }
    /// Runs passes until the next timer, then that timer.
    fn run_timer(&mut self) {
        let at = self.core.next_deadline().expect("a timer");
        self.now = self.now.max(at);
        self.step();
    }
    /// Everything the stack sent since the last call.
    fn out(&mut self) -> Vec<Out> {
        self.tx.take().iter().map(parse_out).collect()
    }
    fn one(&mut self) -> Out {
        let mut out = self.out();
        assert_eq!(out.len(), 1, "expected one segment, got {out:#?}");
        out.pop().unwrap()
    }
    fn none(&mut self) {
        let out = self.out();
        assert!(out.is_empty(), "expected nothing, got {out:#?}");
    }

    /// SYN, accept, SYN-ACK, ACK: an established connection.
    fn establish(&mut self, syn: Seg) -> Duplex {
        self.send(syn.clone());
        assert_eq!(self.offers.len(), 1);
        let offer = self.offers.pop().unwrap();
        let mut accepting = Box::new(offer).accept(AcceptReply::new());
        assert!(accepting.as_mut().poll(&mut cx()).is_pending());
        self.step();
        let synack = self.one();
        assert!(synack.is(SYN | ACK), "{synack:?}");
        assert_eq!((synack.seq, synack.ack), (ISS, syn.seq.wrapping_add(1)));
        let mut ack = Seg::new(syn.seq.wrapping_add(1), ISS.wrapping_add(1), ACK);
        if let (Some(_), Some((value, _))) = (synack.ts, syn.ts) {
            ack.ts = Some((value + 1, synack.ts.unwrap().0));
        }
        self.send(ack);
        match accepting.as_mut().poll(&mut cx()) {
            Poll::Ready(Ok(duplex)) => duplex,
            other => panic!("accept: {other:?}"),
        }
    }
    fn established(&mut self) -> Duplex {
        self.establish(Seg::syn(IRS))
    }
}

fn parse_out(packet: &Packet) -> Out {
    let bytes = packet.to_vec();
    let ip = IpPacket::parse(&bytes).unwrap();
    let tcp = TcpSegment::parse(ip.payload()).unwrap();
    let mut out = Out {
        seq: tcp.seq(),
        ack: tcp.ack(),
        flags: tcp.flags(),
        window: tcp.window(),
        payload: tcp.payload().to_vec(),
        mss: None,
        wscale: None,
        sack_permitted: false,
        ts: None,
        sack: Vec::new(),
        gso: packet.offload.gso,
        tail_parts: packet.tail.len(),
        tail: !packet.tail.is_empty(),
        src_port: tcp.src_port(),
        dst_port: tcp.dst_port(),
        len: bytes.len(),
    };
    for option in tcp.options() {
        match option.unwrap() {
            TcpOption::Mss(v) => out.mss = Some(v),
            TcpOption::WindowScale(v) => out.wscale = Some(v),
            TcpOption::SackPermitted => out.sack_permitted = true,
            TcpOption::Timestamps { value, echo } => out.ts = Some((value, echo)),
            TcpOption::Sack(blocks) => out.sack = blocks.iter().collect(),
            _ => {}
        }
    }
    if packet.offload.checksum.is_none() {
        assert!(transport_ok(&ip), "checksum of {out:?}");
    }
    out
}

fn transport_ok(ip: &IpPacket<'_>) -> bool {
    let mut sum = crate::checksum::pseudo_header(ip.src(), ip.dst(), 6, ip.payload().len() as u32);
    sum.add(ip.payload());
    sum.fold() == 0xffff
}

fn recv(duplex: &mut Duplex) -> Poll<io::Result<Option<Buf>>> {
    duplex.recv.as_mut().poll_recv(&mut cx())
}
fn recv_bytes(duplex: &mut Duplex) -> Vec<u8> {
    let mut out = Vec::new();
    while let Poll::Ready(Ok(Some(buf))) = recv(duplex) {
        out.extend_from_slice(buf.as_slice());
    }
    out
}
fn send(t: &mut T, duplex: &mut Duplex, bytes: &[u8]) {
    assert!(duplex.send.as_mut().poll_ready(&mut cx()).is_ready());
    let mut buf = t.pool.allocate(0, bytes.len(), 0);
    buf.append(bytes);
    duplex.send.as_mut().start_send(buf).unwrap();
}
fn close(duplex: &mut Duplex) {
    assert!(matches!(
        duplex.send.as_mut().poll_close(&mut cx()),
        Poll::Ready(Ok(()))
    ));
}

const C1: u32 = IRS + 1;
const S1: u32 = ISS + 1;

// ----- Handshake -----

#[test]
fn syn_becomes_an_offer_and_accept_completes_the_handshake() {
    let mut t = T::new(TcpConfig::default());
    t.send(Seg::syn(IRS).ts(100, 0));
    // No answer before the engine decides.
    t.none();
    assert_eq!(t.offers.len(), 1);
    assert_eq!(t.offers[0].source(), t.client);
    assert_eq!(t.offers[0].destination(), t.server);
    // A repeated SYN while the offer is pending makes no new offer.
    t.send(Seg::syn(IRS).ts(101, 0));
    t.none();
    assert_eq!(t.offers.len(), 1);
    assert_eq!(t.stats().tcp_dup_syn, 1);

    let offer = t.offers.pop().unwrap();
    let mut accepting = Box::new(offer).accept(AcceptReply::new());
    assert!(accepting.as_mut().poll(&mut cx()).is_pending());
    t.step_with(1, true);
    t.none();
    t.step();
    let synack = t.one();
    assert!(synack.is(SYN | ACK));
    assert_eq!((synack.seq, synack.ack), (ISS, C1));
    assert_eq!(synack.mss, Some(1460));
    assert_eq!(
        synack.wscale,
        Some(shift_for(TcpConfig::default().recv_buffer_max))
    );
    assert!(synack.sack_permitted);
    assert_eq!(
        synack.ts.unwrap().1,
        101,
        "echoes the latest SYN's timestamp"
    );
    // The window in a SYN-ACK is never scaled.
    assert_eq!(synack.window, 0xffff);

    t.send(
        Seg::new(C1, S1, ACK)
            .ts(102, synack.ts.unwrap().0)
            .data(&[b'h'; 1000]),
    );
    let Poll::Ready(Ok(mut duplex)) = accepting.as_mut().poll(&mut cx()) else {
        panic!("not established");
    };
    let chunk = match recv(&mut duplex) {
        Poll::Ready(Ok(Some(chunk))) => chunk,
        other => panic!("{other:?}"),
    };
    assert_eq!(chunk.as_slice(), [b'h'; 1000]);
    // The headers' space became headroom: the payload was not moved.
    assert_eq!(chunk.headroom(), 128);
    assert_eq!(t.stats().tcp_established, 1);
}

#[test]
fn rejecting_or_dropping_an_offer_resets_the_syn() {
    let mut t = T::new(TcpConfig::default());
    t.send(Seg::syn(IRS));
    let offer = t.offers.pop().unwrap();
    drop(Box::new(offer).reject(rivulet_core::error::FlowError::new(
        rivulet_core::error::FlowErrorKind::Io,
        "no",
    )));
    t.step();
    let rst = t.one();
    assert!(rst.is(RST | ACK));
    assert_eq!((rst.seq, rst.ack), (0, C1));
    assert_eq!(t.core.len(), 0);

    t.send(Seg::syn(IRS + 100));
    drop(t.offers.pop().unwrap());
    t.step();
    let rst = t.one();
    assert!(rst.is(RST | ACK));
    assert_eq!(rst.ack, IRS + 101);
    assert_eq!(t.stats().tcp_rejected, 2);
}

#[test]
fn segments_without_a_connection_are_reset() {
    let mut t = T::new(TcpConfig::default());
    t.send(Seg::new(7, 1234, ACK).data(b"x"));
    let rst = t.one();
    assert!(rst.is(RST));
    assert_eq!(rst.seq, 1234);
    t.send(Seg::new(7, 0, FIN));
    let rst = t.one();
    assert!(rst.is(RST | ACK));
    assert_eq!((rst.seq, rst.ack), (0, 8));
    // A reset is never answered.
    t.send(Seg::new(7, 0, RST));
    t.none();
    assert_eq!(t.stats().tcp_no_connection, 2);
}

#[test]
fn lost_syn_ack_is_retransmitted_then_abandoned() {
    let config = TcpConfig::default()
        .with_rto(
            Duration::from_millis(100),
            Duration::from_millis(100),
            Duration::from_secs(1),
        )
        .with_max_retransmits(15, 2);
    let mut t = T::new(config);
    t.send(Seg::syn(IRS));
    let offer = t.offers.pop().unwrap();
    let mut accepting = Box::new(offer).accept(AcceptReply::new());
    t.step();
    assert!(t.one().is(SYN | ACK));
    // A retransmitted SYN gets the SYN-ACK again at once.
    t.send(Seg::syn(IRS));
    assert!(t.one().is(SYN | ACK));
    t.run_timer();
    assert!(t.one().is(SYN | ACK));
    t.run_timer();
    assert!(t.one().is(SYN | ACK));
    // Two retransmissions by timer were allowed (the SYN's one is extra).
    t.run_timer();
    t.none();
    assert_eq!(t.core.len(), 0);
    match accepting.as_mut().poll(&mut cx()) {
        Poll::Ready(Err(e)) => assert!(e.to_string().contains("handshake"), "{e}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn bad_ack_in_syn_received_is_reset() {
    let mut t = T::new(TcpConfig::default());
    t.send(Seg::syn(IRS));
    let offer = t.offers.pop().unwrap();
    let _accepting = Box::new(offer).accept(AcceptReply::new());
    t.step();
    t.out();
    t.send(Seg::new(C1, ISS + 50, ACK));
    let rst = t.one();
    assert!(rst.is(RST));
    assert_eq!(rst.seq, ISS + 50);
}

// ----- Data, windows and close -----

#[test]
fn application_half_close_then_engine_close() {
    let mut t = T::new(TcpConfig::default());
    let mut d = t.established();
    t.out();
    t.send(Seg::new(C1, S1, ACK | FIN).data(b"request"));
    let ack = t.one();
    assert_eq!(ack.ack, C1 + 8, "data and FIN acknowledged at once");
    assert_eq!(recv_bytes(&mut d), b"request");
    assert!(
        matches!(recv(&mut d), Poll::Ready(Ok(None))),
        "EOF after FIN"
    );
    // The engine still sends (half-close), then closes.
    send(&mut t, &mut d, b"response");
    close(&mut d);
    t.step();
    let seg = t.one();
    assert!(seg.is(ACK | PSH | FIN), "{seg:?}");
    assert_eq!((seg.seq, seg.payload.as_slice()), (S1, &b"response"[..]));
    assert!(seg.tail, "payload sent as the packet's tail");
    t.send(Seg::new(C1 + 8, S1 + 9, ACK));
    t.none();
    assert_eq!(t.core.len(), 0, "LAST-ACK ends on the ACK of our FIN");
}

#[test]
fn engine_close_then_time_wait() {
    let config = TcpConfig::default().with_time_wait(Duration::from_millis(500));
    let mut t = T::new(config);
    let mut d = t.established();
    close(&mut d);
    t.step();
    let fin = t.one();
    assert!(fin.is(ACK | FIN));
    assert_eq!(fin.seq, S1);
    // FIN-WAIT-1 -> FIN-WAIT-2: the application acknowledges, keeps sending.
    t.send(Seg::new(C1, S1 + 1, ACK).data(b"more"));
    t.advance(Duration::from_millis(20));
    let ack = t.one();
    assert_eq!(ack.ack, C1 + 4);
    assert_eq!(recv_bytes(&mut d), b"more");
    assert!(matches!(
        d.send.as_mut().poll_ready(&mut cx()),
        Poll::Ready(Err(_))
    ));
    // FIN -> TIME-WAIT; a retransmitted FIN is acknowledged again.
    t.send(Seg::new(C1 + 4, S1 + 1, ACK | FIN));
    assert_eq!(t.one().ack, C1 + 5);
    t.send(Seg::new(C1 + 4, S1 + 1, ACK | FIN));
    assert_eq!(t.one().ack, C1 + 5);
    assert_eq!(t.core.len(), 1);
    t.advance(Duration::from_millis(499));
    assert_eq!(t.core.len(), 1);
    t.advance(Duration::from_millis(2));
    assert_eq!(t.core.len(), 0, "TIME-WAIT ends");
    assert!(matches!(recv(&mut d), Poll::Ready(Ok(None))));
}

#[test]
fn simultaneous_close_goes_through_closing() {
    let mut t = T::new(TcpConfig::default().with_time_wait(Duration::from_millis(10)));
    let mut d = t.established();
    close(&mut d);
    t.step();
    assert!(t.one().is(ACK | FIN));
    // The application's FIN crosses ours: it does not acknowledge ours yet.
    t.send(Seg::new(C1, S1, ACK | FIN));
    assert_eq!(t.one().ack, C1 + 1);
    // CLOSING -> TIME-WAIT on the ACK of our FIN.
    t.send(Seg::new(C1 + 1, S1 + 1, ACK));
    t.none();
    assert_eq!(t.core.len(), 1);
    t.advance(Duration::from_millis(11));
    assert_eq!(t.core.len(), 0);
}

#[test]
fn resets_follow_rfc_5961() {
    let mut t = T::new(TcpConfig::default());
    let mut d = t.established();
    t.out();
    // Out of window: ignored.
    t.send(Seg::new(C1.wrapping_add(1 << 30), 0, RST));
    t.none();
    // In the window but not exact: challenge ACK.
    t.send(Seg::new(C1 + 10, 0, RST));
    let ack = t.one();
    assert!(ack.is(ACK));
    assert_eq!(ack.ack, C1);
    assert_eq!(t.core.len(), 1);
    // Exact: the connection resets; both halves see it.
    t.send(Seg::new(C1, 0, RST));
    t.none();
    assert_eq!(t.core.len(), 0);
    match recv(&mut d) {
        Poll::Ready(Err(e)) => assert_eq!(e.kind(), io::ErrorKind::ConnectionReset),
        other => panic!("{other:?}"),
    }
    match d.send.as_mut().poll_ready(&mut cx()) {
        Poll::Ready(Err(e)) => assert_eq!(e.kind(), io::ErrorKind::ConnectionReset),
        other => panic!("{other:?}"),
    }
    let stats = t.stats();
    assert_eq!((stats.tcp_rst_received, stats.tcp_challenge_acks), (1, 1));
}

#[test]
fn syn_on_an_established_connection_gets_a_challenge_ack() {
    let mut t = T::new(TcpConfig::default());
    let _d = t.established();
    t.out();
    t.send(Seg::syn(IRS + 77));
    let ack = t.one();
    assert!(ack.is(ACK));
    assert_eq!(ack.ack, C1);
    assert_eq!(t.offers.len(), 0);
}

#[test]
fn dropping_the_send_half_without_closing_aborts() {
    let mut t = T::new(TcpConfig::default());
    let d = t.established();
    t.out();
    drop(d);
    t.step();
    let rst = t.one();
    assert!(rst.is(RST | ACK));
    assert_eq!((rst.seq, rst.ack), (S1, C1));
    assert_eq!(t.core.len(), 0);
    assert_eq!(t.stats().tcp_aborted, 1);
}

#[test]
fn sequence_numbers_wrap_in_both_directions() {
    let near = u32::MAX - 3;
    let mut t = T::new(TcpConfig::default());
    t.core.isn_override = Some(near);
    t.send(Seg::syn(near));
    let offer = t.offers.pop().unwrap();
    let mut accepting = Box::new(offer).accept(AcceptReply::new());
    t.step();
    let synack = t.one();
    assert_eq!((synack.seq, synack.ack), (near, near.wrapping_add(1)));
    let (c, s) = (near.wrapping_add(1), near.wrapping_add(1));
    t.send(Seg::new(c, s, ACK));
    let Poll::Ready(Ok(mut d)) = accepting.as_mut().poll(&mut cx()) else {
        panic!()
    };
    // Ten bytes each way cross the wrap.
    t.send(Seg::new(c, s, ACK).data(b"0123456789"));
    t.send(Seg::new(c.wrapping_add(10), s, ACK).data(b"abcdef"));
    assert_eq!(t.one().ack, c.wrapping_add(16));
    assert_eq!(recv_bytes(&mut d), b"0123456789abcdef");
    send(&mut t, &mut d, b"0123456789");
    t.step();
    let seg = t.one();
    assert_eq!(seg.seq, s);
    t.send(Seg::new(c.wrapping_add(16), s.wrapping_add(10), ACK));
    assert_eq!(t.stats().tcp_bad_ack, 0);
    send(&mut t, &mut d, b"x");
    t.step();
    assert_eq!(t.one().seq, s.wrapping_add(10));
}

#[test]
fn window_scale_is_negotiated_and_capped() {
    assert_eq!(shift_for(0xffff), 0);
    assert_eq!(shift_for(0x10000), 1);
    assert_eq!(shift_for(4 << 20), 7);
    assert_eq!(shift_for(usize::MAX), 14);

    // The peer asks for 15: treated as 14 (RFC 7323 section 2.3).
    let mut t = T::new(TcpConfig::default());
    let mut syn = Seg::syn(IRS);
    syn.wscale = Some(15);
    let mut d = t.establish(syn);
    t.out();
    // Its window field 1 then means 16 KiB: room for exactly 16384 bytes.
    t.send(Seg::new(C1, S1, ACK).window(1));
    let big = vec![7u8; 40_000];
    send(&mut t, &mut d, &big);
    t.step();
    // The initial congestion window (ten segments) is below that.
    let sent: usize = t.out().iter().map(|o| o.payload.len()).sum();
    assert_eq!(sent, 14600);
    // Once acknowledged the congestion window doubles and the 16 KiB send
    // window limits: eleven full segments, and the 324 bytes left in the
    // window wait for a full segment (sender-side silly window avoidance).
    t.send(Seg::new(C1, S1 + 14600, ACK).window(1));
    let sent: usize = t.out().iter().map(|o| o.payload.len()).sum();
    assert_eq!(sent, 11 * 1460);

    // Without the option from the peer, neither side scales.
    let mut t = T::new(TcpConfig::default());
    let mut syn = Seg::syn(IRS);
    syn.wscale = None;
    t.send(syn);
    let offer = t.offers.pop().unwrap();
    let _a = Box::new(offer).accept(AcceptReply::new());
    t.step();
    let synack = t.one();
    assert_eq!(synack.wscale, None);
}

#[test]
fn scaled_window_does_not_grant_credit_for_rounding() {
    // The SYN-ACK promises 8192 bytes. Each subsequent window unit is
    // eight bytes. Keep the reader stalled across sub-unit ACKs.
    let mut t = T::new(TcpConfig::default().with_recv_buffer(8192, 256 << 10));
    let mut d = t.establish(Seg::syn(IRS));
    t.out();
    let mut seq = C1;
    for _ in 0..16 {
        t.send(Seg::new(seq, S1, ACK).data(&[1]));
        seq += 1;
    }
    let acks = t.out();
    let last = acks.last().unwrap();
    assert_eq!(last.ack + u32::from(last.window) * 8, C1 + 8192);
    // Leave two bytes in the original window. A scaled zero cannot
    // revoke our promise to accept them if they are already in flight.
    for chunk in [1; 8190 - 16].chunks(1024) {
        t.send(Seg::new(seq, S1, ACK).data(chunk));
        seq += chunk.len() as u32;
    }
    let acks = t.out();
    let last = acks.last().unwrap();
    assert_eq!((last.ack, last.window), (C1 + 8190, 0));
    t.send(Seg::new(seq, S1, ACK).data(&[1, 1]));
    let Poll::Ready(Ok(Some(all))) = recv(&mut d) else {
        panic!("expected queued data")
    };
    assert_eq!(all.as_slice().len(), 8192);
}

#[test]
fn slow_reader_closes_the_window_and_reading_reopens_it() {
    // 8 KiB of window, no growth, so the numbers are easy.
    let config = TcpConfig::default().with_recv_buffer(8192, 8192);
    let mut t = T::new(config);
    let mut syn = Seg::syn(IRS);
    syn.wscale = None;
    let mut d = t.establish(syn);
    t.out();
    let chunk = vec![1u8; 1024];
    let mut seq = C1;
    for _ in 0..8 {
        t.send(Seg::new(seq, S1, ACK).data(&chunk));
        seq += 1024;
    }
    let acks = t.out();
    let last = acks.last().unwrap();
    assert_eq!((last.ack, last.window), (seq, 0), "window closed");
    // Data beyond the window is not accepted, only acknowledged.
    t.send(Seg::new(seq, S1, ACK).data(&chunk));
    let ack = t.one();
    assert_eq!((ack.ack, ack.window), (seq, 0));
    assert_eq!(t.stats().tcp_out_of_window, 0, "a zero-window probe");
    // One read takes every small payload queued (gathered into one chunk),
    // which reopens the whole window with one update.
    let Poll::Ready(Ok(Some(all))) = recv(&mut d) else {
        panic!("data queued")
    };
    assert_eq!(all.as_slice().len(), 8 * 1024);
    assert!(recv(&mut d).is_pending());
    t.step();
    let update = t.one();
    assert_eq!((update.ack, update.window), (seq, 8192));
    assert_eq!(t.stats().tcp_window_updates, 1);
}

#[test]
fn small_payloads_are_gathered_in_order() {
    let config = TcpConfig::default().with_recv_buffer(1 << 20, 1 << 20);
    let mut t = T::new(config);
    let mut d = t.establish(Seg::syn(IRS));
    t.out();
    let mut seq = C1;
    let mut sent = Vec::new();
    // 100 KiB in 1000-byte payloads: more than one gathered chunk.
    for i in 0..100u32 {
        let payload: Vec<u8> = (0..1000).map(|j| (i * 7 + j) as u8).collect();
        t.send(Seg::new(seq, S1, ACK).data(&payload));
        seq += 1000;
        sent.extend(payload);
    }
    let mut got = Vec::new();
    let mut chunks = 0;
    while let Poll::Ready(Ok(Some(buf))) = recv(&mut d) {
        assert!(buf.as_slice().len() <= 64 << 10);
        got.extend_from_slice(buf.as_slice());
        chunks += 1;
    }
    assert_eq!(got, sent);
    assert_eq!(chunks, 2);
}

#[test]
fn compact_gather_storage_includes_framing() {
    let config = TcpConfig::default().with_recv_gather_buffer(16 << 10);
    let mut t = T::new(config);
    let mut d = t.establish(Seg::syn(IRS));
    d.recv.as_mut().set_alloc_hint(AllocHint::new(512, 512));
    t.out();
    for index in 0..17 {
        t.send(Seg::new(C1 + index * 1000, S1, ACK).data(&[index as u8; 1000]));
    }

    let Poll::Ready(Ok(Some(first))) = recv(&mut d) else {
        panic!("first gathered chunk");
    };
    assert_eq!((first.headroom(), first.as_slice().len()), (512, 15_000));
    assert_eq!(
        first.headroom() + first.as_slice().len() + first.tailroom(),
        16 << 10
    );
    for (index, payload) in first.as_slice().as_chunks::<1000>().0.iter().enumerate() {
        assert_eq!(payload, &[index as u8; 1000]);
    }

    let Poll::Ready(Ok(Some(rest))) = recv(&mut d) else {
        panic!("remaining gathered chunk");
    };
    assert_eq!(rest.as_slice().len(), 2000);
    assert_eq!(&rest.as_slice()[..1000], &[15; 1000]);
    assert_eq!(&rest.as_slice()[1000..], &[16; 1000]);
    assert!(recv(&mut d).is_pending());
}

#[test]
fn receive_buffer_grows_while_the_engine_keeps_up() {
    let config = TcpConfig::default().with_recv_buffer(8192, 32768);
    let mut t = T::new(config);
    let mut syn = Seg::syn(IRS);
    syn.wscale = None;
    let mut d = t.establish(syn);
    t.out();
    let mut seq = C1;
    let mut windows = Vec::new();
    let mut window = 8192u32;
    // The peer fills each window; the engine reads everything at once.
    for _ in 0..6 {
        let mut left = window;
        while left > 0 {
            let n = left.min(1000);
            t.send(Seg::new(seq, S1, ACK).data(&vec![0; n as usize]));
            seq += n;
            left -= n;
        }
        assert_eq!(recv_bytes(&mut d).len(), window as usize);
        t.advance(Duration::from_millis(10));
        window = u32::from(t.out().last().expect("an ACK").window);
        windows.push(window);
    }
    // 8 KiB, then doubling up to the 32 KiB limit (capped at 65535 without
    // window scaling, so 32768 shows as is).
    assert_eq!(*windows.last().unwrap(), 32768, "{windows:?}");
    assert!(windows.windows(2).all(|w| w[0] <= w[1]), "{windows:?}");
}

#[test]
fn delayed_ack_and_ack_coalescing() {
    let mut t = T::new(TcpConfig::default().with_delayed_ack(Duration::from_millis(10)));
    let _d = t.established();
    t.out();
    // One segment: the ACK waits.
    t.send(Seg::new(C1, S1, ACK).data(b"a"));
    t.none();
    t.advance(Duration::from_millis(9));
    t.none();
    t.advance(Duration::from_millis(1));
    assert_eq!(t.one().ack, C1 + 1);
    // Two segments in one batch: one ACK for both, at once.
    let p1 = t.packet(&Seg::new(C1 + 1, S1, ACK).data(b"b"));
    let p2 = t.packet(&Seg::new(C1 + 2, S1, ACK).data(b"c"));
    let offers = &mut t.offers;
    for p in [p1, p2] {
        let _ = t
            .core
            .on_packet(p, true, t.now, &mut t.tx, &mut |o| offers.push(o));
    }
    t.step();
    assert_eq!(t.one().ack, C1 + 3);
}

// ----- Out of order and SACK -----

#[test]
fn out_of_order_data_is_queued_and_sacked() {
    let mut t = T::new(TcpConfig::default());
    let mut d = t.established();
    t.out();
    t.send(Seg::new(C1 + 10, S1, ACK).data(&[2; 10]));
    let ack = t.one();
    assert_eq!(ack.ack, C1);
    assert_eq!(ack.sack, [(C1 + 10, C1 + 20)]);
    t.send(Seg::new(C1 + 30, S1, ACK).data(&[4; 10]));
    // The most recent block first.
    assert_eq!(t.one().sack, [(C1 + 30, C1 + 40), (C1 + 10, C1 + 20)]);
    t.send(Seg::new(C1 + 20, S1, ACK).data(&[3; 10]));
    assert_eq!(t.one().sack, [(C1 + 10, C1 + 40)]);
    assert!(recv_bytes(&mut d).is_empty());
    // Filling the hole delivers everything in order, acknowledged at once.
    t.send(Seg::new(C1, S1, ACK).data(&[1; 10]));
    let ack = t.one();
    assert_eq!(ack.ack, C1 + 40);
    assert!(ack.sack.is_empty());
    let got = recv_bytes(&mut d);
    let want: Vec<u8> = [1u8, 2, 3, 4].iter().flat_map(|&b| [b; 10]).collect();
    assert_eq!(got, want);
    assert_eq!(t.stats().tcp_ooo_segments, 3);
}

#[test]
fn sack_blocks_shrink_data_segments_to_fit_the_mtu() {
    let mut t = T::new(TcpConfig::default());
    let mut d = t.establish(Seg::syn(IRS).ts(1, 0));
    t.out();
    // Three holes: every segment we send now carries three SACK blocks.
    for i in 0..3u32 {
        t.send(
            Seg::new(C1 + 100 + 200 * i, S1, ACK)
                .ts(2, 0)
                .data(&[1; 100]),
        );
    }
    t.out();
    send(&mut t, &mut d, &vec![9u8; 6000]);
    t.step();
    let out = t.out();
    assert!(!out.is_empty());
    for o in &out {
        assert_eq!(o.sack.len(), 3);
        assert!(o.len <= 1500, "{} bytes on a 1500-byte link", o.len);
    }
    // 1460 - 12 (timestamps) - 28 (three SACK blocks).
    assert_eq!(out[0].payload.len(), 1420);
}

#[test]
fn full_out_of_order_queue_drops_segments() {
    let mut t = T::new(TcpConfig::default().with_ooo_segments_max(2));
    let mut d = t.established();
    for i in 1..=3u32 {
        t.send(Seg::new(C1 + 20 * i, S1, ACK).data(&[i as u8; 10]));
    }
    assert_eq!(t.stats().tcp_ooo_dropped, 1);
    t.out();
    // Fill in order; each fill releases the queued segment after it.
    for at in [0, 10, 30, 50] {
        t.send(Seg::new(C1 + at, S1, ACK).data(&[0; 10]));
    }
    t.advance(Duration::from_millis(10));
    let ack = t.out().pop().unwrap();
    // The dropped third segment is a hole now.
    assert_eq!(ack.ack, C1 + 60);
    assert_eq!(recv_bytes(&mut d).len(), 60);
}

#[test]
fn ooo_queue_trims_overlaps() {
    let pool = BufPool::new(1 << 20);
    let buf = |b: &[u8]| {
        let mut x = pool.allocate(0, b.len(), 0);
        x.append(b);
        x
    };
    let mut q = Ooo::default();
    assert_eq!(q.insert(100, buf(b"bbbb"), 8), OooInsert::Queued);
    // Covered entirely.
    assert_eq!(q.insert(101, buf(b"bb"), 8), OooInsert::Duplicate);
    // Overlaps the start: trimmed.
    assert_eq!(q.insert(98, buf(b"aaBB"), 8), OooInsert::Queued);
    // Covers an existing one: replaces it.
    assert_eq!(q.insert(110, buf(b"dd"), 8), OooInsert::Queued);
    assert_eq!(q.insert(108, buf(b"ccDDee"), 8), OooInsert::Queued);
    assert_eq!(q.bytes(), 2 + 4 + 6);
    let mut ranges = Vec::new();
    q.sack_ranges(&mut ranges);
    assert_eq!(ranges, [(108, 114), (98, 104)]);
    let mut got = Vec::new();
    let mut next = 98;
    while let Some(b) = q.pop(next) {
        next += b.as_slice().len() as u64;
        got.extend_from_slice(b.as_slice());
    }
    assert_eq!((got.as_slice(), next), (&b"aabbbb"[..], 104));
    assert!(q.pop(104).is_none());
}

/// An established connection that sent `n` segments of 1000 bytes and has
/// not had them acknowledged.
fn sender(config: TcpConfig, n: usize, sack: bool) -> (T, Duplex) {
    let mut t = T::new(config);
    let mut syn = Seg::syn(IRS);
    syn.mss = Some(1000);
    syn.sack_permitted = sack;
    let mut d = t.establish(syn);
    t.out();
    let data: Vec<u8> = (0..n * 1000).map(|i| (i / 1000) as u8).collect();
    send(&mut t, &mut d, &data);
    t.step();
    let out = t.out();
    assert_eq!(out.len(), n);
    (t, d)
}

#[test]
fn sack_drives_retransmission_of_the_hole() {
    let (mut t, _d) = sender(TcpConfig::default(), 6, true);
    // Segment 1 (S1+1000..2000) is lost; 2..5 arrive and are SACKed.
    for k in 2..=5u32 {
        t.send(Seg::new(C1, S1 + 1000, ACK).sack(&[(S1 + 2000, S1 + 1000 * k + 1000)]));
    }
    let out = t.out();
    let rtx: Vec<_> = out.iter().filter(|o| !o.payload.is_empty()).collect();
    assert_eq!(rtx.len(), 1, "{out:#?}");
    assert_eq!(rtx[0].seq, S1 + 1000);
    assert_eq!(rtx[0].payload, [1; 1000]);
    assert_eq!(t.stats().tcp_fast_recoveries, 1);
    // Acknowledging the hole ends recovery; nothing more to send.
    t.send(Seg::new(C1, S1 + 6000, ACK));
    t.none();
    assert_eq!(t.stats().tcp_retransmits, 1);
}

/// A peer that selectively acknowledges every other byte: walking all of
/// that for each of its segments took minutes here.
#[test]
fn a_peer_cannot_make_the_scoreboard_as_long_as_it_likes() {
    let (mut t, _d) = sender(TcpConfig::default(), 8, true);
    let started = Instant::now();
    for i in 0..1000 {
        let at = |k: u32| (S1 + 1 + 8 * i + 2 * k, S1 + 2 + 8 * i + 2 * k);
        t.send(Seg::new(C1, S1, ACK).sack(&[at(0), at(1), at(2)]));
        t.out();
    }
    assert!(started.elapsed() < Duration::from_secs(20));
    // What it really has still counts.
    t.send(Seg::new(C1, S1 + 8000, ACK));
    t.none();
}

#[test]
fn sack_of_new_data_recovers_a_lost_retransmission_before_timeout() {
    let (mut t, mut d) = sender(TcpConfig::default(), 8, true);
    let ack = |end| Seg::new(C1, S1, ACK).sack(&[(S1 + 1000, S1 + end)]);
    t.send(ack(8000));
    assert_eq!(data_seqs(&mut t), [S1]);

    // Lose the retransmission too. Only data sent after it is evidence.
    send(&mut t, &mut d, &[42; 3000]);
    t.step();
    assert_eq!(data_seqs(&mut t), [S1 + 8000, S1 + 9000, S1 + 10000]);
    t.send(ack(8000));
    t.none();
    for _ in 0..2 {
        // The right edge advanced by three segments, but only two arrived.
        t.send(Seg::new(C1, S1, ACK).sack(&[(S1 + 9000, S1 + 11000)]));
        t.none();
    }
    t.send(ack(11000));
    assert_eq!(data_seqs(&mut t), [S1]);
    t.send(ack(11000));
    t.none();
    t.send(Seg::new(C1, S1 + 11000, ACK));
    t.none();
    assert_eq!(t.stats().tcp_fast_recoveries, 2);
    assert_eq!(t.stats().tcp_rto_timeouts, 0);
}

#[test]
fn three_duplicate_acks_trigger_fast_retransmit_without_sack() {
    let (mut t, _d) = sender(TcpConfig::default(), 6, false);
    t.send(Seg::new(C1, S1 + 1000, ACK));
    for _ in 0..2 {
        t.send(Seg::new(C1, S1 + 1000, ACK));
        t.none();
    }
    t.send(Seg::new(C1, S1 + 1000, ACK));
    let rtx = t.one();
    assert_eq!((rtx.seq, rtx.payload.len()), (S1 + 1000, 1000));
    // A partial acknowledgment retransmits the next segment (RFC 6582).
    t.send(Seg::new(C1, S1 + 3000, ACK));
    let rtx = t.out().into_iter().find(|o| !o.payload.is_empty()).unwrap();
    assert_eq!(rtx.seq, S1 + 3000);
}

#[test]
fn retransmission_timeout_backs_off_and_gives_up() {
    let config = TcpConfig::default()
        .with_rto(
            Duration::from_millis(200),
            Duration::from_millis(200),
            Duration::from_secs(10),
        )
        .with_max_retransmits(3, 5);
    let (mut t, mut d) = sender(config, 2, true);
    let start = t.now;
    let mut times = Vec::new();
    for _ in 0..3 {
        t.run_timer();
        let out = t.out();
        assert_eq!(out[0].seq, S1, "goes back to the first unacknowledged byte");
        times.push(t.now - start);
    }
    assert_eq!(
        times,
        [200, 600, 1400].map(Duration::from_millis),
        "the timeout doubles each time"
    );
    t.run_timer();
    let rst = t.one();
    assert!(rst.is(RST | ACK));
    assert_eq!(t.core.len(), 0);
    match recv(&mut d) {
        Poll::Ready(Err(e)) => assert_eq!(e.kind(), io::ErrorKind::TimedOut),
        other => panic!("{other:?}"),
    }
    assert_eq!(t.stats().tcp_rto_timeouts, 3);
}

/// Data segments sent after `t`'s last step, by sequence number.
fn data_seqs(t: &mut T) -> Vec<u32> {
    t.out()
        .into_iter()
        .filter(|o| !o.payload.is_empty())
        .map(|o| o.seq)
        .collect()
}

#[test]
fn a_timeout_keeps_what_the_receiver_selectively_acknowledged() {
    let (mut t, _d) = sender(TcpConfig::default(), 6, true);
    // Segment 5 arrived; one SACK is not enough to call the others lost.
    t.send(Seg::new(C1, S1, ACK).sack(&[(S1 + 4000, S1 + 5000)]));
    t.none();
    t.run_timer();
    assert_eq!(data_seqs(&mut t), [S1], "one segment after the timeout");
    // Later acknowledgments leave the block out, as receivers do once
    // more recent blocks crowd it out of their few slots.
    let mut resent = vec![S1];
    for ack in [1000, 2000, 3000, 4000] {
        t.send(Seg::new(C1, S1 + ack, ACK));
        resent.extend(data_seqs(&mut t));
    }
    t.send(Seg::new(C1, S1 + 5000, ACK));
    resent.extend(data_seqs(&mut t));
    assert_eq!(
        resent,
        [S1, S1 + 1000, S1 + 2000, S1 + 3000, S1 + 5000],
        "the selectively acknowledged segment is not sent again"
    );
}

#[test]
fn a_second_timeout_forgets_selective_acknowledgments() {
    // The receiver may have discarded what it selectively acknowledged
    // (RFC 2018 section 8): a second timeout in a row starts over.
    let (mut t, _d) = sender(TcpConfig::default(), 6, true);
    t.send(Seg::new(C1, S1, ACK).sack(&[(S1 + 4000, S1 + 5000)]));
    t.none();
    t.run_timer();
    assert_eq!(data_seqs(&mut t), [S1]);
    t.run_timer();
    assert_eq!(data_seqs(&mut t), [S1]);
    let mut resent = Vec::new();
    for ack in [1000, 2000, 3000, 4000, 5000] {
        t.send(Seg::new(C1, S1 + ack, ACK));
        resent.extend(data_seqs(&mut t));
    }
    assert!(resent.contains(&(S1 + 4000)), "{resent:?}");
}

#[test]
fn refused_packets_are_marked_lost_and_sent_again() {
    let (mut t, _d) = sender(TcpConfig::default(), 3, true);
    // The device refused the second segment.
    let conn = super::ConnId {
        slot: 0,
        generation: 0,
    };
    let base = super::seq::initial(ISS) + 1;
    t.core.on_tx_dropped(conn, base + 1000, base + 2000, true);
    t.step_with(1, true);
    t.none();
    t.step();
    let rtx = t.one();
    assert_eq!((rtx.seq, rtx.payload.len()), (S1 + 1000, 1000));
    let stats = t.stats();
    assert_eq!((stats.tcp_local_losses, stats.tcp_fast_recoveries), (1, 0));
}

#[test]
fn a_full_device_only_revisits_connections_with_events() {
    for count in [2, 32, 256] {
        let mut t = T::new(TcpConfig::default().with_delayed_ack(Duration::ZERO));
        let mut streams = Vec::new();
        for i in 0..count {
            t.client.set_port(40000 + i);
            streams.push(t.established());
        }
        t.out();
        for stream in &mut streams {
            send(&mut t, stream, &[1; 1600]);
        }
        t.step_with(1, true);
        t.none();
        t.core.output_visits = 0;
        for i in 0..8 {
            // Only the last peer is active. ACKs must still be generated.
            let packet = t.packet(&Seg::new(C1 + i, S1, ACK).data(b"x"));
            assert!(
                t.core
                    .on_packet(packet, true, t.now, &mut t.tx, &mut |_| unreachable!())
                    .is_ok()
            );
            t.step_with(1, true);
            let ack = t.one();
            assert!(ack.is(ACK));
            assert_eq!(ack.ack, C1 + i + 1);
            t.step_with(1, true);
            assert_eq!(t.core.output_visits, i as usize + 1);
        }
        // An abort unlinks its waiter, and a queued FIN survives the stall.
        drop(streams.pop());
        close(&mut streams[0]);
        t.step_with(1, true);
        assert_eq!(t.core.len(), usize::from(count - 1));
        t.out();
        t.core.output_visits = 0;
        for seq in [S1, S1 + 1460] {
            for i in 0..count - 1 {
                t.step_with(1, false);
                let out = t.one();
                assert_eq!((out.dst_port, out.seq), (40000 + i, seq));
                assert_eq!(out.flags.contains(FIN), i == 0 && seq > S1);
            }
        }
        assert_eq!(t.core.output_visits, 2 * usize::from(count - 1));
        assert!(!t.core.has_ready());
    }
}

#[test]
fn retransmission_timeout_waits_for_device_space() {
    let (mut t, _d) = sender(TcpConfig::default(), 1, true);
    t.now = t.core.next_deadline().unwrap();
    t.step_with(1, true);
    t.none();
    assert_eq!(t.stats().tcp_rto_timeouts, 1);
    assert!(t.core.next_deadline().is_none_or(|at| at > t.now));
    t.step_with(1, false);
    assert_eq!(t.one().seq, S1);
    assert_eq!(t.stats().tcp_retransmits, 1);
    assert!(!t.core.has_ready());
}

#[test]
fn zero_window_is_probed() {
    let config = TcpConfig::default().with_rto(
        Duration::from_millis(100),
        Duration::from_millis(100),
        Duration::from_secs(10),
    );
    let mut t = T::new(config);
    let mut d = t.established();
    t.out();
    t.send(Seg::new(C1, S1, ACK).window(0));
    send(&mut t, &mut d, b"waiting");
    t.step();
    t.none();
    t.run_timer();
    let probe = t.one();
    assert_eq!(
        (probe.seq, probe.payload.len()),
        (ISS, 0),
        "seq SND.UNA - 1"
    );
    // Still closed: probing continues with backoff.
    t.send(Seg::new(C1, S1, ACK).window(0));
    t.run_timer();
    assert_eq!(t.one().seq, ISS);
    // The window opens: the data goes.
    t.send(Seg::new(C1, S1, ACK).window(100));
    let seg = t.one();
    assert_eq!(seg.payload, b"waiting");
    assert_eq!(t.stats().tcp_window_probes, 2);
}

#[test]
fn keepalive_probes_then_resets() {
    let ka = super::Keepalive::new(Duration::from_secs(10), Duration::from_secs(1), 2);
    let mut t = T::new(TcpConfig::default().with_keepalive(Some(ka)));
    let mut d = t.established();
    t.out();
    t.advance(Duration::from_secs(10));
    let probe = t.one();
    assert_eq!(probe.seq, ISS);
    // An answer restarts the idle time.
    t.send(Seg::new(C1, S1, ACK));
    t.advance(Duration::from_secs(9));
    t.none();
    t.advance(Duration::from_secs(1));
    t.one();
    t.advance(Duration::from_secs(1));
    t.one();
    t.advance(Duration::from_secs(1));
    assert!(t.one().is(RST | ACK));
    assert_eq!(t.core.len(), 0);
    assert!(matches!(recv(&mut d), Poll::Ready(Err(_))));
    assert_eq!(t.stats().tcp_keepalive_probes, 3);
}

#[test]
fn paws_drops_old_timestamps() {
    let mut t = T::new(TcpConfig::default());
    let mut d = t.establish(Seg::syn(IRS).ts(1000, 0));
    t.out();
    t.send(Seg::new(C1, S1, ACK).ts(1005, 0).data(b"new"));
    t.send(Seg::new(C1 + 3, S1, ACK).ts(999, 0).data(b"old"));
    let out = t.out();
    assert_eq!(out.last().unwrap().ack, C1 + 3);
    assert_eq!(recv_bytes(&mut d), b"new");
    assert_eq!(t.stats().tcp_paws_dropped, 1);
}

#[test]
fn time_wait_yields_to_a_newer_syn() {
    let mut t = T::new(TcpConfig::default().with_time_wait(Duration::from_secs(60)));
    let mut d = t.established();
    close(&mut d);
    t.step();
    t.send(Seg::new(C1, S1 + 1, ACK | FIN));
    t.out();
    assert_eq!(t.core.len(), 1);
    // An old SYN is not a new connection.
    t.send(Seg::syn(IRS));
    assert!(t.offers.is_empty());
    t.out();
    t.send(Seg::syn(IRS + 100_000));
    assert_eq!(t.offers.len(), 1);
    assert_eq!(t.stats().tcp_time_wait_reuse, 1);
}

#[test]
fn super_segments_in_and_out() {
    let mut caps = OffloadCaps::default();
    caps.tcp_gso = true;
    caps.checksum = true;
    caps.max_packet = 65535;
    let mut t = T::with(
        TcpConfig::default(),
        caps,
        1500,
        "10.0.0.2:40000",
        "192.0.2.1:443",
    );
    let mut d = t.established();
    t.out();
    // In: one 30000-byte super-segment counts as many segments, so it is
    // acknowledged at once; its checksum is partial and not verified.
    let mut packet = t.packet(&Seg::new(C1, S1, ACK).data(&vec![9; 30000]));
    packet.offload = Offload::none().with_gso(Gso {
        kind: GsoKind::TcpV4,
        header_len: 40,
        segment_size: 1460,
    });
    let bytes = packet.buf.as_slice().len();
    packet.buf.truncate(bytes);
    t.send_packet(packet);
    assert_eq!(t.one().ack, C1 + 30000);
    assert_eq!(recv_bytes(&mut d).len(), 30000);
    // Out: one super-segment with GSO metadata instead of 1460-byte cuts.
    let mut buf = t.pool.allocate(0, 50_000, 0);
    buf.append(&vec![5; 50_000]);
    assert!(d.send.as_mut().poll_ready(&mut cx()).is_ready());
    d.send.as_mut().start_send(buf).unwrap();
    t.step();
    let out = t.out();
    let gso = out[0].gso.expect("a super-segment");
    assert_eq!((gso.kind, gso.segment_size), (GsoKind::TcpV4, 1460));
    // The initial window (10 segments) bounds it.
    assert_eq!(out[0].payload.len(), 14600);
    assert_eq!(out.len(), 1);
}

#[test]
fn an_expired_super_segment_delay_does_not_spin_while_blocked() {
    let mut caps = OffloadCaps::default();
    caps.tcp_gso = true;
    caps.checksum = true;
    caps.max_packet = 65535;
    let mut t = T::with(
        TcpConfig::default(),
        caps,
        1500,
        "10.0.0.2:40000",
        "192.0.2.1:443",
    );
    let mut d = t.established();
    // Measure an RTT, then leave two segments in flight so a short tail waits.
    send(&mut t, &mut d, b"x");
    t.step();
    t.one();
    t.now += Duration::from_millis(10);
    t.send(Seg::new(C1, S1 + 1, ACK));
    send(&mut t, &mut d, &[1; 3000]);
    t.step();
    assert_eq!(t.one().payload.len(), 3000);
    send(&mut t, &mut d, b"tail");
    t.step();
    t.none();
    t.now = t.core.next_deadline().unwrap();
    t.step_with(1, true);
    t.none();
    assert!(t.core.next_deadline().unwrap() > t.now);
    t.step();
    assert_eq!(t.one().payload, b"tail");
}

#[test]
fn super_segments_span_the_engines_chunks() {
    // Small chunks from the engine (HTTP/2 frames, say) still go out in
    // super-segments: one packet's tail takes up to `TAIL_PARTS` of them.
    let mut caps = OffloadCaps::default();
    caps.tcp_gso = true;
    caps.checksum = true;
    caps.max_packet = 65535;
    let mut t = T::with(
        TcpConfig::default(),
        caps,
        1500,
        "10.0.0.2:40000",
        "192.0.2.1:443",
    );
    let mut d = t.established();
    t.out();
    let mut expected = Vec::new();
    for i in 0..12u8 {
        let chunk = vec![i; 1000];
        send(&mut t, &mut d, &chunk);
        expected.extend_from_slice(&chunk);
    }
    t.step();
    let out = t.out();
    let sizes: Vec<_> = out
        .iter()
        .map(|o| (o.payload.len(), o.tail_parts))
        .collect();
    assert_eq!(sizes, [(8000, 8), (4000, 4)]);
    assert!(out[0].gso.is_some());
    let sent: Vec<u8> = out.iter().flat_map(|o| o.payload.clone()).collect();
    assert_eq!(sent, expected);
}

#[test]
fn segments_over_odd_chunks_have_their_checksum() {
    // Without offloads the stack sums the checksum over the tail's parts;
    // odd lengths must not shift the words (the harness checks it).
    let mut t = T::new(TcpConfig::default());
    let mut d = t.established();
    t.out();
    for (i, len) in [333usize, 334, 333].into_iter().enumerate() {
        send(&mut t, &mut d, &vec![i as u8 + 1; len]);
    }
    t.step();
    let out = t.out();
    assert_eq!(out.len(), 1);
    assert_eq!((out[0].payload.len(), out[0].tail_parts), (1000, 3));
}

#[test]
fn many_tiny_segments_are_compacted() {
    let mut t = T::new(TcpConfig::default());
    let mut d = t.established();
    t.send(Seg::new(C1, S1, ACK).data(b"x"));
    let Poll::Ready(Ok(Some(buf))) = recv(&mut d) else {
        panic!()
    };
    // Copied into a small buffer of its own.
    assert!(buf.headroom() + buf.tailroom() < 64, "{buf:?}");
}

// ----- More transitions -----

#[test]
fn reset_while_offered_fails_the_accept() {
    let mut t = T::new(TcpConfig::default());
    t.send(Seg::syn(IRS));
    let offer = t.offers.pop().unwrap();
    // A reset at the wrong sequence number is ignored.
    t.send(Seg::new(IRS + 500, 0, RST));
    assert_eq!(t.core.len(), 1);
    t.send(Seg::new(C1, 0, RST));
    assert_eq!(t.core.len(), 0);
    let mut accepting = Box::new(offer).accept(AcceptReply::new());
    t.step();
    t.none();
    assert!(matches!(
        accepting.as_mut().poll(&mut cx()),
        Poll::Ready(Err(_))
    ));
}

#[test]
fn reset_in_syn_received_fails_the_accept() {
    let mut t = T::new(TcpConfig::default());
    t.send(Seg::syn(IRS));
    let offer = t.offers.pop().unwrap();
    let mut accepting = Box::new(offer).accept(AcceptReply::new());
    t.step();
    assert!(t.one().is(SYN | ACK));
    assert!(accepting.as_mut().poll(&mut cx()).is_pending());
    t.send(Seg::new(C1, 0, RST));
    assert_eq!(t.core.len(), 0);
    match accepting.as_mut().poll(&mut cx()) {
        Poll::Ready(Err(e)) => assert!(e.to_string().contains("reset"), "{e}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn fin_with_the_ack_of_ours_goes_straight_to_time_wait() {
    let mut t = T::new(TcpConfig::default().with_time_wait(Duration::from_millis(50)));
    let mut d = t.established();
    close(&mut d);
    t.step();
    assert!(t.one().is(ACK | FIN));
    // FIN-WAIT-1: one segment acknowledges our FIN and carries theirs.
    t.send(Seg::new(C1, S1 + 1, ACK | FIN));
    assert_eq!(t.one().ack, C1 + 1);
    assert!(matches!(recv(&mut d), Poll::Ready(Ok(None))));
    assert_eq!(t.core.len(), 1);
    t.advance(Duration::from_millis(50));
    assert_eq!(t.core.len(), 0);
}

#[test]
fn fin_wait_2_gives_up_once_nobody_reads() {
    let config = TcpConfig::default().with_fin_timeout(Duration::from_secs(3));
    let mut t = T::new(config);
    let mut d = t.established();
    close(&mut d);
    t.step();
    t.send(Seg::new(C1, S1 + 1, ACK));
    t.out();
    // The engine is done with both halves; the FIN never comes.
    drop(d);
    t.step();
    t.none();
    assert_eq!(t.stats().tcp_aborted, 0, "a closed send half is no abort");
    t.advance(Duration::from_millis(2999));
    assert_eq!(t.core.len(), 1);
    t.advance(Duration::from_millis(1));
    assert_eq!(t.core.len(), 0);
}

#[test]
fn memory_pressure_shrinks_windows_to_a_fair_share() {
    // Connections share 12000 bytes: above half of it, each gets at most
    // its share (12000 / 2 here; never below four segments).
    let config = TcpConfig::default()
        .with_recv_buffer(8192, 8192)
        .with_recv_buffer_total(12_000);
    let mut t = T::new(config);
    let mut syn = Seg::syn(IRS);
    syn.wscale = None;
    let mut a = t.establish(syn.clone());
    // A's reader is slow: 7000 bytes wait.
    for i in 0..7u32 {
        t.send(Seg::new(C1 + 1000 * i, S1, ACK).data(&[1; 1000]));
    }
    t.out();
    // B opens now and is offered the fair share, not its full buffer.
    // (Windows already promised are never taken back.)
    t.client.set_port(40001);
    t.send(syn);
    let offer = t.offers.pop().unwrap();
    let mut accepting = Box::new(offer).accept(AcceptReply::new());
    t.step();
    let synack = t.one();
    assert_eq!(synack.window, 6000);
    t.send(Seg::new(C1, S1, ACK));
    let Poll::Ready(Ok(_b)) = accepting.as_mut().poll(&mut cx()) else {
        panic!("B not established")
    };
    // A reads everything: the pressure is gone and B hears about it.
    assert_eq!(recv_bytes(&mut a).len(), 7000);
    t.step();
    // A's own update acknowledges its 7000 bytes; B's is the one at C1.
    let out = t.out();
    assert!(
        out.iter().any(|o| (o.ack, o.window) == (C1, 8192)),
        "no window update for B: {out:#?}"
    );
    assert!(t.stats().tcp_window_updates >= 1);
}

#[test]
fn idle_connections_leave_a_busy_one_its_window() {
    // Only connections holding buffered bytes share the total: three idle
    // ones beside a busy one do not shrink its window.
    let config = TcpConfig::default()
        .with_recv_buffer(16_384, 16_384)
        .with_recv_buffer_total(20_000);
    let mut t = T::new(config);
    let mut syn = Seg::syn(IRS);
    syn.wscale = None;
    let mut idle = Vec::new();
    for port in [40001, 40002, 40003] {
        t.client.set_port(port);
        idle.push(t.establish(syn.clone()));
    }
    t.client.set_port(40000);
    let _a = t.establish(syn);
    t.out();
    // 12000 of 16384 bytes wait: above half the total, but A is the only
    // busy connection, so its window is what its own buffer has left (with
    // all four counted, the share would be 5000: no window at all).
    for i in 0..24u32 {
        t.send(Seg::new(C1 + 500 * i, S1, ACK).data(&[1; 500]));
    }
    let out = t.out();
    let last = out.iter().rev().find(|o| o.is(ACK)).expect("an ACK");
    let acked = last.ack - C1;
    assert!(acked > 10_000, "{out:#?}");
    assert_eq!(u32::from(last.window), 16_384 - acked);
}

#[test]
fn a_shared_window_reopens_once_the_engine_reads() {
    // Three connections receiving at once share 16 KiB: each window is
    // capped far below the connection's own 64 KiB buffer. Once the engine
    // reads what filled such a window, the stack must announce the window
    // itself; the application would otherwise wait for its persist timer.
    let config = TcpConfig::default()
        .with_recv_buffer(65_536, 65_536)
        .with_recv_buffer_total(16_384)
        .with_delayed_ack(Duration::ZERO);
    let mut t = T::new(config);
    let mut syn = Seg::syn(IRS);
    syn.wscale = None;
    let mut conns = Vec::new();
    for port in [40001, 40002, 40003] {
        t.client.set_port(port);
        conns.push(t.establish(syn.clone()));
    }
    t.out();
    // All three receive in the same millisecond.
    for port in [40002, 40003, 40001] {
        t.client.set_port(port);
        t.send(Seg::new(C1, S1, ACK).data(&[1; 500]));
    }
    t.out();
    let mut seq = C1 + 500;
    // Fills what 40001 was promised, has the engine read it all and
    // returns the window announced afterwards.
    let mut round = |t: &mut T, window: u16| -> u16 {
        let mut left = u32::from(window);
        while left > 0 {
            let n = left.min(1000);
            t.send(Seg::new(seq, S1, ACK).data(&vec![2; n as usize]));
            seq += n;
            left -= n;
        }
        t.out();
        assert!(!recv_bytes(&mut conns[0]).is_empty());
        t.step();
        t.out()
            .into_iter()
            .filter(|o| o.dst_port == 40001 && o.ack == seq)
            .map(|o| o.window)
            .max()
            .unwrap_or(0)
    };
    // The window promised before the sharing (never taken back), then one
    // promised under it: the share, much less than a quarter of 64 KiB.
    let first = round(&mut t, 16_384 - 500);
    assert!(first > 0 && first < 16_384 / 2, "shared window: {first}");
    let second = round(&mut t, first);
    assert!(second > 0, "no window update after the engine read");
}

#[test]
fn busy_connections_share_the_send_buffer() {
    // 256 KiB in all: above half of it, each connection with queued bytes
    // may queue an equal share.
    let config = TcpConfig::default()
        .with_send_buffer(256 << 10)
        .with_send_buffer_total(256 << 10);
    let mut t = T::new(config);
    let mut a = t.established();
    t.client.set_port(40001);
    let mut b = t.establish(Seg::syn(IRS));
    let queue = |t: &mut T, d: &mut Duplex, bytes: usize| -> usize {
        let mut queued = 0;
        while queued < bytes {
            if d.send.as_mut().poll_ready(&mut cx()).is_pending() {
                break;
            }
            let mut buf = t.pool.allocate(0, 16 << 10, 0);
            buf.append(&[7; 16 << 10]);
            d.send.as_mut().start_send(buf).unwrap();
            queued += 16 << 10;
        }
        queued
    };
    // Alone, A queues past half the total.
    assert_eq!(queue(&mut t, &mut a, 160 << 10), 160 << 10);
    // B, with A busy, gets half of it.
    assert_eq!(queue(&mut t, &mut b, 256 << 10), 128 << 10);
    // A is over its share now.
    assert!(a.send.as_mut().poll_ready(&mut cx()).is_pending());
}

#[derive(Default)]
struct WakeCount(AtomicUsize);
impl Wake for WakeCount {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, SeqCst);
    }
}

#[test]
fn send_budget_wakes_when_other_connections_drain() {
    let mut t = T::new(
        crate::stack::StackConfig::default()
            .with_compact_memory()
            .tcp,
    );
    let mut streams: Vec<_> = (40000..40008)
        .map(|port| {
            t.client.set_port(port);
            t.established()
        })
        .collect();
    let block = vec![1; 256 << 10];
    for d in &mut streams {
        send(&mut t, d, &block);
    }
    t.step();
    let wakes = Arc::new(WakeCount::default());
    let waker = Waker::from(wakes.clone());
    let mut cx = Context::from_waker(&waker);
    let a = &mut streams[0].send;
    assert!(a.as_mut().poll_ready(&mut cx).is_pending());
    // A partial ACK on another stream doesn't change A's share.
    t.send(Seg::new(C1, S1 + 1, ACK));
    assert_eq!(wakes.0.load(SeqCst), 0);
    for port in 40001..40008 {
        t.client.set_port(port);
        t.send(Seg::new(C1, 0, RST));
    }
    // Nothing happened on A itself. Only poll it again after a wake.
    assert_eq!(wakes.0.load(SeqCst), 1);
    assert!(matches!(
        a.as_mut().poll_ready(&mut cx),
        Poll::Ready(Ok(()))
    ));
}

#[test]
fn send_budget_ack_wakes_only_senders_with_room() {
    let mut t = T::new(
        TcpConfig::default()
            .with_send_buffer_total(12_000)
            .with_send_share_floor(0),
    );
    let mut a = t.established();
    t.client.set_port(40001);
    let mut b = t.established();
    t.client.set_port(40002);
    let mut c = t.established();
    send(&mut t, &mut a, &[0; 4000]);
    send(&mut t, &mut b, &[0; 6000]);
    send(&mut t, &mut c, &[0; 1000]);
    t.step();
    let aw = Arc::new(WakeCount::default());
    let bw = Arc::new(WakeCount::default());
    for (d, count) in [(&mut a, &aw), (&mut b, &bw)] {
        let waker = Waker::from(count.clone());
        assert!(
            d.send
                .as_mut()
                .poll_ready(&mut Context::from_waker(&waker))
                .is_pending()
        );
    }
    // C's ACK arrives before the loop takes the wait requests. The share
    // grows from 4000 to 6000, which still leaves B exactly full.
    t.send(Seg::new(C1, S1 + 1000, ACK));
    assert_eq!(aw.0.load(SeqCst), 1);
    assert_eq!(bw.0.load(SeqCst), 0);
    // Now the balance falls to half the budget and pressure lifts.
    t.client.set_port(40000);
    t.send(Seg::new(C1, S1 + 4000, ACK));
    assert_eq!(bw.0.load(SeqCst), 1);
}

fn small_mailbox(capacity: usize) -> T {
    T::with_mailbox(
        TcpConfig::default(),
        OffloadCaps::default(),
        1500,
        "10.0.0.2:40000",
        "192.0.2.1:443",
        capacity,
    )
}

fn send_budget(t: &T) -> (i64, usize) {
    let global = &t.core.env.global;
    (global.tx_queued.load(SeqCst), global.tx_busy.load(SeqCst))
}

#[test]
fn send_budget_reclaims_pending_data_when_the_mailbox_is_full() {
    let mut t = small_mailbox(1);
    let mut d = t.established();
    send(&mut t, &mut d, b"a");
    send(&mut t, &mut d, b"bc");
    assert!(d.send.as_mut().poll_flush(&mut cx()).is_pending());
    assert_eq!(send_budget(&t), (3, 1));
    drop(d);
    t.step();
    assert_eq!(t.core.len(), 0);
    assert_eq!(send_budget(&t), (0, 0));
}

#[test]
fn send_budget_reclaims_stale_data_across_slot_reuse() {
    let mut t = small_mailbox(2);
    let mut d = t.established();
    send(&mut t, &mut d, b"a");
    send(&mut t, &mut d, b"bc");
    drop(d);
    // Abort runs before data. Only the first message fits this pass.
    assert!(t.core.drain(t.now, &mut t.tx, 1));
    t.core.output(t.now, &mut t.tx, 1, false);
    t.core.wake();
    t.out();
    assert_eq!(t.core.len(), 0);
    let mut next = t.established();
    assert_eq!(t.stats().tcp_stale, 1);
    assert_eq!(send_budget(&t), (0, 0));
    send(&mut t, &mut next, b"new");
    t.step();
    assert_eq!(t.one().payload, b"new");
    assert_eq!(send_budget(&t), (3, 1));
    t.send(Seg::new(C1, S1 + 3, ACK));
    assert_eq!(send_budget(&t), (0, 0));
}

#[test]
fn a_dropped_receive_half_follows_the_stream_contract() {
    let mut t = T::new(TcpConfig::default().with_delayed_ack(Duration::ZERO));
    let Duplex { recv, mut send } = t.established();
    t.out();
    // shutdown(SHUT_RD): data is acknowledged and discarded, the peer is
    // not told.
    drop(recv);
    t.step();
    t.none();
    t.send(Seg::new(C1, S1, ACK).data(&[1; 1000]));
    let ack = t.one();
    assert!(ack.is(ACK));
    assert_eq!(ack.ack, C1 + 1000);
    assert_eq!(t.stats().tcp_rx_discarded, 1);
    // The send half still works.
    let mut buf = t.pool.allocate(0, 4, 0);
    buf.append(b"resp");
    assert!(send.as_mut().poll_ready(&mut cx()).is_ready());
    send.as_mut().start_send(buf).unwrap();
    assert!(matches!(
        send.as_mut().poll_close(&mut cx()),
        Poll::Ready(Ok(()))
    ));
    // Closing again is fine; sending is not.
    assert!(matches!(
        send.as_mut().poll_close(&mut cx()),
        Poll::Ready(Ok(()))
    ));
    assert!(matches!(
        send.as_mut().poll_ready(&mut cx()),
        Poll::Ready(Err(_))
    ));
    t.step();
    let fin = t.one();
    assert!(fin.is(ACK | PSH | FIN));
    // Both directions closed by the engine: more data resets.
    t.send(Seg::new(C1 + 1000, S1 + 5, ACK).data(&[2; 10]));
    assert!(t.one().is(RST | ACK));
    assert_eq!(t.core.len(), 0);
}

// ----- Silent drops and offer timeouts -----

fn reject_with(offer: TcpOffer, kind: rivulet_core::error::FlowErrorKind) {
    let reason = rivulet_core::error::FlowError::new(kind, "policy");
    assert!(
        Box::new(offer)
            .reject(reason)
            .as_mut()
            .poll(&mut cx())
            .is_ready()
    );
}

#[test]
fn dropped_offer_answers_nothing_and_swallows_retries() {
    use rivulet_core::error::FlowErrorKind;
    let config = TcpConfig::default().with_drop_hold(Duration::from_secs(30));
    let mut t = T::new(config);
    t.send(Seg::syn(IRS));
    reject_with(t.offers.pop().unwrap(), FlowErrorKind::Dropped);
    t.step();
    t.none();
    // The application retries: nothing is answered and nothing offered.
    for wait in [1, 2, 4, 8] {
        t.advance(Duration::from_secs(wait));
        t.send(Seg::syn(IRS));
        t.none();
        assert!(t.offers.is_empty());
    }
    let stats = t.stats();
    assert_eq!(
        (
            stats.tcp_rejected,
            stats.tcp_dropped,
            stats.tcp_dropped_segments
        ),
        (1, 1, 4)
    );
    assert_eq!(stats.tcp_rst_sent, 0);
    // The hold ends quietly; a later SYN is a new offer.
    t.advance(Duration::from_secs(15));
    assert_eq!(t.core.len(), 0);
    t.none();
    t.send(Seg::syn(IRS));
    assert_eq!(t.offers.len(), 1);
}

#[test]
fn forgetting_dropped_offers_lets_a_retry_through() {
    use rivulet_core::error::FlowErrorKind;
    let config = TcpConfig::default().with_drop_hold(Duration::from_secs(60));
    let mut t = T::new(config);
    t.send(Seg::syn(IRS));
    reject_with(t.offers.pop().unwrap(), FlowErrorKind::Dropped);
    t.step();
    t.advance(Duration::from_secs(1));
    t.send(Seg::syn(IRS));
    assert!(t.offers.is_empty(), "held");
    // A reload: the hold ends at once, quietly.
    assert_eq!(t.core.forget_dropped(), 1);
    assert_eq!(t.core.len(), 0);
    t.none();
    t.send(Seg::syn(IRS));
    assert_eq!(t.offers.len(), 1, "offered again");
    assert_eq!(t.core.forget_dropped(), 0, "only dropped ones end");
}

#[test]
fn other_rejection_kinds_still_reset() {
    use rivulet_core::error::FlowErrorKind;
    let mut t = T::new(TcpConfig::default());
    for (i, kind) in [
        FlowErrorKind::Rejected,
        FlowErrorKind::Refused,
        FlowErrorKind::Timeout,
        FlowErrorKind::Io,
    ]
    .into_iter()
    .enumerate()
    {
        let irs = IRS + 1000 * i as u32;
        t.send(Seg::syn(irs));
        reject_with(t.offers.pop().unwrap(), kind);
        t.step();
        let rst = t.one();
        assert!(rst.is(RST | ACK), "{kind:?}");
        assert_eq!(rst.ack, irs + 1);
    }
    assert_eq!(t.stats().tcp_dropped, 0);
}

#[test]
fn unanswered_offer_times_out_with_a_reset() {
    let config = TcpConfig::default().with_offer_timeout(Duration::from_secs(20));
    let mut t = T::new(config);
    t.send(Seg::syn(IRS));
    let offer = t.offers.pop().unwrap();
    // Retries while waiting change nothing.
    t.advance(Duration::from_secs(10));
    t.send(Seg::syn(IRS));
    t.advance(Duration::from_millis(9999));
    t.none();
    assert_eq!(t.core.len(), 1);
    t.advance(Duration::from_millis(1));
    let rst = t.one();
    assert!(rst.is(RST | ACK));
    assert_eq!((rst.seq, rst.ack), (0, C1));
    assert_eq!(t.core.len(), 0);
    assert_eq!(t.stats().tcp_offer_timeouts, 1);
    // A late answer fails and sends nothing.
    let mut accepting = Box::new(offer).accept(AcceptReply::new());
    t.step();
    t.none();
    assert!(matches!(
        accepting.as_mut().poll(&mut cx()),
        Poll::Ready(Err(_))
    ));
}

#[test]
fn an_answered_offer_does_not_time_out() {
    let config = TcpConfig::default()
        .with_offer_timeout(Duration::from_secs(5))
        .with_keepalive(None);
    let mut t = T::new(config);
    let _d = t.established();
    t.out();
    t.advance(Duration::from_secs(6));
    t.none();
    assert_eq!(t.core.len(), 1);
    assert_eq!(t.stats().tcp_offer_timeouts, 0);
}

// ----- Active open -----

mod active {
    use super::*;
    use crate::wire::{IcmpRepr, icmpv4};
    use rivulet_core::error::FlowErrorKind;
    use std::{future::Future, pin::Pin};

    /// The stack connects from `t.server`'s address (port picked) to
    /// `t.client`; returns the future and the SYN it sent, and points
    /// `t.server` at the picked port so `t.send` answers it.
    fn dial(t: &mut T) -> (crate::tcp::TcpConnect, Out) {
        let dialer = t.core.dialer();
        let connect = dialer.connect(SocketAddr::new(t.server.ip(), 0), t.client);
        t.step();
        let syn = t.one();
        t.server.set_port(syn.src_port);
        (connect, syn)
    }

    fn poll_connect(
        c: &mut crate::tcp::TcpConnect,
    ) -> Poll<Result<Duplex, rivulet_core::error::FlowError>> {
        Pin::new(c).poll(&mut cx())
    }

    #[test]
    fn handshake_offers_and_settles_options() {
        let mut t = T::new(TcpConfig::default());
        let (mut connect, syn) = dial(&mut t);
        assert!(syn.is(SYN), "a SYN without ACK: {syn:?}");
        assert_eq!((syn.seq, syn.ack), (ISS, 0));
        assert_eq!(syn.dst_port, t.client.port());
        assert!((49152..=65535).contains(&syn.src_port));
        assert_eq!(syn.mss, Some(1460));
        assert_eq!(
            syn.wscale,
            Some(shift_for(TcpConfig::default().recv_buffer_max))
        );
        assert!(syn.sack_permitted);
        assert_eq!(syn.ts.unwrap().1, 0);
        assert!(poll_connect(&mut connect).is_pending());
        // The peer answers without window scaling and with a small MSS.
        let mut synack = Seg::new(IRS, ISS + 1, SYN | ACK)
            .window(4000)
            .ts(77, syn.ts.unwrap().0);
        synack.mss = Some(1000);
        synack.sack_permitted = true;
        t.send(synack);
        let ack = t.one();
        assert!(ack.is(ACK));
        assert_eq!((ack.seq, ack.ack), (S1, C1));
        assert_eq!(ack.ts.unwrap().1, 77);
        let Poll::Ready(Ok(mut d)) = poll_connect(&mut connect) else {
            panic!("not established")
        };
        assert_eq!(d.send.local_addr(), Some(t.server));
        // Data both ways; the peer's MSS and window bind.
        send(&mut t, &mut d, &vec![7u8; 5000]);
        t.step();
        let out = t.out();
        assert!(out.iter().all(|o| o.payload.len() <= 1000 - 12));
        let sent: usize = out.iter().map(|o| o.payload.len()).sum();
        assert!(sent <= 4000, "unscaled window of 4000: {sent}");
        t.send(Seg::new(C1, S1, ACK).ts(78, 0).data(&[1; 1000]));
        assert_eq!(recv_bytes(&mut d), [1; 1000]);
        assert_eq!(t.stats().tcp_active_opens, 1);
    }

    #[test]
    fn negotiated_mss_fits_tunnel_frames_and_the_device() {
        for (client, server, limit, expected) in [
            ("10.0.0.2:40000", "192.0.2.1:443", 1178, 1138),
            ("[2001:db8::2]:40000", "[2001:db8::1]:443", 1178, 1118),
            ("10.0.0.2:40000", "192.0.2.1:443", 1600, 1340),
        ] {
            let mut t = T::with(
                TcpConfig {
                    segment_mtu: Some(limit),
                    ..TcpConfig::default()
                },
                OffloadCaps::default(),
                1380,
                client,
                server,
            );
            let (mut connect, syn) = dial(&mut t);
            assert_eq!(syn.mss, Some(expected));
            let mut reply = Seg::new(IRS, S1, SYN | ACK).ts(77, syn.ts.unwrap().0);
            reply.mss = Some(1460);
            t.send(reply);
            t.one();
            let Poll::Ready(Ok(mut d)) = poll_connect(&mut connect) else {
                panic!("not established")
            };
            send(&mut t, &mut d, &[1; 4000]);
            t.step();
            let sent = t.out();
            assert_eq!(sent[0].payload.len(), usize::from(expected) - 12);
            assert!(sent.iter().all(|s| s.len <= limit.min(1380)));
        }
    }

    #[test]
    fn active_upload_spaces_bursts_without_holding_acks() {
        for gso in [false, true] {
            let mut caps = OffloadCaps::default();
            caps.tcp_gso = gso;
            caps.checksum = gso;
            caps.max_packet = 65535;
            let mut t = T::with(
                TcpConfig::default(),
                caps,
                1500,
                "10.0.0.2:40000",
                "192.0.2.1:443",
            );
            let (mut connect, _) = dial(&mut t);
            t.advance(Duration::from_millis(180));
            let mut reply = Seg::new(IRS, S1, SYN | ACK);
            reply.wscale = Some(0);
            reply.mss = Some(1400);
            t.send(reply);
            t.one();
            let Poll::Ready(Ok(mut d)) = poll_connect(&mut connect) else {
                panic!("not established")
            };
            send(&mut t, &mut d, &[7; 32000]);
            t.step();
            let burst = t.out();
            assert_eq!(burst.len(), if gso { 1 } else { 4 });
            assert_eq!(
                burst.iter().map(|s| s.payload.len()).sum::<usize>(),
                4 * 1400
            );
            assert_eq!(burst[0].seq, S1);
            // Out-of-order input needs an immediate duplicate ACK. It must
            // neither release another burst nor postpone the pending wake.
            let wake = t.now + Duration::from_millis(1);
            t.advance(Duration::from_micros(500));
            t.send(Seg::new(C1 + 1, S1, ACK).data(&[1]));
            let ack = t.one();
            assert!(ack.payload.is_empty());
            assert_eq!(ack.ack, C1);
            t.run_timer();
            assert_eq!(t.now, wake);
            let next = t.out();
            assert_eq!(next[0].seq, S1 + 4 * 1400);
            assert!(!next[0].payload.is_empty());
        }
    }

    #[test]
    fn active_download_grows_only_when_a_window_drains_quickly() {
        for (spacing_ms, grows) in [(10, true), (100, false)] {
            let mut t = T::new(TcpConfig::default().with_recv_buffer(8192, 32768));
            let (mut connect, syn) = dial(&mut t);
            t.advance(Duration::from_millis(180));
            let mut reply = Seg::new(IRS, S1, SYN | ACK);
            reply.wscale = Some(0);
            t.send(reply);
            t.one();
            let Poll::Ready(Ok(mut d)) = poll_connect(&mut connect) else {
                panic!("not established")
            };
            let mut max = 0;
            for n in 0..40 {
                t.advance(Duration::from_millis(spacing_ms));
                t.send(Seg::new(C1 + n * 1024, S1, ACK).data(&[0; 1024]));
                assert_eq!(recv_bytes(&mut d).len(), 1024);
                for ack in t.out() {
                    max = max.max(u32::from(ack.window) << syn.wscale.unwrap());
                }
            }
            assert!(max <= 32768);
            assert_eq!(max > 8192, grows, "spacing {spacing_ms}ms: {max}");
        }
    }

    #[test]
    fn reset_refuses_the_connection() {
        let mut t = T::new(TcpConfig::default());
        let (mut connect, _) = dial(&mut t);
        // A reset that acknowledges something else is ignored.
        t.send(Seg::new(0, ISS + 5, RST | ACK));
        assert!(poll_connect(&mut connect).is_pending());
        t.send(Seg::new(0, ISS + 1, RST | ACK));
        match poll_connect(&mut connect) {
            Poll::Ready(Err(e)) => assert_eq!(e.kind, FlowErrorKind::Refused),
            other => panic!("{other:?}"),
        }
        assert_eq!(t.core.len(), 0);
        let stats = t.stats();
        assert_eq!((stats.tcp_connect_failures, stats.tcp_rst_received), (1, 1));
    }

    #[test]
    fn unacceptable_ack_in_syn_sent_is_reset() {
        let mut t = T::new(TcpConfig::default());
        let (mut connect, _) = dial(&mut t);
        t.send(Seg::new(IRS, ISS + 99, SYN | ACK));
        let rst = t.one();
        assert!(rst.is(RST));
        assert_eq!(rst.seq, ISS + 99);
        assert!(poll_connect(&mut connect).is_pending());
        // The right answer still completes the handshake.
        t.send(Seg::new(IRS, ISS + 1, SYN | ACK));
        assert!(t.one().is(ACK));
        assert!(matches!(poll_connect(&mut connect), Poll::Ready(Ok(_))));
    }

    #[test]
    fn unanswered_syn_is_retransmitted_then_times_out() {
        let config = TcpConfig::default()
            .with_rto(
                Duration::from_millis(100),
                Duration::from_millis(100),
                Duration::from_secs(5),
            )
            .with_max_retransmits(15, 2);
        let mut t = T::new(config);
        let (mut connect, _) = dial(&mut t);
        let start = t.now;
        for wait in [100, 300] {
            t.run_timer();
            let syn = t.one();
            assert!(syn.is(SYN));
            assert_eq!(syn.seq, ISS);
            assert_eq!(t.now - start, Duration::from_millis(wait));
        }
        t.run_timer();
        t.none();
        match poll_connect(&mut connect) {
            Poll::Ready(Err(e)) => assert_eq!(e.kind, FlowErrorKind::Timeout),
            other => panic!("{other:?}"),
        }
        assert_eq!(t.core.len(), 0);
    }

    #[test]
    fn simultaneous_open() {
        for answer_with_synack in [false, true] {
            let mut t = T::new(TcpConfig::default());
            let (mut connect, _) = dial(&mut t);
            // The peer's own SYN crosses ours.
            t.send(Seg::syn(IRS));
            assert!(t.offers.is_empty(), "not an offer");
            let synack = t.one();
            assert!(synack.is(SYN | ACK));
            assert_eq!((synack.seq, synack.ack), (ISS, C1));
            assert!(poll_connect(&mut connect).is_pending());
            if answer_with_synack {
                // Its SYN-ACK for our SYN.
                t.send(Seg::new(IRS, ISS + 1, SYN | ACK));
            } else {
                t.send(Seg::new(C1, ISS + 1, ACK));
            }
            assert!(
                matches!(poll_connect(&mut connect), Poll::Ready(Ok(_))),
                "established (SYN-ACK answer: {answer_with_synack})"
            );
            assert_eq!(t.stats().tcp_simultaneous_opens, 1);
        }
    }

    /// ICMP destination unreachable from the peer about our SYN.
    fn icmp_unreachable(t: &T, code: u8, seq: u32) -> Packet {
        // The invoking packet: our SYN's IP header and TCP header start.
        let mut invoking = t.pool.allocate(64, 0, 0);
        TcpRepr {
            src_port: t.server.port(),
            dst_port: t.client.port(),
            seq,
            ack: 0,
            flags: SYN,
            window: 0,
            urgent: 0,
            options: TcpOptions::default(),
        }
        .emit(
            &IpRepr::new(t.server.ip(), t.client.ip()),
            &mut invoking,
            ChecksumMode::Compute,
        )
        .unwrap();
        let body = &invoking.as_slice()[..28];
        let mut buf = t.pool.allocate(64, body.len(), 0);
        buf.append(body);
        let repr = IcmpRepr {
            kind: icmpv4::DEST_UNREACHABLE,
            code,
            rest: [0; 4],
        };
        let offload = repr
            .emit(&IpRepr::new(t.client.ip(), t.server.ip()), &mut buf)
            .unwrap();
        Packet::new(buf, offload)
    }

    #[test]
    fn icmp_errors_end_the_connect() {
        for (code, kind) in [
            (icmpv4::CODE_PORT_UNREACHABLE, FlowErrorKind::Refused),
            (1, FlowErrorKind::Io), // host unreachable
        ] {
            let mut t = T::new(TcpConfig::default());
            let (mut connect, _) = dial(&mut t);
            // About another segment (a forgery, or stale): ignored.
            t.core.on_icmp(&icmp_unreachable(&t, code, ISS + 7));
            t.step();
            assert!(poll_connect(&mut connect).is_pending());
            t.core.on_icmp(&icmp_unreachable(&t, code, ISS));
            t.step();
            match poll_connect(&mut connect) {
                Poll::Ready(Err(e)) => assert_eq!(e.kind, kind),
                other => panic!("{other:?}"),
            }
            assert_eq!(t.core.len(), 0);
            assert_eq!(t.stats().tcp_icmp_errors, 1);
        }
    }

    #[test]
    fn local_ports_are_unique_per_peer_and_run_out() {
        let config = TcpConfig::default().with_local_ports(50000, 50002);
        let mut t = T::new(config);
        let dialer = t.core.dialer();
        let local = SocketAddr::new(t.server.ip(), 0);
        let mut connects: Vec<_> = (0..4).map(|_| dialer.connect(local, t.client)).collect();
        t.step();
        let mut ports: Vec<u16> = t.out().iter().map(|o| o.src_port).collect();
        ports.sort_unstable();
        assert_eq!(ports, [50000, 50001, 50002]);
        match poll_connect(&mut connects[3]) {
            Poll::Ready(Err(e)) => {
                assert_eq!(e.kind, FlowErrorKind::Io);
                assert!(e.to_string().contains("no free local port"), "{e}");
            }
            other => panic!("{other:?}"),
        }
        // Another peer may use the same ports.
        let other: SocketAddr = "10.0.0.9:443".parse().unwrap();
        let _c = dialer.connect(local, other);
        t.step();
        assert_eq!(t.out().len(), 1);
        // An explicit port in use with the same peer is refused.
        let mut taken = dialer.connect(SocketAddr::new(t.server.ip(), ports[0]), t.client);
        t.step();
        match poll_connect(&mut taken) {
            Poll::Ready(Err(e)) => assert!(e.to_string().contains("in use"), "{e}"),
            other => panic!("{other:?}"),
        }
        // A closed connection frees its port.
        drop(connects.remove(0));
        t.step();
        let mut again = dialer.connect(local, t.client);
        t.step();
        assert_eq!(t.out().len(), 1);
        assert!(poll_connect(&mut again).is_pending());
    }

    #[test]
    fn abandoning_a_connect_forgets_it() {
        let mut t = T::new(TcpConfig::default());
        let (connect, _) = dial(&mut t);
        drop(connect);
        t.step();
        t.none();
        assert_eq!(t.core.len(), 0);
        // A late SYN-ACK finds no connection.
        t.send(Seg::new(IRS, ISS + 1, SYN | ACK));
        let rst = t.one();
        assert!(rst.is(RST));
        assert_eq!(rst.seq, ISS + 1);
        // Abandoned before the loop even saw the request: nothing is sent.
        let dialer = t.core.dialer();
        drop(dialer.connect(SocketAddr::new(t.server.ip(), 0), t.client));
        t.step();
        t.none();
        assert_eq!(t.core.len(), 0);
    }

    #[test]
    fn active_close_and_time_wait() {
        let mut t = T::new(TcpConfig::default().with_time_wait(Duration::from_millis(100)));
        let (mut connect, _) = dial(&mut t);
        t.send(Seg::new(IRS, ISS + 1, SYN | ACK));
        t.out();
        let Poll::Ready(Ok(mut d)) = poll_connect(&mut connect) else {
            panic!()
        };
        close(&mut d);
        t.step();
        let fin = t.one();
        assert!(fin.is(ACK | FIN));
        t.send(Seg::new(C1, S1 + 1, ACK | FIN));
        assert_eq!(t.one().ack, C1 + 1);
        assert!(matches!(recv(&mut d), Poll::Ready(Ok(None))));
        assert_eq!(t.core.len(), 1, "TIME-WAIT holds the port");
        t.advance(Duration::from_millis(100));
        assert_eq!(t.core.len(), 0);
    }
}

// ----- Robustness -----

mod fuzz {
    use super::*;
    use proptest::prelude::*;

    #[derive(Clone, Debug)]
    enum Action {
        Seg {
            port: u16,
            seq: i32,
            ack: i32,
            flags: u8,
            window: u16,
            len: u16,
            mss: Option<u16>,
            wscale: Option<u8>,
            sack_permitted: bool,
            ts: Option<(u32, u32)>,
            sack: Vec<(i32, i32)>,
        },
        Accept(usize),
        Reject(usize),
        Silence(usize),
        /// The stack connects to the peer on one of the fuzzed ports.
        Dial(u16),
        Send(usize, u16),
        Close(usize),
        Read(usize),
        Drop(usize),
        Advance(u16),
    }

    fn action() -> impl Strategy<Value = Action> {
        // Mostly near the live sequence space, sometimes anywhere.
        let off = || prop_oneof![4 => -3000i32..12_000, 1 => -70_000i32..70_000];
        let seg = (
            0u16..3,
            off(),
            off(),
            prop_oneof![3 => Just(ACK.0), 1 => Just((ACK | FIN).0), 2 => any::<u8>()],
            any::<u16>(),
            prop_oneof![Just(0u16), 1u16..100, 100u16..3000],
            proptest::option::of(any::<u16>()),
            proptest::option::of(0u8..20),
            any::<bool>(),
            proptest::option::of((any::<u32>(), any::<u32>())),
            prop::collection::vec((off(), off()), 0..4),
        )
            .prop_map(
                |(port, seq, ack, flags, window, len, mss, wscale, sack_permitted, ts, sack)| {
                    Action::Seg {
                        port,
                        seq,
                        ack,
                        flags,
                        window,
                        len,
                        mss,
                        wscale,
                        sack_permitted,
                        ts,
                        sack,
                    }
                },
            );
        prop_oneof![
            6 => seg,
            1 => (0usize..4).prop_map(Action::Accept),
            1 => (0usize..4).prop_map(Action::Reject),
            1 => (0usize..4).prop_map(Action::Silence),
            1 => (0u16..3).prop_map(Action::Dial),
            2 => ((0usize..4), 1u16..20_000).prop_map(|(i, n)| Action::Send(i, n)),
            1 => (0usize..4).prop_map(Action::Close),
            2 => (0usize..4).prop_map(Action::Read),
            1 => (0usize..4).prop_map(Action::Drop),
            2 => (0u16..3000).prop_map(Action::Advance),
        ]
    }

    /// Plausible segments: SYNs with options near a base sequence, ACKs near
    /// what the stack sent, anything for the flags.
    fn run(actions: Vec<Action>) {
        let config = TcpConfig::default()
            .with_max_connections(8)
            .with_recv_buffer(4096, 16384)
            .with_send_buffer(32768)
            .with_ooo_segments_max(8);
        let mut t = T::new(config);
        let mut accepting = Vec::new();
        let mut duplexes: Vec<Duplex> = Vec::new();
        let mut connects: Vec<crate::tcp::TcpConnect> = Vec::new();
        let dialer = t.core.dialer();
        for a in actions {
            match a {
                Action::Seg {
                    port,
                    seq,
                    ack,
                    flags,
                    window,
                    len,
                    mss,
                    wscale,
                    sack_permitted,
                    ts,
                    sack,
                } => {
                    t.client.set_port(40000 + port);
                    let base = |off: i32, b: u32| b.wrapping_add(off as u32);
                    let mut s = Seg::new(base(seq, IRS), base(ack, ISS), TcpFlags(flags));
                    s.window = window;
                    s.payload = vec![0xa5; usize::from(len)];
                    s.mss = mss;
                    s.wscale = wscale;
                    s.sack_permitted = sack_permitted;
                    s.ts = ts;
                    s.sack = sack
                        .iter()
                        .map(|&(l, r)| (base(l, ISS), base(r, ISS)))
                        .collect();
                    t.send(s);
                }
                Action::Accept(i) => {
                    if i < t.offers.len() {
                        let offer = t.offers.remove(i);
                        accepting.push(Box::new(offer).accept(AcceptReply::new()));
                        t.step();
                    }
                }
                Action::Reject(i) => {
                    if i < t.offers.len() {
                        drop(t.offers.remove(i));
                        t.step();
                    }
                }
                Action::Dial(port) => {
                    let local = SocketAddr::new(t.server.ip(), 0);
                    let remote = SocketAddr::new(t.client.ip(), 40000 + port);
                    connects.push(dialer.connect(local, remote));
                    t.step();
                }
                Action::Silence(i) => {
                    if i < t.offers.len() {
                        let offer = t.offers.remove(i);
                        reject_with(offer, rivulet_core::error::FlowErrorKind::Dropped);
                        t.step();
                    }
                }
                Action::Send(i, n) => {
                    if let Some(d) = duplexes.get_mut(i)
                        && let Poll::Ready(Ok(())) = d.send.as_mut().poll_ready(&mut cx())
                    {
                        let mut buf = t.pool.allocate(0, usize::from(n), 0);
                        buf.append(&vec![1; usize::from(n)]);
                        let _ = d.send.as_mut().start_send(buf);
                        t.step();
                    }
                }
                Action::Close(i) => {
                    if let Some(d) = duplexes.get_mut(i) {
                        let _ = d.send.as_mut().poll_close(&mut cx());
                        t.step();
                    }
                }
                Action::Read(i) => {
                    if let Some(d) = duplexes.get_mut(i) {
                        while let Poll::Ready(Ok(Some(_))) = recv(d) {}
                        t.step();
                    }
                }
                Action::Drop(i) => {
                    if i < duplexes.len() {
                        drop(duplexes.remove(i));
                        t.step();
                    }
                }
                Action::Advance(ms) => t.advance(Duration::from_millis(u64::from(ms))),
            }
            // Connects that completed become streams.
            let mut i = 0;
            while i < connects.len() {
                match std::pin::Pin::new(&mut connects[i]).poll(&mut cx()) {
                    Poll::Ready(Ok(d)) => {
                        drop(connects.remove(i));
                        duplexes.push(d);
                    }
                    Poll::Ready(Err(_)) => drop(connects.remove(i)),
                    Poll::Pending => i += 1,
                }
            }
            // Accepts that completed become streams.
            let mut i = 0;
            while i < accepting.len() {
                match accepting[i].as_mut().poll(&mut cx()) {
                    Poll::Ready(Ok(d)) => {
                        drop(accepting.remove(i));
                        duplexes.push(d);
                    }
                    Poll::Ready(Err(_)) => drop(accepting.remove(i)),
                    Poll::Pending => i += 1,
                }
            }
            assert!(t.core.len() <= 8 + 1, "table bounded");
            assert!(t.tx.len() < 10_000, "output bounded");
            t.out();
        }
        // With the engine gone and the application silent, every
        // connection must end by itself.
        drop(accepting);
        drop(connects);
        drop(duplexes);
        t.offers.clear();
        t.step();
        for _ in 0..100_000 {
            if t.core.next_deadline().is_none() {
                break;
            }
            t.run_timer();
            t.out();
        }
        assert_eq!(t.core.len(), 0, "connections left behind");
        assert!(t.core.next_deadline().is_none());
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(
            std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(500)
        ))]
        #[test]
        fn arbitrary_segment_sequences(actions in prop::collection::vec(action(), 1..60)) {
            run(actions);
        }
    }

    // A scripted prefix that reaches established connections before random
    // segments, so the deeper states are exercised more often.
    proptest! {
        #![proptest_config(ProptestConfig::with_cases(
            std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(500)
        ))]
        #[test]
        fn random_segments_after_a_handshake(actions in prop::collection::vec(action(), 1..60)) {
            let mut all = vec![
                Action::Seg {
                    port: 0, seq: 0, ack: 0, flags: SYN.0, window: 65535, len: 0,
                    mss: Some(1460), wscale: Some(7), sack_permitted: true,
                    ts: Some((1, 0)), sack: vec![],
                },
                Action::Accept(0),
                Action::Seg {
                    port: 0, seq: 1, ack: 1, flags: ACK.0, window: 65535, len: 0,
                    mss: None, wscale: None, sack_permitted: false,
                    ts: Some((2, 0)), sack: vec![],
                },
                Action::Send(0, 5000),
            ];
            all.extend(actions);
            run(all);
        }
    }
}
