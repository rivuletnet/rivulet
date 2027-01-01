//! The loop's side of TCP: the connection table, timers, dispatch of
//! received segments and of what the engine sends, and the packet emitter.
use super::{
    ConnId, Control, FlowKey, Outgoing, SendItem, TcpConfig, TcpOffer,
    conn::{Conn, Reuse, SegInfo, State},
    halves::{ConnShared, DialRequest, EndReason, OfferParts, TcpDialer, TcpGlobal},
};
use crate::{
    checksum,
    handoff::{self, MailboxReceiver, MailboxSender},
    stack::{Counters, TxQueue},
    wire::{
        ChecksumMode, IcmpPacket, IpPacket, IpProtocol, IpRepr, TcpFlags, TcpOption, TcpOptions,
        TcpRepr, TcpSegment, icmpv4, icmpv6, unicast,
    },
};
use rivulet_core::{
    buf::{Buf, BufPool, SharedBuf},
    packet::{Gso, GsoKind, OffloadCaps, Packet, TAIL_PARTS},
};
use std::{
    collections::{BTreeSet, HashMap},
    hash::{BuildHasher, RandomState},
    net::{IpAddr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering},
    },
    time::Instant,
};

/// Packets one output pass may queue for one connection before others get
/// a turn.
const CONN_BUDGET: usize = 64;

/// Builds TCP packets: headers in a small buffer of their own, payload as
/// the packet's tail.
#[derive(Debug)]
pub(crate) struct Emitter {
    pub(crate) pool: BufPool,
    pub(crate) device_headroom: usize,
    pub(crate) caps: OffloadCaps,
    pub(crate) mtu: usize,
    ident: u16,
}
impl Emitter {
    pub(crate) fn new(
        pool: BufPool,
        device_headroom: usize,
        caps: OffloadCaps,
        mtu: usize,
    ) -> Self {
        Self {
            pool,
            device_headroom,
            caps,
            mtu,
            ident: 0,
        }
    }
    fn gso(&self) -> bool {
        self.caps.tcp_gso && self.caps.checksum
    }
    /// Largest payload of one packet with a TCP header of `tcp_header`
    /// bytes: one MSS, or a whole number of them up to the device's largest
    /// super-packet.
    fn segment_max(&self, ipv6: bool, tcp_header: usize, mss: usize) -> usize {
        if !self.gso() {
            return mss;
        }
        let ip = if ipv6 { 40 } else { 20 };
        let room = self
            .caps
            .max_packet
            .min(0xffff)
            .saturating_sub(ip + tcp_header);
        (room / mss.max(1)).max(1) * mss
    }
    fn build(
        &mut self,
        key: &FlowKey,
        repr: &TcpRepr<'_>,
        payload: Vec<SharedBuf>,
        mss: usize,
    ) -> Option<Packet> {
        let mut ip = IpRepr::new(key.local.ip(), key.remote.ip());
        self.ident = self.ident.wrapping_add(1);
        ip.ident = self.ident;
        ip.dont_fragment = true;
        let header = ip.header_len() + repr.header_len();
        let mut buf = self.pool.allocate(self.device_headroom + header, 0, 0);
        let mut parts = [&[][..]; TAIL_PARTS];
        for (slot, part) in parts.iter_mut().zip(&payload) {
            *slot = part.as_slice();
        }
        let tail = &parts[..payload.len()];
        let tail_len: usize = tail.iter().map(|part| part.len()).sum();
        let mode = if self.caps.checksum {
            ChecksumMode::Offload
        } else {
            ChecksumMode::Compute
        };
        let mut offload = repr.emit_with_tail(&ip, &mut buf, tail, mode).ok()?;
        if tail_len > mss && self.gso() {
            offload = offload.with_gso(Gso {
                kind: if key.remote.is_ipv6() {
                    GsoKind::TcpV6
                } else {
                    GsoKind::TcpV4
                },
                header_len: header as u16,
                segment_size: mss as u16,
            });
        }
        Some(Packet::with_tails(buf, payload, offload))
    }
}

/// How many connections received data lately: the distinct connections
/// per millisecond, the most over the last few milliseconds. Windows share
/// the receive budget among them, so the data the application may send
/// ahead (queued in the device as well as in the inboxes) stays within it.
#[derive(Debug, Default)]
pub(crate) struct Receivers {
    buckets: [(u64, usize); Self::SPAN as usize],
}
impl Receivers {
    /// Milliseconds a reception counts.
    const SPAN: u64 = 16;
    /// A connection, whose own record of its last millisecond is `last`,
    /// received data at millisecond `ms` (never 0).
    pub(crate) fn note(&mut self, last: &mut u64, ms: u64) {
        if *last == ms {
            return;
        }
        *last = ms;
        let bucket = &mut self.buckets[(ms % Self::SPAN) as usize];
        if bucket.0 != ms {
            *bucket = (ms, 0);
        }
        bucket.1 += 1;
    }
    /// Connections receiving around millisecond `ms`.
    pub(crate) fn count(&self, ms: u64) -> usize {
        self.buckets
            .iter()
            .filter(|(at, _)| *at > 0 && ms.saturating_sub(*at) < Self::SPAN)
            .map(|(_, n)| *n)
            .max()
            .unwrap_or(0)
    }
}

/// What connections need from the stack while they process events.
#[derive(Debug)]
pub(crate) struct Env {
    pub(crate) config: TcpConfig,
    pub(crate) counters: Arc<Counters>,
    pub(crate) global: Arc<TcpGlobal>,
    pub(crate) em: Emitter,
    epoch: Instant,
    /// Milliseconds since `epoch` at the latest event the core handled.
    pub(crate) now_ms: u64,
    /// Connections receiving data lately, for their windows.
    pub(crate) receivers: Receivers,
    wake_recv: Vec<ConnId>,
    wake_send: Vec<ConnId>,
    dirty: Vec<ConnId>,
    pressure: Vec<ConnId>,
}
impl Env {
    pub(crate) fn count(&self, counter: impl FnOnce(&Counters) -> &AtomicU64) {
        counter(&self.counters).fetch_add(1, Ordering::Relaxed);
    }
    /// The timestamp clock: milliseconds since the stack started.
    /// Milliseconds since the stack started, from 1.
    pub(crate) fn ms(&self, now: Instant) -> u64 {
        now.saturating_duration_since(self.epoch).as_millis() as u64 + 1
    }
    pub(crate) fn ts_now(&self, now: Instant) -> u32 {
        now.saturating_duration_since(self.epoch).as_millis() as u32
    }
    pub(crate) fn segment_max(&self, ipv6: bool, tcp_header: usize, mss: usize) -> usize {
        self.em.segment_max(ipv6, tcp_header, mss)
    }
    pub(crate) fn build(
        &mut self,
        key: &FlowKey,
        repr: &TcpRepr<'_>,
        payload: Vec<SharedBuf>,
        mss: usize,
    ) -> Option<Packet> {
        self.em.build(key, repr, payload, mss)
    }
    pub(crate) fn wake_recv(&mut self, conn: &mut Conn) {
        if !conn.wake_recv_queued {
            conn.wake_recv_queued = true;
            self.wake_recv.push(conn.id);
        }
    }
    pub(crate) fn wake_send(&mut self, conn: &mut Conn) {
        if !conn.wake_send_queued {
            conn.wake_send_queued = true;
            self.wake_send.push(conn.id);
        }
    }
    /// Asks for another pass over a connection the caller is not already
    /// processing.
    pub(crate) fn mark_dirty(&mut self, conn: &mut Conn) {
        if !conn.dirty {
            conn.dirty = true;
            self.dirty.push(conn.id);
        }
    }
    pub(crate) fn pressure_limited(&mut self, id: ConnId) {
        self.global.pressure.store(true, Ordering::SeqCst);
        self.pressure.push(id);
    }
    /// A payload that uses little of a large receive buffer is copied into
    /// a buffer of its own size, so queued data cannot pin much more memory
    /// than its length.
    pub(crate) fn compact(&self, buf: Buf, headroom: usize) -> Buf {
        let len = buf.as_slice().len();
        let storage = buf.headroom() + len + buf.tailroom();
        if len * 8 >= storage {
            return buf;
        }
        let mut copy = self.em.pool.allocate(headroom, len, 0);
        copy.append(buf.as_slice());
        copy
    }
}

#[derive(Debug)]
struct Slot {
    generation: u32,
    conn: Option<Box<Conn>>,
}

/// TCP state of one stack thread.
#[derive(Debug)]
pub(crate) struct TcpCore {
    slots: Vec<Slot>,
    free: Vec<u32>,
    by_key: HashMap<FlowKey, u32>,
    timers: BTreeSet<(Instant, ConnId)>,
    /// FIFO of connections waiting for device space or another output
    /// budget. A ticket per connection lets close unlink it during a stall.
    ready: BTreeSet<(u64, ConnId)>,
    last_ticket: u64,
    /// Only senders blocked by their share, smallest queue first.
    share_waiters: BTreeSet<(i64, ConnId)>,
    #[cfg(test)]
    pub(crate) output_visits: usize,
    pub(crate) env: Env,
    data_tx: MailboxSender<Outgoing>,
    data_rx: MailboxReceiver<Outgoing>,
    control_rx: MailboxReceiver<Control>,
    isn_keys: RandomState,
    /// Where the next local port search starts, as an offset into
    /// [`TcpConfig::local_ports`].
    next_port: u32,
    /// Fixed initial sequence number for tests.
    #[cfg(test)]
    pub(crate) isn_override: Option<u32>,
}

/// A segment parsed from a received packet, with where its payload is.
struct Parsed {
    key: FlowKey,
    seg: SegInfo,
    payload_start: usize,
}

/// Why a received TCP packet was dropped before dispatch.
pub(crate) enum TcpDrop {
    Invalid,
    BadChecksum,
}

impl TcpCore {
    pub(crate) fn new(
        config: TcpConfig,
        mut em: Emitter,
        counters: Arc<Counters>,
        waker: Arc<dyn handoff::LoopWake>,
        mailbox_capacity: usize,
    ) -> Self {
        if let Some(mtu) = config.segment_mtu {
            em.mtu = em.mtu.min(mtu);
        }
        let (data_tx, data_rx) = handoff::mailbox(mailbox_capacity, waker.clone());
        let (control_tx, control_rx) = handoff::mailbox_unbounded(waker);
        let global = Arc::new(TcpGlobal {
            rx_buffered: AtomicI64::new(0),
            rx_busy: AtomicUsize::new(0),
            rx_limit: config.recv_buffer_total,
            rx_gather_buffer: config.recv_gather_buffer,
            pressure: AtomicBool::new(false),
            tx_queued: AtomicI64::new(0),
            tx_busy: AtomicUsize::new(0),
            tx_limit: config.send_buffer_total,
            tx_floor: config.send_share_floor,
            control: control_tx,
            pool: em.pool.clone(),
        });
        Self {
            slots: Vec::new(),
            free: Vec::new(),
            by_key: HashMap::new(),
            timers: BTreeSet::new(),
            ready: BTreeSet::new(),
            last_ticket: 0,
            share_waiters: BTreeSet::new(),
            #[cfg(test)]
            output_visits: 0,
            env: Env {
                config,
                counters,
                global,
                em,
                epoch: Instant::now(),
                now_ms: 0,
                receivers: Receivers::default(),
                wake_recv: Vec::new(),
                wake_send: Vec::new(),
                dirty: Vec::new(),
                pressure: Vec::new(),
            },
            data_tx,
            data_rx,
            control_rx,
            next_port: RandomState::new().hash_one(0u8) as u32,
            isn_keys: RandomState::new(),
            #[cfg(test)]
            isn_override: None,
        }
    }

    /// Opens connections on this stack from other threads.
    pub(crate) fn dialer(&self) -> TcpDialer {
        TcpDialer {
            global: self.env.global.clone(),
            data: self.data_tx.clone(),
            send_buffer: self.env.config.send_buffer,
        }
    }

    /// The two ends of every connection in the table.
    pub(crate) fn keys(&self) -> impl Iterator<Item = &FlowKey> {
        self.by_key.keys()
    }

    /// Number of connections in the table.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.by_key.len()
    }

    fn get(&mut self, id: ConnId) -> Option<&mut Conn> {
        let slot = self.slots.get_mut(id.slot as usize)?;
        if slot.generation != id.generation {
            return None;
        }
        slot.conn.as_deref_mut()
    }

    fn mark(&mut self, id: ConnId) {
        if let Some(conn) = slot_conn(&mut self.slots, id) {
            self.env.mark_dirty(conn);
        }
    }

    // ----- Received packets -----

    fn parse(&self, packet: &Packet, verify: bool) -> Result<Parsed, TcpDrop> {
        let ip = IpPacket::parse(packet.buf.as_slice()).map_err(|_| TcpDrop::Invalid)?;
        let tcp = TcpSegment::parse(ip.payload()).map_err(|_| TcpDrop::Invalid)?;
        let gso = packet.offload.gso.is_some();
        if verify && packet.offload.checksum.is_none() && !gso {
            let mut sum = checksum::pseudo_header(
                ip.src(),
                ip.dst(),
                IpProtocol::TCP.0,
                tcp.as_bytes().len() as u32,
            );
            sum.add(tcp.as_bytes());
            if sum.fold() != 0xffff {
                return Err(TcpDrop::BadChecksum);
            }
        }
        let mut seg = SegInfo {
            seq: tcp.seq(),
            ack: tcp.ack(),
            flags: tcp.flags(),
            window: tcp.window(),
            len: tcp.payload().len(),
            segs: 1,
            mss: None,
            wscale: None,
            sack_permitted: false,
            ts: None,
            sack: [(0, 0); 4],
            sack_len: 0,
        };
        for option in tcp.options() {
            match option.map_err(|_| TcpDrop::Invalid)? {
                TcpOption::Mss(mss) => seg.mss = Some(mss),
                TcpOption::WindowScale(shift) => seg.wscale = Some(shift),
                TcpOption::SackPermitted => seg.sack_permitted = true,
                TcpOption::Timestamps { value, echo } => seg.ts = Some((value, echo)),
                TcpOption::Sack(blocks) => {
                    for block in blocks.iter() {
                        if seg.sack_len < seg.sack.len() {
                            seg.sack[seg.sack_len] = block;
                            seg.sack_len += 1;
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(gso) = packet.offload.gso
            && gso.segment_size > 0
        {
            seg.segs = seg.len.div_ceil(usize::from(gso.segment_size)).max(1) as u32;
        }
        Ok(Parsed {
            key: FlowKey {
                remote: SocketAddr::new(ip.src(), tcp.src_port()),
                local: SocketAddr::new(ip.dst(), tcp.dst_port()),
            },
            seg,
            payload_start: ip.transport_offset() + tcp.header_len(),
        })
    }

    /// Handles one received TCP packet. New connections are handed to
    /// `offer` once their state exists.
    pub(crate) fn on_packet(
        &mut self,
        packet: Packet,
        verify: bool,
        now: Instant,
        tx: &mut TxQueue,
        offer: &mut dyn FnMut(TcpOffer),
    ) -> Result<(), TcpDrop> {
        self.env.now_ms = self.env.ms(now);
        let Parsed {
            key,
            seg,
            payload_start,
        } = self.parse(&packet, verify)?;
        let payload = (seg.len > 0).then(|| {
            let mut buf = packet.buf;
            buf.advance(payload_start);
            buf.truncate(seg.len);
            buf
        });
        let syn_only = seg.has(TcpFlags::SYN) && !seg.has(TcpFlags::ACK) && !seg.has(TcpFlags::RST);
        if let Some(&slot) = self.by_key.get(&key) {
            let id = ConnId {
                slot,
                generation: self.slots[slot as usize].generation,
            };
            let conn = self.get(id).expect("indexed connection");
            let reopen = syn_only
                && (conn.state == State::Closed
                    || matches!(conn.time_wait_reuse(&seg), Reuse::Allowed));
            if !reopen {
                let conn = self.slots[slot as usize]
                    .conn
                    .as_deref_mut()
                    .expect("present");
                conn.on_segment(&seg, payload, now, &mut self.env, tx);
                self.mark(id);
                return Ok(());
            }
            self.env.count(|c| &c.tcp_time_wait_reuse);
            self.remove(id);
        }
        if !syn_only {
            if !seg.has(TcpFlags::RST) {
                self.env.count(|c| &c.tcp_no_connection);
                self.reset_unknown(&key, &seg, tx);
            }
            return Ok(());
        }
        if !unicast(key.remote.ip()) || !unicast(key.local.ip()) {
            return Err(TcpDrop::Invalid);
        }
        if self.by_key.len() >= self.env.config.max_connections {
            self.env.count(|c| &c.tcp_table_full);
            self.reset_unknown(&key, &seg, tx);
            return Ok(());
        }
        let tcp_offer = self.open(key, &seg, now);
        offer(tcp_offer);
        Ok(())
    }

    /// Creates a connection in `Offered` for a SYN and its offer.
    /// A free slot and the id a connection in it gets.
    fn new_slot(&mut self) -> ConnId {
        let slot = match self.free.pop() {
            Some(slot) => slot,
            None => {
                self.slots.push(Slot {
                    generation: 0,
                    conn: None,
                });
                (self.slots.len() - 1) as u32
            }
        };
        ConnId {
            slot,
            generation: self.slots[slot as usize].generation,
        }
    }

    /// The initial sequence number and timestamp offset of a connection.
    fn isn_for(&self, key: FlowKey, now: Instant) -> (u32, u32) {
        let hash = self.isn_keys.hash_one(key);
        // RFC 6528: a keyed hash of the connection plus a 4 µs clock.
        let clock = (now.saturating_duration_since(self.env.epoch).as_micros() / 4) as u32;
        #[allow(unused_mut)]
        let mut isn = (hash as u32).wrapping_add(clock);
        #[cfg(test)]
        if let Some(fixed) = self.isn_override {
            isn = fixed;
        }
        (isn, (hash >> 32) as u32)
    }

    fn install(&mut self, id: ConnId, conn: Conn) {
        self.by_key.insert(conn.key, id.slot);
        self.slots[id.slot as usize].conn = Some(Box::new(conn));
    }

    fn open(&mut self, key: FlowKey, syn: &SegInfo, now: Instant) -> TcpOffer {
        let id = self.new_slot();
        let (isn, ts_offset) = self.isn_for(key, now);
        let shared = Arc::new(ConnShared::new());
        let (inbox_tx, inbox_rx) = handoff::inbox_unbounded();
        let conn = Conn::offered(
            id,
            key,
            syn,
            isn,
            ts_offset,
            self.env.em.mtu,
            now,
            shared.clone(),
            inbox_tx,
            &self.env.config,
        );
        self.install(id, conn);
        self.env.count(|c| &c.tcp_connections);
        // Schedules the offer timeout.
        self.mark(id);
        TcpOffer::new(
            key,
            OfferParts {
                id,
                shared,
                global: self.env.global.clone(),
                inbox: inbox_rx,
                data: self.data_tx.clone(),
                send_buffer: self.env.config.send_buffer,
            },
        )
    }

    /// Opens a connection for a caller. Failures before the connection
    /// exists resolve the caller's future through `req`.
    fn connect(&mut self, mut req: DialRequest, now: Instant) {
        if req.shared.cancelled.load(Ordering::SeqCst) {
            return;
        }
        let fail = |env: &Env, req: &DialRequest, reason: EndReason| {
            env.count(|c| &c.tcp_active_opens);
            env.count(|c| &c.tcp_connect_failures);
            req.fail(reason);
        };
        if req.local.is_ipv4() != req.remote.is_ipv4() || !unicast(req.remote.ip()) {
            return fail(&self.env, &req, EndReason::Unreachable);
        }
        if self.by_key.len() >= self.env.config.max_connections {
            return fail(&self.env, &req, EndReason::TableFull);
        }
        let key_for = |port: u16| FlowKey {
            remote: req.remote,
            local: SocketAddr::new(req.local.ip(), port),
        };
        let key = if req.local.port() != 0 {
            let key = key_for(req.local.port());
            if self.by_key.contains_key(&key) {
                return fail(&self.env, &req, EndReason::AddrInUse);
            }
            key
        } else {
            // Sequential from a moving start: a port freed by a closed
            // connection is the last to be picked again.
            let (first, last) = self.env.config.local_ports;
            let span = u32::from(last - first) + 1;
            let found = (0..span)
                .map(|i| first + ((self.next_port % span + i) % span) as u16)
                .find(|&port| !self.by_key.contains_key(&key_for(port)));
            let Some(port) = found else {
                return fail(&self.env, &req, EndReason::NoPort);
            };
            self.next_port = u32::from(port - first) + 1;
            key_for(port)
        };
        let id = self.new_slot();
        let (isn, ts_offset) = self.isn_for(key, now);
        let inbox = req.inbox.take().expect("taken once");
        let conn = Conn::connecting(
            id,
            key,
            isn,
            ts_offset,
            self.env.em.mtu,
            now,
            req.shared.clone(),
            inbox,
            &self.env.config,
        );
        self.install(id, conn);
        self.env.count(|c| &c.tcp_active_opens);
        let _ = req.shared.id.set(id);
        // The caller may have given up while the id was not yet published.
        if req.shared.cancelled.load(Ordering::SeqCst)
            && let Some(conn) = slot_conn(&mut self.slots, id)
        {
            conn.close(EndReason::Aborted, &mut self.env);
        }
        self.mark(id);
    }

    /// An ICMP error about a segment of a connection the stack is opening
    /// ends it (RFC 1122 section 4.2.3.9 lets a connect fail on it); errors
    /// about established connections are ignored.
    pub(crate) fn on_icmp(&mut self, packet: &Packet) {
        let Some((key, seq_wire, refused)) = icmp_error(packet.buf.as_slice()) else {
            return;
        };
        let Some(&slot) = self.by_key.get(&key) else {
            return;
        };
        let id = ConnId {
            slot,
            generation: self.slots[slot as usize].generation,
        };
        let Some(conn) = slot_conn(&mut self.slots, id) else {
            return;
        };
        if conn.icmp_error(seq_wire, refused, &mut self.env) {
            self.env.count(|c| &c.tcp_icmp_errors);
            self.mark(id);
        }
    }

    /// Answers a segment that has no connection (RFC 9293 section 3.10.7.1).
    fn reset_unknown(&mut self, key: &FlowKey, seg: &SegInfo, tx: &mut TxQueue) {
        let (seq_wire, ack, flags) = if seg.has(TcpFlags::ACK) {
            (seg.ack, 0, TcpFlags::RST)
        } else {
            let len = seg.len as u32
                + u32::from(seg.has(TcpFlags::SYN))
                + u32::from(seg.has(TcpFlags::FIN));
            (0, seg.seq.wrapping_add(len), TcpFlags::RST | TcpFlags::ACK)
        };
        let repr = TcpRepr {
            src_port: key.local.port(),
            dst_port: key.remote.port(),
            seq: seq_wire,
            ack,
            flags,
            window: 0,
            urgent: 0,
            options: TcpOptions::default(),
        };
        if let Some(packet) = self.env.em.build(key, &repr, Vec::new(), usize::MAX) {
            self.env.count(|c| &c.tcp_rst_sent);
            tx.push(packet, None);
        }
    }

    // ----- The engine's side -----

    /// Drains what the engine sent. Returns whether data is left over.
    pub(crate) fn drain(&mut self, now: Instant, tx: &mut TxQueue, budget: usize) -> bool {
        self.env.now_ms = self.env.ms(now);
        self.control_rx.begin_drain();
        while let Some(control) = self.control_rx.try_recv() {
            match control {
                Control::Accept(id, headroom) => {
                    if let Some(conn) = self.get(id) {
                        conn.accept(headroom);
                        self.mark(id);
                    }
                }
                Control::Reject(id, kind) => {
                    if let Some(conn) = slot_conn(&mut self.slots, id) {
                        conn.reject(kind, now, &mut self.env, tx);
                        self.mark(id);
                    }
                }
                Control::WindowUpdate(id) => {
                    if let Some(conn) = self.get(id) {
                        conn.window_update();
                        self.mark(id);
                    }
                }
                Control::PressureRelieved => {
                    for id in std::mem::take(&mut self.env.pressure) {
                        if let Some(conn) = self.get(id) {
                            conn.pressure_listed = false;
                            conn.window_update();
                            self.mark(id);
                        }
                    }
                }
                Control::ReceiverGone(id) => {
                    if let Some(conn) = slot_conn(&mut self.slots, id) {
                        conn.receiver_gone(now, &self.env);
                        self.mark(id);
                    }
                }
                Control::Connect(req) => self.connect(*req, now),
                Control::WaitForShare(id) => {
                    if let Some(conn) = slot_conn(&mut self.slots, id) {
                        let queued = conn.shared.send_queued.load(Ordering::SeqCst);
                        conn.share_wait = Some(queued);
                        self.share_waiters.insert((queued, id));
                    }
                }
                Control::SendDropped(id) => {
                    if let Some(conn) = slot_conn(&mut self.slots, id) {
                        conn.abort(&mut self.env, tx);
                        self.mark(id);
                    }
                }
            }
        }
        self.data_rx.begin_drain();
        let mut n = 0;
        let global = self.env.global.clone();
        while n < budget {
            let Some(Outgoing { id, item }) = self.data_rx.try_recv() else {
                break;
            };
            n += 1;
            let Some(conn) = self.get(id) else {
                self.env.count(|c| &c.tcp_stale);
                continue;
            };
            match item {
                SendItem::Data(chunk) => conn.send_data(chunk, &global),
                SendItem::Fin => conn.send_fin(),
            }
            self.mark(id);
        }
        self.data_rx.release_blocked();
        n == budget
    }

    // ----- Timers and output -----

    /// Runs due timers.
    pub(crate) fn on_timers(&mut self, now: Instant, tx: &mut TxQueue) {
        self.env.now_ms = self.env.ms(now);
        while let Some(&(at, id)) = self.timers.first() {
            if at > now {
                break;
            }
            self.timers.pop_first();
            let Some(slot) = self.slots.get_mut(id.slot as usize) else {
                continue;
            };
            if slot.generation != id.generation {
                continue;
            }
            let Some(conn) = slot.conn.as_deref_mut() else {
                continue;
            };
            conn.timer_key = None;
            conn.on_timer(now, &mut self.env, tx);
            self.mark(id);
        }
    }

    /// The device refused packets. A full queue gets a writable wakeup,
    /// whereas a hard error must wait for normal TCP recovery.
    pub(crate) fn on_tx_dropped(&mut self, id: ConnId, start: u64, end: u64, full: bool) {
        if let Some(conn) = slot_conn(&mut self.slots, id) {
            conn.local_loss(start, end, &mut self.env);
            if full {
                self.schedule_output(id);
            }
        }
    }

    fn schedule_output(&mut self, id: ConnId) {
        if let Some(conn) = slot_conn(&mut self.slots, id)
            && conn.output_ticket == 0
        {
            self.last_ticket = self.last_ticket.wrapping_add(1).max(1);
            conn.output_ticket = self.last_ticket;
            self.ready.insert((conn.output_ticket, id));
        }
    }

    /// Whether connections still have output waiting for budget.
    pub(crate) fn has_ready(&self) -> bool {
        !self.ready.is_empty() || !self.env.dirty.is_empty()
    }

    /// Sends what every touched connection has due, reschedules timers and
    /// removes closed connections. With `device_full` only control segments
    /// go out.
    pub(crate) fn output(
        &mut self,
        now: Instant,
        tx: &mut TxQueue,
        budget: usize,
        device_full: bool,
    ) {
        self.env.now_ms = self.env.ms(now);
        let mut budget = budget;
        // Give existing waiters the first turn. Leave the rest parked
        // when the device or the budget fills, even across unrelated wakes.
        let mut waiting = self.ready.len();
        let mut i = 0;
        loop {
            let retry = !device_full && budget > 0 && waiting > 0;
            let id = if retry {
                waiting -= 1;
                self.ready.pop_first().unwrap().1
            } else if let Some(&id) = self.env.dirty.get(i) {
                // Window notifications can append marks during this pass.
                i += 1;
                id
            } else {
                break;
            };
            let Some(conn) = slot_conn(&mut self.slots, id) else {
                continue;
            };
            if retry {
                conn.output_ticket = 0;
            } else if !conn.dirty {
                // A queued turn already handled this event.
                continue;
            }
            #[cfg(test)]
            {
                self.output_visits += 1;
            }
            conn.dirty = false;
            let mut conn_budget = CONN_BUDGET.min(budget);
            let more = conn.output(now, &mut self.env, tx, &mut conn_budget, !device_full);
            budget -= CONN_BUDGET.min(budget) - conn_budget;
            if conn.state == State::Closed {
                self.remove(id);
                continue;
            }
            let next = conn.next_deadline(now, &self.env);
            if next != conn.timer_key {
                if let Some(old) = conn.timer_key {
                    self.timers.remove(&(old, id));
                }
                if let Some(at) = next {
                    self.timers.insert((at, id));
                }
                conn.timer_key = next;
            }
            if more {
                self.schedule_output(id);
            }
        }
        self.env.dirty.clear();
    }

    /// Wakes the engine's halves for this pass, once per connection.
    /// Wakes the halves that have news; returns whether a receive half got
    /// data (or its end).
    pub(crate) fn wake(&mut self) -> bool {
        let delivered = !self.env.wake_recv.is_empty();
        for id in std::mem::take(&mut self.env.wake_recv) {
            if let Some(conn) = self.get(id) {
                conn.wake_recv_queued = false;
                if let Some(inbox) = conn.inbox() {
                    inbox.wake();
                }
            }
        }
        // Only an ACK can shrink a live sender's queue, and it already
        // schedules a wake below. Stop at the first queue still blocked.
        for &(queued, id) in &self.share_waiters {
            if !self.env.global.has_send_share(queued) {
                break;
            }
            if let Some(conn) = slot_conn(&mut self.slots, id) {
                self.env.wake_send(conn);
            }
        }
        for id in std::mem::take(&mut self.env.wake_send) {
            if let Some(conn) = slot_conn(&mut self.slots, id) {
                conn.wake_send_queued = false;
                if let Some(queued) = conn.share_wait.take() {
                    self.share_waiters.remove(&(queued, id));
                    conn.shared.waiting_for_share.store(false, Ordering::SeqCst);
                }
                conn.shared.send_waker.wake();
            }
        }
        delivered
    }

    /// Ends the hold of every connection the engine dropped silently, so
    /// its next SYN is offered again. Returns how many ended.
    pub(crate) fn forget_dropped(&mut self) -> usize {
        let mut ended = Vec::new();
        for (i, slot) in self.slots.iter_mut().enumerate() {
            if let Some(conn) = slot.conn.as_deref_mut()
                && conn.state == State::Dropped
            {
                conn.close(EndReason::None, &mut self.env);
                ended.push(ConnId {
                    slot: i as u32,
                    generation: slot.generation,
                });
            }
        }
        for &id in &ended {
            self.remove(id);
        }
        ended.len()
    }

    /// The earliest timer.
    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        self.timers.first().map(|&(at, _)| at)
    }

    fn remove(&mut self, id: ConnId) {
        let slot = &mut self.slots[id.slot as usize];
        if slot.generation != id.generation {
            return;
        }
        let Some(mut conn) = slot.conn.take() else {
            return;
        };
        slot.generation = slot.generation.wrapping_add(1);
        self.free.push(id.slot);
        conn.finish(&self.env.global);
        if let Some(queued) = conn.share_wait {
            self.share_waiters.remove(&(queued, id));
        }
        if conn.output_ticket != 0 {
            self.ready.remove(&(conn.output_ticket, id));
        }
        if let Some(at) = conn.timer_key {
            self.timers.remove(&(at, id));
        }
        self.by_key.remove(&conn.key);
    }
}

impl Drop for TcpCore {
    fn drop(&mut self) {
        let global = self.env.global.clone();
        for slot in &mut self.slots {
            if let Some(conn) = slot.conn.as_deref_mut() {
                conn.finish(&global);
            }
        }
    }
}

/// The connection in `id`'s slot, borrowed apart from the rest of the core.
fn slot_conn(slots: &mut [Slot], id: ConnId) -> Option<&mut Conn> {
    let slot = slots.get_mut(id.slot as usize)?;
    if slot.generation != id.generation {
        return None;
    }
    slot.conn.as_deref_mut()
}

/// Reads an ICMP destination-unreachable message about a TCP segment the
/// stack sent: the connection it is about (as the stack keys it), the
/// segment's sequence number, and whether it means "port unreachable".
fn icmp_error(bytes: &[u8]) -> Option<(FlowKey, u32, bool)> {
    let ip = IpPacket::parse(bytes).ok()?;
    let icmp = IcmpPacket::parse(ip.payload()).ok()?;
    let refused = match (ip.src().is_ipv4(), icmp.kind(), icmp.code()) {
        (true, icmpv4::DEST_UNREACHABLE, icmpv4::CODE_FRAG_NEEDED) => return None,
        (true, icmpv4::DEST_UNREACHABLE, code) => code == icmpv4::CODE_PORT_UNREACHABLE,
        (false, icmpv6::DEST_UNREACHABLE, code) => code == icmpv6::CODE_PORT_UNREACHABLE,
        _ => return None,
    };
    // The invoking packet, cut short: its IP header and at least eight bytes
    // of TCP (ports and sequence number).
    let inner = icmp.body();
    let (src, dst, protocol, transport): (IpAddr, IpAddr, u8, &[u8]) = match inner.first()? >> 4 {
        4 => {
            let ihl = usize::from(inner[0] & 0x0f) * 4;
            let header = inner.get(..ihl.max(20))?;
            let src: [u8; 4] = header[12..16].try_into().ok()?;
            let dst: [u8; 4] = header[16..20].try_into().ok()?;
            (src.into(), dst.into(), header[9], inner.get(ihl.max(20)..)?)
        }
        6 => {
            let header = inner.get(..40)?;
            let src: [u8; 16] = header[8..24].try_into().ok()?;
            let dst: [u8; 16] = header[24..40].try_into().ok()?;
            (src.into(), dst.into(), header[6], &inner[40..])
        }
        _ => return None,
    };
    if protocol != IpProtocol::TCP.0 || transport.len() < 8 {
        return None;
    }
    let port = |at: usize| u16::from_be_bytes([transport[at], transport[at + 1]]);
    let seq = u32::from_be_bytes(transport[4..8].try_into().ok()?);
    let key = FlowKey {
        remote: SocketAddr::new(dst, port(2)),
        local: SocketAddr::new(src, port(0)),
    };
    Some((key, seq, refused))
}
