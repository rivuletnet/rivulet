//! One connection's state machine: RFC 9293 segment processing, the send and
//! receive buffers, loss recovery and timers.
//!
//! Everything here runs on the loop thread. Methods take the time and an
//! [`Env`] with what the connection needs from the stack, and append the
//! packets they produce to a [`TxQueue`]. Sequence numbers are 64-bit
//! counters (see [`super::seq`]).
use super::{
    ConnId, FlowKey, TcpConfig,
    congestion::CongestionControl,
    core::Env,
    halves::{ConnShared, EndReason, PHASE_ESTABLISHED, PHASE_FAILED},
    ranges::RangeSet,
    seq,
};
use crate::{
    handoff::InboxSender,
    stack::{TxQueue, TxTag},
    wire::{TcpFlags, TcpOptions, TcpRepr},
};
use rivulet_core::{
    buf::{Buf, SharedBuf},
    error::FlowErrorKind,
    packet::TAIL_PARTS,
};

/// The longest a short segment waits for more data (see `Conn::defer`).
const DEFER_MAX: Duration = Duration::from_millis(1);
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, atomic::Ordering::SeqCst},
    time::{Duration, Instant},
};

/// Connection states (RFC 9293 section 3.3.2). `Offered` is the time between
/// the SYN and the engine's answer, before anything is sent; `SynSent` is a
/// connection the stack opens itself. There is no `LISTEN`: every SYN
/// becomes an offer.
/// `Dropped` holds a connection the engine dropped without an answer
/// ([`FlowErrorKind::Dropped`]): everything the application sends is
/// swallowed until it expires, so its SYN retries make no new offers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum State {
    Offered,
    Dropped,
    SynSent,
    SynReceived,
    Established,
    FinWait1,
    FinWait2,
    CloseWait,
    Closing,
    LastAck,
    TimeWait,
    Closed,
}

/// The fields of a received segment the state machine needs.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SegInfo {
    pub(crate) seq: u32,
    pub(crate) ack: u32,
    pub(crate) flags: TcpFlags,
    pub(crate) window: u16,
    /// Payload bytes.
    pub(crate) len: usize,
    /// How many segments of the sender's size this stands for (more than one
    /// for a super-segment).
    pub(crate) segs: u32,
    pub(crate) mss: Option<u16>,
    pub(crate) wscale: Option<u8>,
    pub(crate) sack_permitted: bool,
    pub(crate) ts: Option<(u32, u32)>,
    pub(crate) sack: [(u32, u32); 4],
    pub(crate) sack_len: usize,
}
impl SegInfo {
    pub(crate) fn has(&self, flag: TcpFlags) -> bool {
        self.flags.contains(flag)
    }
    /// Sequence space the segment occupies.
    fn seq_len(&self) -> u64 {
        self.len as u64 + u64::from(self.has(TcpFlags::SYN)) + u64::from(self.has(TcpFlags::FIN))
    }
}

/// Most separate ranges remembered as selectively acknowledged. Real loss
/// leaves far fewer; a peer that acknowledges every other byte would make
/// each of its segments cost a walk over as many ranges as it likes.
const MAX_SACKED: usize = 1024;
/// Largest window scale shift (RFC 7323 section 2.3).
const MAX_SHIFT: u8 = 14;
/// TCP option bytes taken by timestamps, aligned.
const TS_LEN: usize = 12;
/// Default MSS when the peer sends none (RFC 9293, RFC 8200).
const DEFAULT_MSS_V4: usize = 536;
const DEFAULT_MSS_V6: usize = 1220;

/// The largest TCP payload one packet of `mtu` carries without options.
fn link_mss(ipv6: bool, mtu: usize) -> usize {
    let ip_header = if ipv6 { 40 } else { 20 };
    mtu.saturating_sub(ip_header + 20).max(64)
}

/// The window scale shift that lets a 16-bit window express `buffer`.
pub(crate) fn shift_for(buffer: usize) -> u8 {
    let mut shift = 0;
    while shift < MAX_SHIFT && (0xffffusize << shift) < buffer {
        shift += 1;
    }
    shift
}

/// Round-trip estimation and the retransmission timeout (RFC 6298).
#[derive(Debug)]
struct Rtt {
    srtt: Option<Duration>,
    rttvar: Duration,
    rto: Duration,
    /// Upper bound of the timeout, also after backoff.
    max: Duration,
    /// The segment being timed: the sequence number whose acknowledgment
    /// ends the measurement, and when it was sent. Cleared when anything at
    /// or below it is retransmitted (Karn's algorithm).
    timed: Option<(u64, Instant)>,
}
impl Rtt {
    fn new(config: &TcpConfig) -> Self {
        Self {
            srtt: None,
            rttvar: Duration::ZERO,
            rto: config.initial_rto,
            max: config.max_rto,
            timed: None,
        }
    }
    fn sample(&mut self, r: Duration, config: &TcpConfig) {
        match self.srtt {
            None => {
                self.srtt = Some(r);
                self.rttvar = r / 2;
            }
            Some(srtt) => {
                let diff = srtt.abs_diff(r);
                self.rttvar = self.rttvar * 3 / 4 + diff / 4;
                self.srtt = Some(srtt * 7 / 8 + r / 8);
            }
        }
        let granularity = Duration::from_millis(1);
        let rto = self.srtt.unwrap_or_default() + (4 * self.rttvar).max(granularity);
        self.rto = rto.clamp(config.min_rto, config.max_rto);
    }
}

/// Out-of-order segments: disjoint, keyed by their first sequence number.
#[derive(Debug, Default)]
pub(crate) struct Ooo {
    segs: BTreeMap<u64, Buf>,
    bytes: usize,
    /// The range of the segment received most recently, reported first in
    /// SACK blocks (RFC 2018 section 4).
    latest: Option<(u64, u64)>,
}
/// What happened to a segment offered to the out-of-order queue.
#[derive(Debug, Eq, PartialEq)]
pub(crate) enum OooInsert {
    Queued,
    Duplicate,
    Full,
}
impl Ooo {
    pub(crate) fn len(&self) -> usize {
        self.segs.len()
    }
    pub(crate) fn bytes(&self) -> usize {
        self.bytes
    }
    pub(crate) fn is_empty(&self) -> bool {
        self.segs.is_empty()
    }
    /// Queues `buf` at `seq`, trimming it against what is already queued.
    pub(crate) fn insert(&mut self, mut seq: u64, mut buf: Buf, max: usize) -> OooInsert {
        let len = buf.as_slice().len() as u64;
        let end = seq + len;
        self.latest = Some((seq, end));
        // Overlap with the segment before.
        if let Some((&s, b)) = self.segs.range(..=seq).next_back() {
            let e = s + b.as_slice().len() as u64;
            if e >= end {
                return OooInsert::Duplicate;
            }
            if e > seq {
                buf.advance((e - seq) as usize);
                seq = e;
            }
        }
        // Segments the new one covers entirely are replaced; one it covers
        // partly cuts it short.
        while let Some((&s, b)) = self.segs.range(seq..end).next() {
            let e = s + b.as_slice().len() as u64;
            if e <= end {
                let removed = self.segs.remove(&s).expect("just found");
                self.bytes -= removed.as_slice().len();
            } else {
                buf.truncate((s - seq) as usize);
                break;
            }
        }
        if buf.as_slice().is_empty() {
            return OooInsert::Duplicate;
        }
        if self.segs.len() >= max {
            return OooInsert::Full;
        }
        self.bytes += buf.as_slice().len();
        self.segs.insert(seq, buf);
        OooInsert::Queued
    }
    /// Takes the queued data that starts at or before `next`, trimmed to
    /// start at `next`. Data entirely below `next` is discarded.
    pub(crate) fn pop(&mut self, next: u64) -> Option<Buf> {
        loop {
            let entry = self.segs.first_entry()?;
            let s = *entry.key();
            if s > next {
                return None;
            }
            let mut buf = entry.remove();
            self.bytes -= buf.as_slice().len();
            let e = s + buf.as_slice().len() as u64;
            if e <= next {
                continue;
            }
            buf.advance((next - s) as usize);
            return Some(buf);
        }
    }
    /// Number of merged ranges, as SACK blocks would report them.
    pub(crate) fn range_count(&self) -> usize {
        let mut count = 0;
        let mut end = None;
        for (&s, b) in &self.segs {
            if end != Some(s) {
                count += 1;
            }
            end = Some(s + b.as_slice().len() as u64);
        }
        count
    }
    /// Merged ranges, the most recently received first, for SACK blocks.
    pub(crate) fn sack_ranges(&self, out: &mut Vec<(u64, u64)>) {
        out.clear();
        for (&s, b) in &self.segs {
            let e = s + b.as_slice().len() as u64;
            match out.last_mut() {
                Some(last) if last.1 == s => last.1 = e,
                _ => out.push((s, e)),
            }
        }
        if let Some((ls, le)) = self.latest
            && let Some(i) = out.iter().position(|&(s, e)| s <= ls && le <= e)
        {
            let first = out.remove(i);
            out.insert(0, first);
        }
    }
}

/// Timestamp option state (RFC 7323).
#[derive(Clone, Copy, Debug)]
struct Timestamps {
    /// TS.Recent: the value echoed back.
    recent: u32,
    /// Added to the stack's clock for this connection's TSval.
    offset: u32,
}

/// Options and parameters negotiated from the SYN.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Negotiated {
    /// Payload bytes per segment this side sends.
    pub(crate) snd_mss: usize,
    /// MSS this side advertises.
    pub(crate) rcv_mss: usize,
    pub(crate) snd_shift: u8,
    pub(crate) rcv_shift: u8,
    pub(crate) sack: bool,
    pub(crate) ts: Option<u32>,
    /// Window scaling was negotiated (both sides send the option).
    pub(crate) scale: bool,
}
impl Negotiated {
    /// What this side offers in its own SYN, before the peer answered.
    pub(crate) fn offer(ipv6: bool, mtu: usize, config: &TcpConfig) -> Self {
        let link_mss = link_mss(ipv6, mtu);
        Self {
            snd_mss: link_mss.min(if ipv6 { DEFAULT_MSS_V6 } else { DEFAULT_MSS_V4 }),
            rcv_mss: link_mss.min(0xffff),
            snd_shift: 0,
            rcv_shift: if config.window_scale {
                shift_for(config.recv_buffer_max)
            } else {
                0
            },
            sack: config.sack,
            ts: config.timestamps.then_some(0),
            scale: config.window_scale,
        }
    }
    /// Settles an offer with the peer's SYN (or SYN-ACK): each option holds
    /// only if both sides sent it.
    pub(crate) fn settle(&mut self, syn: &SegInfo, ipv6: bool, mtu: usize) {
        let peer_mss = syn.mss.map_or(
            if ipv6 { DEFAULT_MSS_V6 } else { DEFAULT_MSS_V4 },
            usize::from,
        );
        self.ts = self.ts.and(syn.ts.map(|(value, _)| value));
        self.scale = self.scale && syn.wscale.is_some();
        if self.scale {
            self.snd_shift = syn.wscale.unwrap_or(0).min(MAX_SHIFT);
        } else {
            self.snd_shift = 0;
            self.rcv_shift = 0;
        }
        self.sack = self.sack && syn.sack_permitted;
        let opts = if self.ts.is_some() { TS_LEN } else { 0 };
        self.snd_mss = peer_mss
            .min(link_mss(ipv6, mtu))
            .saturating_sub(opts)
            .max(64);
    }
    /// Negotiates from the peer's SYN, for a device of `mtu`.
    pub(crate) fn from_syn(syn: &SegInfo, ipv6: bool, mtu: usize, config: &TcpConfig) -> Self {
        let ip_header = if ipv6 { 40 } else { 20 };
        let link_mss = mtu.saturating_sub(ip_header + 20).max(64);
        let peer_mss = syn.mss.map_or(
            if ipv6 { DEFAULT_MSS_V6 } else { DEFAULT_MSS_V4 },
            usize::from,
        );
        let ts = syn.ts.filter(|_| config.timestamps).map(|(value, _)| value);
        let opts = if ts.is_some() { TS_LEN } else { 0 };
        let scale = config.window_scale && syn.wscale.is_some();
        Self {
            snd_mss: peer_mss.min(link_mss).saturating_sub(opts).max(64),
            rcv_mss: link_mss.min(0xffff),
            snd_shift: if scale {
                syn.wscale.unwrap_or(0).min(MAX_SHIFT)
            } else {
                0
            },
            rcv_shift: if scale {
                shift_for(config.recv_buffer_max)
            } else {
                0
            },
            sack: config.sack && syn.sack_permitted,
            ts,
            scale,
        }
    }
}

/// One connection.
#[derive(Debug)]
pub(crate) struct Conn {
    pub(crate) id: ConnId,
    pub(crate) key: FlowKey,
    pub(crate) state: State,
    pub(crate) shared: Arc<ConnShared>,
    inbox: Option<InboxSender<Buf>>,
    /// Headroom of payloads the stack copies, from the engine's hint.
    copy_headroom: usize,

    neg: Negotiated,
    ts: Option<Timestamps>,

    // Send side.
    iss: u64,
    snd_una: u64,
    /// Next new sequence number to send; retransmissions do not move it.
    snd_nxt: u64,
    snd_wnd: u64,
    snd_wl1: u64,
    snd_wl2: u64,
    max_snd_wnd: u64,
    /// Data not yet acknowledged, each chunk with its first sequence number.
    sndbuf: VecDeque<(u64, SharedBuf)>,
    /// Sequence number after the last byte of data the engine handed over;
    /// the FIN goes here.
    data_end: u64,
    /// The engine closed its sending direction.
    fin_queued: bool,
    sacked: RangeSet,
    /// Ranges marked lost and not yet retransmitted.
    lost: RangeSet,
    /// Ranges retransmitted during the current recovery.
    rtx: RangeSet,
    /// First sequence number not yet sent at the last recovery retransmission.
    snd_nxt_at_rtx: u64,
    /// In loss recovery until this is acknowledged.
    recovery: Option<u64>,
    /// After a timeout, duplicate acknowledgments below this do not start
    /// fast recovery (RFC 6582 section 3.2).
    rto_recover: Option<u64>,
    dupacks: u32,
    cc: Box<dyn CongestionControl>,
    rtt: Rtt,
    /// Retransmission or persist timer.
    rtx_at: Option<Instant>,
    /// Whether `rtx_at` is the persist timer.
    persist: bool,
    backoff: u32,
    retries: u32,

    // Receive side.
    irs: u64,
    rcv_nxt: u64,
    /// Furthest right edge promised to the peer, including earlier ACKs.
    rcv_adv: u64,
    last_ack_sent: u64,
    ooo: Ooo,
    rcv_cap: usize,
    /// The receive buffer the latest window used: `rcv_cap`, or less while
    /// the stack's budget is shared.
    wnd_cap: usize,
    /// Bytes read at the last window-sized delivery sample.
    sampled_at: u64,
    /// For active opens, the SYN timestamp until the handshake completes,
    /// then the start of the current delivery sample.
    sample_ms: u64,
    /// A download may never send enough data to measure a data RTT.
    handshake_ms: u32,
    pushed_chunks: u64,
    /// Where the application's FIN is, once seen.
    peer_fin: Option<u64>,
    ack_now: bool,
    unacked_segs: u32,
    delack_at: Option<Instant>,
    /// First new sequence number sent in this millisecond on a tunnel.
    burst_ms: u64,
    burst_start: u64,
    /// Deadline for either a short segment or the next tunnel burst.
    defer_at: Option<Instant>,
    /// The engine read enough that a window update may be due.
    window_check: bool,
    keepalive_probes: u32,
    last_rx: Instant,
    /// `TIME-WAIT` or `FIN-WAIT-2` timeout.
    linger_at: Option<Instant>,

    /// Bookkeeping of the connection table.
    pub(crate) dirty: bool,
    /// Position in the output queue, zero when not queued.
    pub(crate) output_ticket: u64,
    pub(crate) timer_key: Option<Instant>,
    pub(crate) wake_recv_queued: bool,
    pub(crate) wake_send_queued: bool,
    /// Queue length indexing this connection in the send share waiters.
    pub(crate) share_wait: Option<i64>,
    /// Whether the connection is on the list of windows limited by memory
    /// pressure.
    pub(crate) pressure_listed: bool,
    /// The last millisecond this connection received data.
    rx_ms: u64,
    pub(crate) end_reason: EndReason,
}

/// What a segment did to a connection in `TIME-WAIT` that receives a SYN.
pub(crate) enum Reuse {
    /// The SYN may open a new connection in place of this one.
    Allowed,
    /// The SYN belongs to the old connection.
    Denied,
}

impl Conn {
    /// A connection for a SYN, waiting for the engine's answer.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn offered(
        id: ConnId,
        key: FlowKey,
        syn: &SegInfo,
        isn: u32,
        ts_offset: u32,
        mtu: usize,
        now: Instant,
        shared: Arc<ConnShared>,
        inbox: InboxSender<Buf>,
        config: &TcpConfig,
    ) -> Self {
        let neg = Negotiated::from_syn(syn, key.remote.is_ipv6(), mtu, config);
        let mut conn = Self::new(id, key, neg, isn, ts_offset, now, shared, inbox, config);
        let irs = seq::initial(syn.seq);
        conn.irs = irs;
        conn.rcv_nxt = irs + 1;
        conn.rcv_adv = irs + 1;
        conn.last_ack_sent = irs + 1;
        conn.snd_wnd = u64::from(syn.window);
        conn.max_snd_wnd = conn.snd_wnd;
        conn.snd_wl1 = irs;
        if let (Some(ts), Some((value, _))) = (&mut conn.ts, syn.ts) {
            ts.recent = value;
        }
        // How long the engine may take to answer the offer.
        conn.linger_at = Some(now + config.offer_timeout);
        conn
    }

    /// A connection the stack opens itself: its SYN goes out on the next
    /// output pass.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn connecting(
        id: ConnId,
        key: FlowKey,
        isn: u32,
        ts_offset: u32,
        mtu: usize,
        now: Instant,
        shared: Arc<ConnShared>,
        inbox: InboxSender<Buf>,
        config: &TcpConfig,
    ) -> Self {
        let neg = Negotiated::offer(key.remote.is_ipv6(), mtu, config);
        let mut conn = Self::new(id, key, neg, isn, ts_offset, now, shared, inbox, config);
        conn.state = State::SynSent;
        // The receive side starts with the peer's SYN; until then the
        // window advertised in the SYN is kept as `rcv_adv - rcv_nxt`.
        conn.irs = 0;
        conn.rcv_nxt = 0;
        conn.rcv_adv = 0;
        conn.last_ack_sent = 0;
        conn
    }

    #[allow(clippy::too_many_arguments)]
    fn new(
        id: ConnId,
        key: FlowKey,
        neg: Negotiated,
        isn: u32,
        ts_offset: u32,
        now: Instant,
        shared: Arc<ConnShared>,
        inbox: InboxSender<Buf>,
        config: &TcpConfig,
    ) -> Self {
        let iss = seq::initial(isn);
        let _ = shared.local.set(key.local);
        Self {
            id,
            key,
            state: State::Offered,
            shared,
            inbox: Some(inbox),
            copy_headroom: 0,
            ts: neg.ts.map(|_| Timestamps {
                recent: 0,
                offset: ts_offset,
            }),
            cc: config.congestion.make(neg.snd_mss),
            neg,
            iss,
            snd_una: iss,
            snd_nxt: iss,
            snd_wnd: 0,
            snd_wl1: 0,
            snd_wl2: iss,
            max_snd_wnd: 0,
            sndbuf: VecDeque::new(),
            data_end: iss + 1,
            fin_queued: false,
            sacked: RangeSet::default(),
            lost: RangeSet::default(),
            rtx: RangeSet::default(),
            snd_nxt_at_rtx: 0,
            recovery: None,
            rto_recover: None,
            dupacks: 0,
            rtt: Rtt::new(config),
            rtx_at: None,
            persist: false,
            backoff: 0,
            retries: 0,
            irs: 0,
            rcv_nxt: 0,
            rcv_adv: 0,
            last_ack_sent: 0,
            ooo: Ooo::default(),
            rcv_cap: config
                .recv_buffer_initial
                .min(config.recv_buffer_max)
                .max(1),
            wnd_cap: config
                .recv_buffer_initial
                .min(config.recv_buffer_max)
                .max(1),
            sampled_at: 0,
            sample_ms: 0,
            handshake_ms: 0,
            pushed_chunks: 0,
            peer_fin: None,
            ack_now: false,
            unacked_segs: 0,
            delack_at: None,
            window_check: false,
            keepalive_probes: 0,
            last_rx: now,
            linger_at: None,
            dirty: false,
            output_ticket: 0,
            timer_key: None,
            burst_ms: 0,
            burst_start: 0,
            defer_at: None,
            wake_recv_queued: false,
            wake_send_queued: false,
            share_wait: None,
            pressure_listed: false,
            rx_ms: 0,
            end_reason: EndReason::None,
        }
    }

    /// Whether a SYN arriving in `TIME-WAIT` may reopen the connection: its
    /// sequence number (or timestamp) must be newer than the old one's
    /// (RFC 6191).
    pub(crate) fn time_wait_reuse(&self, syn: &SegInfo) -> Reuse {
        if self.state != State::TimeWait {
            return Reuse::Denied;
        }
        if let (Some(ts), Some((value, _))) = (&self.ts, syn.ts) {
            return if (value.wrapping_sub(ts.recent) as i32) > 0 {
                Reuse::Allowed
            } else {
                Reuse::Denied
            };
        }
        if seq::extend(syn.seq, self.rcv_nxt) > self.rcv_nxt {
            Reuse::Allowed
        } else {
            Reuse::Denied
        }
    }

    /// The sender of the engine's inbox while the receive direction is open.
    pub(crate) fn inbox(&self) -> Option<&InboxSender<Buf>> {
        self.inbox.as_ref()
    }

    // ----- Answers from the engine -----

    /// The engine accepted the offer: send the SYN-ACK.
    pub(crate) fn accept(&mut self, headroom: usize) {
        if self.state != State::Offered {
            return;
        }
        self.copy_headroom = headroom;
        self.state = State::SynReceived;
        self.linger_at = None;
    }

    /// The engine rejected the offer: reset the SYN, or with
    /// [`FlowErrorKind::Dropped`] answer nothing and swallow what the
    /// application sends for [`TcpConfig::drop_hold`].
    pub(crate) fn reject(
        &mut self,
        kind: FlowErrorKind,
        now: Instant,
        env: &mut Env,
        tx: &mut TxQueue,
    ) {
        if self.state != State::Offered {
            return;
        }
        env.count(|c| &c.tcp_rejected);
        if kind == FlowErrorKind::Dropped {
            env.count(|c| &c.tcp_dropped);
            self.state = State::Dropped;
            self.end_reason = EndReason::Aborted;
            self.release(EndReason::Aborted);
            self.linger_at = Some(now + env.config.drop_hold);
            return;
        }
        self.send_rst(env, tx);
        self.close(EndReason::Aborted, env);
    }

    /// Data the engine sent.
    pub(crate) fn send_data(&mut self, chunk: SharedBuf, global: &super::halves::TcpGlobal) {
        let len = chunk.len();
        let open = matches!(
            self.state,
            State::Established | State::CloseWait | State::SynReceived
        ) && !self.fin_queued;
        if !open {
            self.shared.unqueued(len, global);
            return;
        }
        self.sndbuf.push_back((self.data_end, chunk));
        self.data_end += len as u64;
    }

    /// The engine closed its sending direction.
    pub(crate) fn send_fin(&mut self) {
        if matches!(
            self.state,
            State::Established | State::CloseWait | State::SynReceived
        ) {
            self.fin_queued = true;
        }
    }

    /// The engine dropped its send half without closing.
    pub(crate) fn abort(&mut self, env: &mut Env, tx: &mut TxQueue) {
        if self.state == State::Closed {
            return;
        }
        if matches!(self.state, State::Offered | State::Dropped) {
            return;
        }
        env.count(|c| &c.tcp_aborted);
        if self.state == State::SynSent {
            // Nothing to reset yet; a late SYN-ACK finds no connection and
            // is answered with a reset.
            return self.close(EndReason::Aborted, env);
        }
        if self.state != State::TimeWait {
            self.send_rst(env, tx);
        }
        self.close(EndReason::Aborted, env);
    }

    /// The engine dropped its receive half.
    pub(crate) fn receiver_gone(&mut self, now: Instant, env: &Env) {
        self.window_check = true;
        self.arm_fin_timeout(now, env);
    }

    /// In `FIN-WAIT-2` with nobody reading, the application's FIN is waited
    /// for only so long.
    fn arm_fin_timeout(&mut self, now: Instant, env: &Env) {
        if self.state == State::FinWait2
            && self.linger_at.is_none()
            && self.shared.receiver_gone.load(SeqCst)
        {
            self.linger_at = Some(now + env.config.fin_timeout);
        }
    }

    /// The engine read enough data for a window update to be worthwhile.
    pub(crate) fn window_update(&mut self) {
        self.window_check = true;
    }

    // ----- Segments from the application -----

    /// Processes a segment for this connection. `payload` holds exactly the
    /// segment's payload when it has any.
    pub(crate) fn on_segment(
        &mut self,
        seg: &SegInfo,
        payload: Option<Buf>,
        now: Instant,
        env: &mut Env,
        tx: &mut TxQueue,
    ) {
        self.last_rx = now;
        self.keepalive_probes = 0;
        match self.state {
            State::Closed => {}
            State::Dropped => env.count(|c| &c.tcp_dropped_segments),
            State::Offered => self.on_segment_offered(seg, env),
            State::SynSent => self.on_segment_syn_sent(seg, now, env, tx),
            _ => self.on_segment_synced(seg, payload, now, env, tx),
        }
    }

    fn on_segment_offered(&mut self, seg: &SegInfo, env: &mut Env) {
        if seg.has(TcpFlags::RST) {
            if seq::extend(seg.seq, self.rcv_nxt) == self.rcv_nxt {
                env.count(|c| &c.tcp_rst_received);
                self.close(EndReason::Reset, env);
            }
            return;
        }
        if seg.has(TcpFlags::SYN) && !seg.has(TcpFlags::ACK) {
            env.count(|c| &c.tcp_dup_syn);
            let irs = seq::extend(seg.seq, self.irs);
            if irs != self.irs {
                // The application retried with a new initial sequence
                // number: answer that one.
                self.irs = irs;
                self.rcv_nxt = irs + 1;
                self.rcv_adv = irs + 1;
                self.last_ack_sent = irs + 1;
                self.snd_wnd = u64::from(seg.window);
                self.max_snd_wnd = self.snd_wnd;
                self.snd_wl1 = irs;
            }
            if let (Some(ts), Some((value, _))) = (&mut self.ts, seg.ts) {
                ts.recent = value;
            }
            return;
        }
        // Nothing was sent yet, so nothing else can be valid.
        env.count(|c| &c.tcp_unexpected);
    }

    /// A segment while this side's SYN is out (RFC 9293 section 3.10.7.3).
    fn on_segment_syn_sent(
        &mut self,
        seg: &SegInfo,
        now: Instant,
        env: &mut Env,
        tx: &mut TxQueue,
    ) {
        let ack = seg
            .has(TcpFlags::ACK)
            .then(|| seq::extend(seg.ack, self.snd_una));
        let ack_ok = ack.is_some_and(|ack| ack > self.iss && ack <= self.snd_nxt);
        if ack.is_some() && !ack_ok {
            if !seg.has(TcpFlags::RST) {
                env.count(|c| &c.tcp_bad_ack);
                self.send_rst_for(seg, env, tx);
            }
            return;
        }
        if seg.has(TcpFlags::RST) {
            if ack_ok {
                env.count(|c| &c.tcp_rst_received);
                env.count(|c| &c.tcp_connect_failures);
                self.close(EndReason::Refused, env);
            }
            return;
        }
        if !seg.has(TcpFlags::SYN) {
            env.count(|c| &c.tcp_unexpected);
            return;
        }
        // The peer's SYN: the receive side starts, the options settle.
        let promised = self.rcv_adv.saturating_sub(self.rcv_nxt);
        self.irs = seq::initial(seg.seq);
        self.rcv_nxt = self.irs + 1;
        self.rcv_adv = self.rcv_nxt + promised;
        self.last_ack_sent = self.rcv_nxt;
        let ipv6 = self.key.remote.is_ipv6();
        self.neg.settle(seg, ipv6, env.em.mtu);
        self.ts = match (self.ts, self.neg.ts) {
            (Some(ts), Some(value)) => Some(Timestamps {
                recent: value,
                offset: ts.offset,
            }),
            _ => None,
        };
        self.cc = env.config.congestion.make(self.neg.snd_mss);
        // The window in a SYN is never scaled.
        self.snd_wnd = u64::from(seg.window);
        self.max_snd_wnd = self.snd_wnd;
        self.snd_wl1 = self.irs;
        self.ack_now = true;
        match ack {
            Some(ack) if ack_ok => {
                if self.retries == 0 && self.neg.scale && self.sample_ms != 0 {
                    self.handshake_ms = env.now_ms.saturating_sub(self.sample_ms) as u32;
                }
                self.sample_ms = 0;
                self.snd_una = ack;
                self.snd_wl2 = ack;
                self.lost.clear();
                self.rtx_at = None;
                self.retries = 0;
                self.backoff = 0;
                self.establish(now, env);
            }
            _ => {
                // Simultaneous open: answer with SYN-ACK and wait for the
                // ACK in SYN-RECEIVED.
                env.count(|c| &c.tcp_simultaneous_opens);
                self.state = State::SynReceived;
                self.lost.insert(self.iss, self.iss + 1);
            }
        }
    }

    fn on_segment_synced(
        &mut self,
        seg: &SegInfo,
        payload: Option<Buf>,
        now: Instant,
        env: &mut Env,
        tx: &mut TxQueue,
    ) {
        let seg_seq = seq::extend(seg.seq, self.rcv_nxt);
        let seg_len = seg.seq_len();
        let rst = seg.has(TcpFlags::RST);

        if self.state == State::SynReceived
            && seg.has(TcpFlags::SYN)
            && !seg.has(TcpFlags::ACK)
            && !rst
            && seg_seq == self.irs
        {
            // A retransmitted SYN: the SYN-ACK was lost.
            env.count(|c| &c.tcp_dup_syn);
            self.lost.insert(self.iss, self.iss + 1);
            return;
        }
        if self.state == State::SynReceived
            && seg.has(TcpFlags::SYN)
            && seg.has(TcpFlags::ACK)
            && !rst
            && seg_seq == self.irs
            && seq::extend(seg.ack, self.snd_una) == self.iss + 1
        {
            // Simultaneous open: the peer's SYN-ACK acknowledges our SYN.
            self.snd_una = self.iss + 1;
            self.lost.clear();
            self.rtx_at = None;
            self.retries = 0;
            self.backoff = 0;
            self.ack_now = true;
            self.establish(now, env);
            return;
        }

        // PAWS (RFC 7323 section 5).
        if let (Some(ts), Some((value, _))) = (&self.ts, seg.ts)
            && !rst
            && (value.wrapping_sub(ts.recent) as i32) < 0
        {
            env.count(|c| &c.tcp_paws_dropped);
            self.ack_now = true;
            return;
        }

        // Sequence acceptability (RFC 9293 section 3.10.7.4).
        let wnd = self.rcv_adv.saturating_sub(self.rcv_nxt);
        let in_window = |s: u64| s >= self.rcv_nxt && s < self.rcv_nxt + wnd;
        let acceptable = match (seg_len, wnd) {
            (0, 0) => seg_seq == self.rcv_nxt,
            (0, _) => in_window(seg_seq),
            (_, 0) => false,
            (_, _) => in_window(seg_seq) || in_window(seg_seq + seg_len - 1),
        };
        if !acceptable {
            if rst {
                return;
            }
            // Out of window, a duplicate, a keepalive or window probe: all
            // get an acknowledgment. With a zero window the ACK field still
            // counts (RFC 9293 section 3.10.7.4).
            self.ack_now = true;
            if seg_len > 0 && seg_seq + seg_len <= self.rcv_nxt {
                env.count(|c| &c.tcp_dup_segments);
            } else if seg_len > 0 && wnd > 0 {
                env.count(|c| &c.tcp_out_of_window);
            }
            if wnd == 0 && seg_seq == self.rcv_nxt && seg.has(TcpFlags::ACK) {
                self.on_ack(seg, seg_seq, now, env, tx);
            }
            return;
        }

        // RST (RFC 5961 section 3.2): only an exact match resets.
        if rst {
            if seg_seq == self.rcv_nxt {
                env.count(|c| &c.tcp_rst_received);
                self.close(EndReason::Reset, env);
            } else {
                env.count(|c| &c.tcp_challenge_acks);
                self.ack_now = true;
            }
            return;
        }

        // SYN in a synchronized state (RFC 5961 section 4).
        if seg.has(TcpFlags::SYN) {
            env.count(|c| &c.tcp_challenge_acks);
            self.ack_now = true;
            return;
        }

        if !seg.has(TcpFlags::ACK) {
            env.count(|c| &c.tcp_unexpected);
            return;
        }

        // Timestamps: remember the value to echo (RFC 7323 section 4.3).
        if let (Some(ts), Some((value, _))) = (&mut self.ts, seg.ts)
            && seg_seq <= self.last_ack_sent
            && (value.wrapping_sub(ts.recent) as i32) >= 0
        {
            ts.recent = value;
        }

        if self.state == State::SynReceived {
            let ack = seq::extend(seg.ack, self.snd_una);
            if ack <= self.snd_una || ack > self.snd_nxt {
                env.count(|c| &c.tcp_bad_ack);
                self.send_rst_for(seg, env, tx);
                return;
            }
            self.establish(now, env);
        }
        if !self.on_ack(seg, seg_seq, now, env, tx) {
            return;
        }
        if self.state == State::Closed {
            return;
        }

        // Data and FIN.
        let receiving = matches!(
            self.state,
            State::Established | State::FinWait1 | State::FinWait2
        );
        if seg.has(TcpFlags::FIN) {
            let fin = seg_seq + seg.len as u64;
            if receiving && fin < self.rcv_adv.max(self.rcv_nxt + 1) {
                self.peer_fin = Some(fin);
            }
        }
        if let Some(buf) = payload.filter(|_| receiving && seg.len > 0) {
            let ms = env.ms(now);
            env.receivers.note(&mut self.rx_ms, ms);
            self.on_data(seg_seq, buf, seg.segs, env, tx);
            if self.state == State::Closed {
                return;
            }
        } else if !receiving && seg.len > 0 {
            // Data after the application's FIN.
            self.ack_now = true;
        }
        if let Some(fin) = self.peer_fin
            && fin == self.rcv_nxt
            && receiving
        {
            self.on_fin(now, env);
        } else if seg.has(TcpFlags::FIN) && !receiving {
            // A retransmitted FIN.
            self.ack_now = true;
            if self.state == State::TimeWait {
                self.linger_at = Some(now + env.config.time_wait);
            }
        }
    }

    fn establish(&mut self, now: Instant, env: &mut Env) {
        self.state = State::Established;
        env.count(|c| &c.tcp_established);
        self.shared.phase.store(PHASE_ESTABLISHED, SeqCst);
        self.shared.accept_waker.wake();
        self.last_rx = now;
    }

    /// Processes the acknowledgment field. Returns false if the segment must
    /// be dropped.
    fn on_ack(
        &mut self,
        seg: &SegInfo,
        seg_seq: u64,
        now: Instant,
        env: &mut Env,
        tx: &mut TxQueue,
    ) -> bool {
        let ack = seq::extend(seg.ack, self.snd_una);
        if ack > self.snd_nxt {
            // Acknowledges something never sent (RFC 5961 section 5.2).
            env.count(|c| &c.tcp_bad_ack);
            self.ack_now = true;
            return false;
        }
        if ack + self.max_snd_wnd.max(1 << 16) < self.snd_una {
            env.count(|c| &c.tcp_bad_ack);
            self.ack_now = true;
            return false;
        }
        let flight = self.snd_nxt - self.snd_una;
        let window = u64::from(seg.window) << self.neg.snd_shift;
        if ack > self.snd_una {
            if let Some((end, sent)) = self.rtt.timed
                && ack >= end
            {
                self.rtt
                    .sample(now.saturating_duration_since(sent), &env.config);
                self.rtt.timed = None;
            }
            self.snd_una = ack;
            let acked = self.release_acked(env);
            self.sacked.remove_below(ack);
            self.lost.remove_below(ack);
            self.rtx.remove_below(ack);
            self.backoff = 0;
            self.retries = 0;
            self.dupacks = 0;
            if self.snd_una < self.snd_nxt {
                self.rtx_at = Some(now + self.rto());
                self.persist = false;
            } else {
                self.rtx_at = None;
            }
            if let Some(recover) = self.rto_recover
                && ack >= recover
            {
                self.rto_recover = None;
            }
            match self.recovery {
                Some(recover) if ack >= recover => self.end_recovery(),
                Some(_) => {
                    // A partial acknowledgment (RFC 6582): without SACK the
                    // next segment is lost too.
                    if !self.neg.sack {
                        let end = (ack + self.neg.snd_mss as u64).min(self.snd_nxt);
                        self.lost.insert(ack, end);
                    }
                }
                None if acked > 0 => self.cc.on_ack(acked, flight as usize),
                None => {}
            }
            // Our SYN or FIN acknowledged.
            let fin_acked = self.fin_queued && self.snd_una > self.data_end;
            match self.state {
                State::FinWait1 if fin_acked => {
                    self.state = State::FinWait2;
                    self.shared.send_closed.store(true, SeqCst);
                    self.arm_fin_timeout(now, env);
                }
                State::Closing if fin_acked => self.enter_time_wait(now, env),
                State::LastAck if fin_acked => {
                    self.close(EndReason::None, env);
                    return false;
                }
                _ => {}
            }
        } else if ack == self.snd_una
            && seg.len == 0
            && !seg.has(TcpFlags::FIN)
            && window == self.snd_wnd
            && self.snd_una < self.snd_nxt
        {
            self.dupacks += 1;
        }
        // Send window (RFC 9293 section 3.10.7.4, SND.WL1 and SND.WL2).
        if self.snd_wl1 < seg_seq || (self.snd_wl1 == seg_seq && self.snd_wl2 <= ack) {
            if window > self.snd_wnd && self.persist {
                // The window opened: probing is over.
                self.rtx_at = None;
                self.persist = false;
                self.backoff = 0;
            }
            self.snd_wnd = window;
            self.snd_wl1 = seg_seq;
            self.snd_wl2 = ack;
            self.max_snd_wnd = self.max_snd_wnd.max(window);
        }
        if self.neg.sack {
            for &(left, right) in &seg.sack[..seg.sack_len] {
                let left = seq::extend(left, self.snd_una);
                let right = seq::extend(right, self.snd_una);
                if left < right && left >= self.snd_una && right <= self.snd_nxt {
                    self.sacked.insert(left, right);
                    if self.sacked.len() > MAX_SACKED {
                        // It touched no other, so this takes it back.
                        self.sacked.remove(left, right);
                        continue;
                    }
                    self.lost.remove(left, right);
                }
            }
        }
        self.detect_losses(env);
        let _ = tx;
        true
    }

    fn end_recovery(&mut self) {
        self.recovery = None;
        self.rtx.clear();
        self.cc.on_recovery_end();
    }

    /// Marks holes lost and starts recovery (RFC 6675 section 5, RFC 6582).
    fn detect_losses(&mut self, env: &mut Env) {
        if self.snd_una >= self.snd_nxt || self.state_before_established() {
            return;
        }
        let mss = self.neg.snd_mss as u64;
        let mut found = false;
        if self.neg.sack
            && let Some((_, highest)) = self.sacked.last()
        {
            // A retransmission can itself be lost. If the oldest retry is
            // still missing after DupThresh worth of *new* data arrived,
            // start a new recovery and reduce the window again. The cutoff
            // moves on every retry, so replayed SACKs are never evidence.
            if highest > self.snd_nxt_at_rtx + 2 * mss
                && self.rtx.contains(self.snd_una)
                && !self.sacked.contains(self.snd_una)
                && self.sacked.bytes_above(self.snd_nxt_at_rtx) > 2 * mss
            {
                self.end_recovery();
            }
            // Lost once more than DupThresh - 1 segments' worth of data
            // above it is selectively acknowledged.
            let below = self.sacked.covered_from(2 * mss).unwrap_or(0);
            for (start, end) in self.sacked.gaps(self.snd_una, below) {
                for (s, e) in self.rtx.gaps(start, end) {
                    if !self.lost.contains(s) {
                        found = true;
                    }
                    self.lost.insert(s, e);
                }
            }
        }
        let dup_trigger = self.dupacks >= 3 && self.rto_recover.is_none();
        if self.recovery.is_none() && (found || dup_trigger) {
            let flight = (self.snd_nxt - self.snd_una) as usize;
            self.recovery = Some(self.snd_nxt);
            self.cc.on_congestion(flight);
            env.count(|c| &c.tcp_fast_recoveries);
            if self.lost.is_empty() {
                // Fast retransmit of the first unacknowledged segment.
                let end = self
                    .sacked
                    .first()
                    .map_or(self.snd_una + mss, |(s, _)| s.min(self.snd_una + mss))
                    .min(self.snd_nxt);
                for (s, e) in self.rtx.gaps(self.snd_una, end) {
                    self.lost.insert(s, e);
                }
            }
        }
    }

    fn state_before_established(&self) -> bool {
        matches!(
            self.state,
            State::Offered | State::Dropped | State::SynSent | State::SynReceived
        )
    }

    /// Drops acknowledged data from the send buffer; returns its length.
    fn release_acked(&mut self, env: &mut Env) -> usize {
        let data_ack = self.snd_una.min(self.data_end);
        let mut freed = 0;
        while let Some((start, chunk)) = self.sndbuf.front_mut() {
            let end = *start + chunk.len() as u64;
            if end <= data_ack {
                freed += chunk.len();
                self.sndbuf.pop_front();
            } else {
                if *start < data_ack {
                    let n = (data_ack - *start) as usize;
                    chunk.advance(n);
                    *start = data_ack;
                    freed += n;
                }
                break;
            }
        }
        if freed > 0 {
            self.shared.unqueued(freed, &env.global);
            env.wake_send(self);
        }
        freed
    }

    fn on_data(&mut self, seg_seq: u64, mut buf: Buf, segs: u32, env: &mut Env, tx: &mut TxQueue) {
        let mut start = seg_seq;
        if start < self.rcv_nxt {
            let skip = (self.rcv_nxt - start) as usize;
            buf.advance(skip.min(buf.as_slice().len()));
            start = self.rcv_nxt;
        }
        // Never beyond the advertised window.
        let limit = self.rcv_adv.max(self.rcv_nxt);
        let room = limit.saturating_sub(start) as usize;
        if buf.as_slice().len() > room {
            env.count(|c| &c.tcp_window_trimmed);
            buf.truncate(room);
        }
        if buf.as_slice().is_empty() {
            self.ack_now = true;
            return;
        }
        let discard = self.shared.receiver_gone.load(SeqCst);
        if discard && self.fin_queued {
            // Data for a connection the engine has fully closed: like data
            // arriving at a closed socket, it resets the connection.
            env.count(|c| &c.tcp_aborted);
            self.send_rst(env, tx);
            self.close(EndReason::Aborted, env);
            return;
        }
        if start == self.rcv_nxt {
            let had_ooo = !self.ooo.is_empty();
            self.rcv_nxt += buf.as_slice().len() as u64;
            self.deliver(buf, env);
            while let Some(next) = self.ooo.pop(self.rcv_nxt) {
                self.rcv_nxt += next.as_slice().len() as u64;
                self.deliver(next, env);
            }
            self.unacked_segs += segs.max(1);
            if had_ooo || self.unacked_segs >= 2 {
                self.ack_now = true;
            }
            if self.rcv_cap < env.config.recv_buffer_max {
                self.tune_window(env);
            }
        } else {
            env.count(|c| &c.tcp_ooo_segments);
            // It may stay a while, so not in a buffer much larger than it.
            let buf = env.compact(buf, self.copy_headroom);
            match self.ooo.insert(start, buf, env.config.ooo_segments_max) {
                OooInsert::Queued => {}
                OooInsert::Duplicate => env.count(|c| &c.tcp_dup_segments),
                OooInsert::Full => env.count(|c| &c.tcp_ooo_dropped),
            }
            self.ack_now = true;
        }
    }

    fn tune_window(&mut self, env: &Env) {
        let cap = self.rcv_cap as u64;
        let near_edge = self.rcv_adv.saturating_sub(self.rcv_nxt) < cap / 4;
        // A fast reader advances the advertised edge on every ACK. The
        // sender can still be window-limited a full RTT away. On active
        // opens also grow if we drain one window within two round trips.
        // This changes only the ceiling: rcv_window still applies the
        // shared budget, chunk limit and fair share before advertising it.
        if self.handshake_ms != 0 && self.sample_ms == 0 {
            self.sample_ms = env.now_ms;
        }
        if (!near_edge && self.handshake_ms == 0)
            || self.rcv_nxt - self.irs - 1 < self.sampled_at + cap
        {
            return;
        }
        let consumed = self.shared.consumed.load(SeqCst);
        if consumed < self.sampled_at + cap {
            return;
        }
        let rtt = self.round_trip_ms();
        if near_edge || env.now_ms.saturating_sub(self.sample_ms) <= 2 * rtt {
            self.rcv_cap = (self.rcv_cap * 2).min(env.config.recv_buffer_max);
        }
        self.sampled_at = consumed;
        self.sample_ms = env.now_ms;
    }

    fn round_trip_ms(&self) -> u64 {
        self.rtt
            .srtt
            .map_or(u64::from(self.handshake_ms), |d| d.as_millis() as u64)
    }

    /// Hands in-order data to the engine.
    fn deliver(&mut self, buf: Buf, env: &mut Env) {
        if self.shared.receiver_gone.load(SeqCst) {
            env.count(|c| &c.tcp_rx_discarded);
            return;
        }
        let Some(inbox) = &mut self.inbox else {
            return;
        };
        let buf = env.compact(buf, self.copy_headroom);
        let len = buf.as_slice().len();
        match inbox.push(buf) {
            Ok(()) => {
                self.pushed_chunks += 1;
                if self.shared.pushed(len, &env.global) {
                    env.global.rx_buffered.fetch_add(len as i64, SeqCst);
                }
                env.wake_recv(self);
            }
            Err(_) => env.count(|c| &c.tcp_rx_discarded),
        }
    }

    fn on_fin(&mut self, now: Instant, env: &mut Env) {
        self.rcv_nxt += 1;
        self.peer_fin = None;
        self.ack_now = true;
        self.shared.fin.store(true, SeqCst);
        // Dropping the sender ends the receive half after its data.
        self.inbox = None;
        match self.state {
            State::Established => self.state = State::CloseWait,
            State::FinWait1 => {
                if self.fin_queued && self.snd_una > self.data_end {
                    self.enter_time_wait(now, env);
                } else {
                    self.state = State::Closing;
                }
            }
            State::FinWait2 => self.enter_time_wait(now, env),
            _ => {}
        }
    }

    fn enter_time_wait(&mut self, now: Instant, env: &mut Env) {
        self.state = State::TimeWait;
        self.shared.send_closed.store(true, SeqCst);
        env.wake_send(self);
        self.rtx_at = None;
        self.linger_at = Some(now + env.config.time_wait);
    }

    /// Ends the connection. The table removes it after this pass.
    pub(crate) fn close(&mut self, reason: EndReason, env: &mut Env) {
        if self.state == State::Closed {
            return;
        }
        self.state = State::Closed;
        self.end_reason = reason;
        self.release(reason);
        let _ = env;
    }

    /// Tells the engine's side the connection is over.
    fn release(&mut self, reason: EndReason) {
        let shared = &*self.shared;
        if reason != EndReason::None {
            shared.set_end(reason);
        }
        if shared.phase.load(SeqCst) != PHASE_ESTABLISHED {
            shared.phase.store(PHASE_FAILED, SeqCst);
            shared.accept_waker.wake();
        }
        shared.send_closed.store(true, SeqCst);
        shared.send_waker.wake();
        self.inbox = None;
    }

    // ----- Timers -----

    fn rto(&self) -> Duration {
        let factor = 1u32 << self.backoff.min(16);
        self.rtt.rto.saturating_mul(factor).min(self.rtt.max)
    }

    fn keepalive_at(&self, env: &Env) -> Option<Instant> {
        let ka = env.config.keepalive?;
        let idle_states = matches!(
            self.state,
            State::Established | State::CloseWait | State::FinWait2
        );
        if !idle_states || self.snd_una < self.snd_nxt || self.rtx_at.is_some() {
            return None;
        }
        Some(self.last_rx + ka.idle + ka.interval * self.keepalive_probes)
    }

    /// The earliest time something must happen.
    pub(crate) fn next_deadline(&self, now: Instant, env: &Env) -> Option<Instant> {
        [
            self.rtx_at,
            self.delack_at,
            // An expired deferral is consumed by the next data pass.
            // Do not rearm it while that pass waits for device space.
            self.defer_at.filter(|at| *at > now),
            self.linger_at,
            self.keepalive_at(env),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// Runs the timers that are due.
    pub(crate) fn on_timer(&mut self, now: Instant, env: &mut Env, tx: &mut TxQueue) {
        if self.state == State::Closed {
            return;
        }
        if self.linger_at.is_some_and(|at| at <= now) {
            self.linger_at = None;
            match self.state {
                State::TimeWait | State::Dropped => return self.close(EndReason::None, env),
                State::Offered => {
                    // The engine never answered.
                    env.count(|c| &c.tcp_offer_timeouts);
                    self.send_rst(env, tx);
                    return self.close(EndReason::TimedOut, env);
                }
                State::FinWait2 => {
                    env.count(|c| &c.tcp_timeouts);
                    return self.close(EndReason::TimedOut, env);
                }
                _ => {}
            }
        }
        if self.delack_at.is_some_and(|at| at <= now) {
            self.delack_at = None;
            self.ack_now = true;
        }
        if self.rtx_at.is_some_and(|at| at <= now) {
            self.rtx_at = None;
            if self.persist {
                self.on_persist(now, env, tx);
            } else {
                self.on_rto(now, env, tx);
            }
            if self.state == State::Closed {
                return;
            }
        }
        if let Some(at) = self.keepalive_at(env)
            && at <= now
        {
            let ka = env.config.keepalive.expect("keepalive enabled");
            if self.keepalive_probes >= ka.probes {
                env.count(|c| &c.tcp_timeouts);
                self.send_rst(env, tx);
                return self.close(EndReason::TimedOut, env);
            }
            self.keepalive_probes += 1;
            env.count(|c| &c.tcp_keepalive_probes);
            self.send_probe(now, env, tx);
        }
    }

    fn on_rto(&mut self, now: Instant, env: &mut Env, tx: &mut TxQueue) {
        if self.snd_una >= self.snd_nxt {
            return;
        }
        let handshake = matches!(self.state, State::SynSent | State::SynReceived);
        let limit = if handshake {
            env.config.max_syn_retransmits
        } else {
            env.config.max_retransmits
        };
        self.retries += 1;
        if self.retries > limit {
            env.count(|c| &c.tcp_timeouts);
            if self.state == State::SynSent {
                env.count(|c| &c.tcp_connect_failures);
            }
            if !handshake {
                self.send_rst(env, tx);
            }
            return self.close(EndReason::TimedOut, env);
        }
        env.count(|c| &c.tcp_rto_timeouts);
        let flight = (self.snd_nxt - self.snd_una) as usize;
        if !self.state_before_established() {
            self.cc.on_timeout(flight);
        }
        // Everything not selectively acknowledged is lost. The receiver may
        // have discarded what it selectively acknowledged (RFC 2018 section
        // 8), so a second timeout in a row forgets it and starts over from
        // the first byte (RFC 6675 section 5.1 allows keeping it with such
        // a fallback; Linux keeps it too). Resending it all after every
        // timeout floods a lossy path that already dropped part of a large
        // window.
        if self.backoff > 0 {
            self.sacked.clear();
        }
        self.rtx.clear();
        self.lost.clear();
        for (start, end) in self.sacked.gaps(self.snd_una, self.snd_nxt) {
            self.lost.insert(start, end);
        }
        self.recovery = None;
        self.rto_recover = Some(self.snd_nxt);
        self.dupacks = 0;
        self.rtt.timed = None;
        self.backoff += 1;
        self.rtx_at = Some(now + self.rto());
    }

    fn on_persist(&mut self, now: Instant, env: &mut Env, tx: &mut TxQueue) {
        self.persist = false;
        if self.snd_wnd > 0 || !self.has_unsent() {
            return;
        }
        self.retries += 1;
        if self.retries > env.config.max_retransmits {
            env.count(|c| &c.tcp_timeouts);
            self.send_rst(env, tx);
            return self.close(EndReason::TimedOut, env);
        }
        env.count(|c| &c.tcp_window_probes);
        self.send_probe(now, env, tx);
        self.backoff += 1;
        self.rtx_at = Some(now + self.rto());
        self.persist = true;
    }

    fn has_unsent(&self) -> bool {
        self.snd_nxt < self.data_end || (self.fin_queued && self.snd_nxt == self.data_end)
    }

    // ----- Output -----

    /// Bytes in flight for congestion control (RFC 6675 "pipe").
    fn pipe(&self) -> u64 {
        let outstanding = self.snd_nxt - self.snd_una;
        let mut out = outstanding
            .saturating_sub(self.sacked.bytes())
            .saturating_sub(self.lost.bytes());
        if !self.neg.sack && self.recovery.is_some() {
            // Each duplicate acknowledgment means a segment left the network.
            out = out.saturating_sub(u64::from(self.dupacks) * self.neg.snd_mss as u64);
        }
        out
    }

    /// Bytes queued towards the engine and in the out-of-order queue.
    fn buffered(&self) -> usize {
        self.shared.inbox_bytes() + self.ooo.bytes()
    }

    /// The receive window to advertise now, before scaling.
    fn rcv_window(&mut self, env: &mut Env) -> u64 {
        let mut cap = self.rcv_cap;
        if !self.neg.scale {
            cap = cap.min(0xffff);
        }
        // Shared among the connections receiving now, so what the
        // application may send ahead stays within the budget.
        let receiving = env.receivers.count(env.now_ms).max(1);
        cap = cap.min((env.global.rx_limit / receiving).max(4 * self.neg.rcv_mss));
        let global = &env.global;
        if let Some(share) = super::halves::fair_share(
            global.rx_limit,
            global.rx_buffered() as i64,
            &global.rx_busy,
            self.shared.inbox_bytes() > 0,
            4 * self.neg.rcv_mss,
        ) && share < cap
        {
            cap = share;
            if !self.pressure_listed {
                self.pressure_listed = true;
                env.pressure_limited(self.id);
            }
        }
        self.wnd_cap = cap;
        let mut wnd = cap.saturating_sub(self.buffered());
        let used = self
            .pushed_chunks
            .saturating_sub(self.shared.consumed_chunks.load(SeqCst));
        let free = env
            .config
            .recv_chunks_max
            .saturating_sub(used as usize + self.ooo.len());
        wnd = wnd.min(free.saturating_mul(self.neg.rcv_mss));
        // Receiver-side silly window avoidance (RFC 9293 section 3.8.6.2.2).
        if wnd < (cap / 2).min(self.neg.rcv_mss) {
            wnd = 0;
        }
        wnd as u64
    }

    /// Computes the window field and advances the advertised edge.
    fn window_field(&mut self, syn: bool, env: &mut Env) -> u16 {
        let wnd = self.rcv_window(env);
        let promised = self.rcv_adv.saturating_sub(self.rcv_nxt);
        let shift = if syn { 0 } else { self.neg.rcv_shift };
        // Rounding up on every sub-unit ACK would grow the window even
        // with a stalled reader. Round down on the wire but still accept
        // everything covered by earlier advertisements (RFC 7323 §2.4).
        let field = (wnd.max(promised) >> shift).min(0xffff);
        self.rcv_adv = self.rcv_adv.max(self.rcv_nxt + (field << shift));
        self.arm_window_notify(env);
        field as u16
    }

    /// Asks the receive half to report back once the engine has read enough
    /// to reopen a window that is less than half open.
    fn arm_window_notify(&mut self, env: &mut Env) {
        if self.inbox.is_none() || self.shared.receiver_gone.load(SeqCst) {
            return;
        }
        let open = self.rcv_adv.saturating_sub(self.rcv_nxt) as usize;
        // The buffer the window is computed from now: with a shared budget,
        // less than the connection's own. Measured against its own, the
        // engine might never read enough to reach the mark, and the
        // application would wait for a window update that never comes.
        let cap = self.wnd_cap;
        if open >= cap / 2 {
            return;
        }
        let consumed = self.shared.consumed.load(SeqCst);
        let at = consumed + (cap / 4).max(self.neg.rcv_mss) as u64;
        self.shared.notify_at.store(at, SeqCst);
        // The engine may have read past it already.
        if self.shared.consumed.load(SeqCst) >= at
            && self.shared.notify_at.swap(u64::MAX, SeqCst) != u64::MAX
        {
            self.window_check = true;
            env.mark_dirty(self);
        }
    }

    /// Sends what is due: the SYN-ACK, retransmissions, new data, FIN and
    /// acknowledgments. Returns true if more could be sent with more budget.
    pub(crate) fn output(
        &mut self,
        now: Instant,
        env: &mut Env,
        tx: &mut TxQueue,
        budget: &mut usize,
        allow_data: bool,
    ) -> bool {
        match self.state {
            State::Offered | State::Dropped | State::Closed => return false,
            State::SynSent | State::SynReceived => {
                let due = self.snd_nxt == self.iss || self.lost.contains(self.iss);
                if due && (!allow_data || *budget == 0) {
                    return true;
                }
                if due {
                    *budget -= 1;
                    if self.snd_nxt > self.iss {
                        env.count(|c| &c.tcp_retransmits);
                    }
                    self.lost.remove(self.iss, self.iss + 1);
                    self.snd_nxt = self.snd_nxt.max(self.iss + 1);
                    if self.state == State::SynSent {
                        self.sample_ms = env.now_ms;
                    }
                    self.emit(self.iss, self.iss + 1, now, env, tx);
                    if self.rtx_at.is_none() {
                        self.rtx_at = Some(now + self.rto());
                    }
                }
                return false;
            }
            _ => {}
        }
        // After the peer's FIN nothing more arrives, so a window update
        // would only be a stray segment (possibly after the peer forgot the
        // connection, drawing a reset).
        let receiving = matches!(
            self.state,
            State::Established | State::FinWait1 | State::FinWait2
        );
        if std::mem::take(&mut self.window_check) && receiving {
            let wnd = self.rcv_window(env);
            let edge = self.rcv_nxt + wnd;
            let threshold = ((self.rcv_cap / 2).min(self.neg.rcv_mss)) as u64;
            if edge >= self.rcv_adv + threshold.max(1) {
                env.count(|c| &c.tcp_window_updates);
                self.ack_now = true;
            } else {
                self.arm_window_notify(env);
            }
        }
        let mut sent_any = false;
        let mut more = !allow_data && (self.has_unsent() || !self.lost.is_empty());
        if allow_data {
            let cwnd = self.cc.window() as u64;
            let mss = self.data_mss() as u64;
            // Retransmissions first.
            while let Some((start, end)) = self.lost.first() {
                if *budget == 0 {
                    more = true;
                    break;
                }
                // The first retransmission of a recovery goes at once (RFC
                // 6675 section 5, step 4); everything else, including the
                // go-back after a timeout, waits for the pipe.
                let first_of_recovery = self.recovery.is_some() && self.rtx.is_empty();
                if self.pipe() >= cwnd && !first_of_recovery {
                    break;
                }
                let seg_end = self.segment_end(start, end, env);
                self.lost.remove(start, seg_end);
                if self.recovery.is_some() {
                    self.rtx.insert(start, seg_end);
                    self.snd_nxt_at_rtx = self.snd_nxt;
                }
                if self.rtt.timed.is_some_and(|(e, _)| start < e) {
                    self.rtt.timed = None;
                }
                env.count(|c| &c.tcp_retransmits);
                self.emit(start, seg_end, now, env, tx);
                *budget -= 1;
                sent_any = true;
                if self.rtx_at.is_none() || self.persist {
                    self.rtx_at = Some(now + self.rto());
                    self.persist = false;
                }
            }
            // New data. Retransmissions and control packets never wait for pacing.
            let burst_end = if self.handshake_ms != 0 && self.has_unsent() {
                self.burst_end(cwnd, mss, env)
            } else {
                u64::MAX
            };
            loop {
                if !self.has_unsent() {
                    break;
                }
                if *budget == 0 {
                    more = true;
                    break;
                }
                let pipe = self.pipe();
                if pipe >= cwnd {
                    break;
                }
                let wnd_end = self.snd_una + self.snd_wnd;
                let fin_only = self.snd_nxt == self.data_end;
                let data_limit = self.data_end.min(wnd_end);
                if !fin_only && data_limit <= self.snd_nxt {
                    break;
                }
                if !fin_only && self.snd_nxt >= burst_end && self.snd_una < self.snd_nxt {
                    if self.defer_at.is_none_or(|at| at <= now) {
                        self.defer_at = Some(now + Duration::from_millis(1));
                    }
                    break;
                }
                let mut end = if fin_only {
                    self.snd_nxt + 1
                } else {
                    // A single GSO segment can span an entire burst.
                    let allowance = (cwnd - pipe)
                        .min(burst_end.saturating_sub(self.snd_nxt))
                        .max(mss);
                    let mut end = self.segment_end(self.snd_nxt, data_limit, env);
                    if end - self.snd_nxt > allowance {
                        end = self.snd_nxt + (allowance / mss).max(1) * mss;
                    }
                    end
                };
                if !fin_only && self.defer(end, now, env) {
                    break;
                }
                if !fin_only {
                    let len = end - self.snd_nxt;
                    // Sender-side silly window avoidance: wait for a full
                    // segment unless this is the end of the data or
                    // nothing is in flight.
                    if len < mss
                        && end < self.data_end
                        && self.snd_una < self.snd_nxt
                        && end == wnd_end
                    {
                        break;
                    }
                    // The FIN rides on the last data segment.
                    if self.fin_queued && end == self.data_end {
                        end += 1;
                    }
                }
                if self.rtt.timed.is_none() {
                    self.rtt.timed = Some((end, now));
                }
                let start = self.snd_nxt;
                self.snd_nxt = end;
                if self.fin_queued && end > self.data_end {
                    self.fin_sent();
                }
                self.emit(start, end, now, env, tx);
                *budget -= 1;
                sent_any = true;
                if self.rtx_at.is_none() || self.persist {
                    self.rtx_at = Some(now + self.rto());
                    self.persist = false;
                }
            }
            // Zero window with data waiting and nothing in flight: probe.
            if self.has_unsent()
                && self.snd_una == self.snd_nxt
                && self.snd_wnd == 0
                && self.rtx_at.is_none()
            {
                self.persist = true;
                self.rtx_at = Some(now + self.rto());
            }
        }
        if !sent_any {
            if self.ack_now {
                self.emit_ack(now, env, tx);
            } else if self.unacked_segs > 0 && self.delack_at.is_none() {
                if env.config.delayed_ack.is_zero() {
                    self.emit_ack(now, env, tx);
                } else {
                    self.delack_at = Some(now + env.config.delayed_ack);
                }
            }
        }
        more
    }

    /// Compressed ACKs can release a whole flight into a datagram queue at
    /// once. Spread new data over half an RTT, leaving room for slow start
    /// and timer jitter. Keep at least four segments per tick so small
    /// windows can make progress without a timer per packet.
    fn burst_end(&mut self, cwnd: u64, mss: u64, env: &Env) -> u64 {
        let rtt = self.round_trip_ms();
        if rtt < 10 {
            return u64::MAX;
        }
        if self.burst_ms != env.now_ms {
            self.burst_ms = env.now_ms;
            self.burst_start = self.snd_nxt;
        }
        // The available data already reflects this flow's share of the
        // send budget. Do not pace every flow as if it owned the buffer.
        let flight = cwnd.min(self.snd_wnd).min(self.data_end - self.snd_una);
        self.burst_start + (2 * flight / rtt).max(4 * mss)
    }

    fn fin_sent(&mut self) {
        match self.state {
            State::Established => self.state = State::FinWait1,
            State::CloseWait => self.state = State::LastAck,
            _ => {}
        }
    }

    /// Where a segment starting at `start` ends, at most `limit`: one chunk
    /// of the send buffer, one MSS or one super-segment.
    fn segment_end(&self, start: u64, limit: u64, env: &Env) -> u64 {
        if start == self.iss {
            return self.iss + 1;
        }
        if start >= self.data_end {
            return start + 1;
        }
        let i = self
            .sndbuf
            .partition_point(|(s, b)| s + b.len() as u64 <= start);
        // A segment's payload spans at most `TAIL_PARTS` chunks.
        let last = (i + TAIL_PARTS - 1).min(self.sndbuf.len() - 1);
        let (s, b) = &self.sndbuf[last];
        let chunks_end = s + b.len() as u64;
        let mss = self.data_mss();
        let max = env.segment_max(self.key.remote.is_ipv6(), self.header_len(false), mss) as u64;
        limit.min(chunks_end).min(start + max)
    }

    /// Whether to hold back the segment ending at `end` for more data from
    /// the engine, as Linux defers TSO segments. Only a segment that would
    /// empty the send buffer while shorter than a super-segment waits, and
    /// only while at least two full segments are in flight: their
    /// acknowledgment comes without the receiver's delayed-ACK timer, so
    /// waiting cannot stall. It waits half the round trip, at most
    /// [`DEFER_MAX`]. Small exchanges (nothing in flight) never wait.
    fn defer(&mut self, end: u64, now: Instant, env: &Env) -> bool {
        let mss = self.data_mss() as u64;
        let full = env.segment_max(
            self.key.remote.is_ipv6(),
            self.header_len(false),
            mss as usize,
        ) as u64;
        let waits = full > mss
            && end == self.data_end
            && !self.fin_queued
            && end - self.snd_nxt < full
            && self.snd_nxt - self.snd_una >= 2 * mss;
        if !waits {
            self.defer_at = None;
            return false;
        }
        let limit = (self.rtt.srtt.unwrap_or_default() / 2).min(DEFER_MAX);
        let at = *self.defer_at.get_or_insert(now + limit);
        if now < at {
            return true;
        }
        self.defer_at = None;
        false
    }

    /// Payload bytes per data segment now: the MSS less the SACK blocks the
    /// segment will carry (RFC 9293 section 3.7.1: options count against
    /// the MSS; timestamps are already accounted for in `snd_mss`).
    fn data_mss(&self) -> usize {
        let ranges = if self.neg.sack {
            self.ooo.range_count()
        } else {
            0
        };
        let fixed = if self.ts.is_some() { TS_LEN } else { 0 };
        let room = TcpOptions::MAX_LEN - fixed;
        let blocks = if room < 12 {
            0
        } else {
            ranges.min((room - 4) / 8)
        };
        let sack = if blocks > 0 { 4 + 8 * blocks } else { 0 };
        self.neg.snd_mss.saturating_sub(sack).max(64)
    }

    fn header_len(&self, syn: bool) -> usize {
        self.options(syn, &[]).len() + 20
    }

    fn options<'a>(&self, syn: bool, sack: &'a [(u32, u32)]) -> TcpOptions<'a> {
        let mut options = TcpOptions::default();
        if syn {
            options.mss = Some(self.neg.rcv_mss as u16);
            options.sack_permitted = self.neg.sack;
            if self.neg.scale {
                options.window_scale = Some(self.neg.rcv_shift);
            }
        }
        if self.ts.is_some() {
            options.timestamps = Some((0, 0));
        }
        options.sack = sack;
        options
    }

    /// Emits the segment covering `[start, end)` of the sequence space.
    fn emit(&mut self, start: u64, end: u64, now: Instant, env: &mut Env, tx: &mut TxQueue) {
        let syn = start == self.iss;
        let fin = self.fin_queued && end > self.data_end && start <= self.data_end;
        let data_start = start.max(self.iss + 1);
        let data_end = end.min(self.data_end);
        // The payload's parts: the send buffer's chunks it overlaps, at
        // most `TAIL_PARTS` (see `segment_end`).
        let mut payload = Vec::new();
        if data_end > data_start {
            let first = self
                .sndbuf
                .partition_point(|(s, b)| s + b.len() as u64 <= data_start);
            for (s, b) in self.sndbuf.range(first..) {
                if *s >= data_end {
                    break;
                }
                let from = data_start.saturating_sub(*s) as usize;
                let to = ((data_end - s) as usize).min(b.len());
                payload.push(b.slice(from..to));
            }
        }
        let mut flags = TcpFlags::ACK;
        if syn {
            flags = flags | TcpFlags::SYN;
        }
        if fin {
            flags = flags | TcpFlags::FIN;
        }
        if !payload.is_empty() && data_end == self.data_end {
            flags = flags | TcpFlags::PSH;
        }
        let tag = TxTag {
            conn: self.id,
            start,
            end,
        };
        self.emit_segment(seq::wire(start), flags, payload, Some(tag), now, env, tx);
    }

    fn emit_ack(&mut self, now: Instant, env: &mut Env, tx: &mut TxQueue) {
        self.emit_segment(
            seq::wire(self.snd_nxt),
            TcpFlags::ACK,
            Vec::new(),
            None,
            now,
            env,
            tx,
        );
    }

    /// A keepalive or window probe: an acknowledgment for an old sequence
    /// number, which the application must answer.
    fn send_probe(&mut self, now: Instant, env: &mut Env, tx: &mut TxQueue) {
        let seq = seq::wire(self.snd_una.wrapping_sub(1));
        self.emit_segment(seq, TcpFlags::ACK, Vec::new(), None, now, env, tx);
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_segment(
        &mut self,
        seq_wire: u32,
        flags: TcpFlags,
        payload: Vec<SharedBuf>,
        tag: Option<TxTag>,
        now: Instant,
        env: &mut Env,
        tx: &mut TxQueue,
    ) {
        let syn = flags.contains(TcpFlags::SYN);
        let window = self.window_field(syn, env);
        let mut sack = Vec::new();
        if self.neg.sack && !syn && !self.ooo.is_empty() {
            let mut ranges = Vec::new();
            self.ooo.sack_ranges(&mut ranges);
            sack.extend(ranges.iter().map(|&(s, e)| (seq::wire(s), seq::wire(e))));
        }
        let mut options = self.options(syn, &sack);
        if let Some(ts) = &self.ts {
            options.timestamps = Some((env.ts_now(now).wrapping_add(ts.offset), ts.recent));
        }
        // Until the peer's SYN arrives there is nothing to acknowledge.
        let (flags, ack) = if self.state == State::SynSent {
            (TcpFlags(flags.0 & !TcpFlags::ACK.0), 0)
        } else {
            (flags, seq::wire(self.rcv_nxt))
        };
        let repr = TcpRepr {
            src_port: self.key.local.port(),
            dst_port: self.key.remote.port(),
            seq: seq_wire,
            ack,
            flags,
            window,
            urgent: 0,
            options,
        };
        let mss = self.data_mss();
        if let Some(packet) = env.build(&self.key, &repr, payload, mss) {
            tx.push(packet, tag);
        }
        self.last_ack_sent = self.rcv_nxt;
        self.ack_now = false;
        self.unacked_segs = 0;
        self.delack_at = None;
    }

    /// A reset for this connection.
    fn send_rst(&mut self, env: &mut Env, tx: &mut TxQueue) {
        env.count(|c| &c.tcp_rst_sent);
        let (seq, flags) = if self.state == State::Offered {
            (0, TcpFlags::RST | TcpFlags::ACK)
        } else {
            (seq::wire(self.snd_nxt), TcpFlags::RST | TcpFlags::ACK)
        };
        let repr = TcpRepr {
            src_port: self.key.local.port(),
            dst_port: self.key.remote.port(),
            seq,
            ack: seq::wire(self.rcv_nxt),
            flags,
            window: 0,
            urgent: 0,
            options: TcpOptions::default(),
        };
        if let Some(packet) = env.build(&self.key, &repr, Vec::new(), self.neg.snd_mss) {
            tx.push(packet, None);
        }
    }

    /// A reset answering an unacceptable segment (RFC 9293: `<SEQ=SEG.ACK>`).
    fn send_rst_for(&mut self, seg: &SegInfo, env: &mut Env, tx: &mut TxQueue) {
        env.count(|c| &c.tcp_rst_sent);
        let repr = TcpRepr {
            src_port: self.key.local.port(),
            dst_port: self.key.remote.port(),
            seq: seg.ack,
            ack: 0,
            flags: TcpFlags::RST,
            window: 0,
            urgent: 0,
            options: TcpOptions::default(),
        };
        if let Some(packet) = env.build(&self.key, &repr, Vec::new(), self.neg.snd_mss) {
            tx.push(packet, None);
        }
    }

    /// The device refused a packet covering `[start, end)`: mark it lost so
    /// it is sent again as soon as the device takes packets, and treat it as
    /// a congestion signal.
    pub(crate) fn local_loss(&mut self, start: u64, end: u64, env: &mut Env) {
        if self.state == State::Closed {
            return;
        }
        let (start, end) = (start.max(self.snd_una), end.min(self.snd_nxt));
        if start >= end {
            return;
        }
        env.count(|c| &c.tcp_local_losses);
        for (s, e) in self.sacked.gaps(start, end) {
            self.lost.insert(s, e);
        }
        self.rtx.remove(start, end);
        if self.rtt.timed.is_some_and(|(e, _)| start < e) {
            self.rtt.timed = None;
        }
        if self.recovery.is_none() && !self.state_before_established() {
            let flight = (self.snd_nxt - self.snd_una) as usize;
            self.recovery = Some(self.snd_nxt);
            self.cc.on_congestion(flight);
        }
    }

    /// An ICMP error about the segment with sequence number `seq_wire`.
    /// Ends the connection if it is still opening and the segment is its
    /// SYN; returns whether it did.
    pub(crate) fn icmp_error(&mut self, seq_wire: u32, refused: bool, env: &mut Env) -> bool {
        // Only a SYN this side sent can be the invoking segment (RFC 5927
        // section 4.1): anything else may be forged.
        if self.state != State::SynSent || seq_wire != seq::wire(self.iss) {
            return false;
        }
        env.count(|c| &c.tcp_connect_failures);
        let reason = if refused {
            EndReason::Refused
        } else {
            EndReason::Unreachable
        };
        self.close(reason, env);
        true
    }

    /// Before the table forgets the connection: make sure the engine's side
    /// sees its end.
    pub(crate) fn finish(&mut self, global: &super::halves::TcpGlobal) {
        if self.state != State::Closed {
            self.state = State::Closed;
            self.end_reason = EndReason::Aborted;
            self.release(EndReason::Aborted);
        }
        self.shared.finish_send(global);
    }
}
