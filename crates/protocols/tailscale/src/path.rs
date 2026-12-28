//! Path selection for one peer, without I/O: which direct UDP addresses to
//! try, when to ping them, and whether WireGuard packets go over UDP, DERP
//! or both.
//!
//! Follows the endpoint logic of Go's `magicsock`. A peer's candidate
//! addresses come from the network map, from its call-me-maybe messages and
//! from the sources of pings it sends. While packets flow to the peer, every
//! candidate is pinged (at most once per [`PING_INTERVAL`]) and the peer is
//! asked over DERP to ping back (call-me-maybe), which opens both NATs. The
//! pong with the best score becomes the best address; a pong from it trusts
//! it for [`TRUST_UDP`]. While trusted, packets go only over UDP; once the
//! trust lapses they go over both UDP and DERP until a pong comes back, so a
//! path that dies falls back to DERP without a gap. A heartbeat pings the
//! best address every [`HEARTBEAT`] while the session is active, and a full
//! round of pings runs again when there is no trusted path or, every
//! [`UPGRADE_INTERVAL`], when the best path is slower than
//! [`GOOD_ENOUGH_LATENCY`].
//!
//! A WireGuard-only peer (no disco, no DERP) is reached at one of its
//! endpoints: the one it last sent from, otherwise the first.
use crate::disco::TxId;
use rivulet_tls::crypto::random;
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    time::{Duration, Instant},
};

/// How long a session counts as active after the last packet sent; Go's
/// `sessionActiveTimeout`.
pub(crate) const SESSION_ACTIVE: Duration = Duration::from_secs(45);
/// How often to look for a better direct path when one works; Go's
/// `upgradeUDPDirectInterval`.
pub(crate) const UPGRADE_INTERVAL: Duration = Duration::from_secs(60);
/// How often the best address is pinged while active; Go's
/// `heartbeatInterval`.
pub(crate) const HEARTBEAT: Duration = Duration::from_secs(3);
/// How long a pong makes an address the only path; Go's
/// `trustUDPAddrDuration`.
pub(crate) const TRUST_UDP: Duration = Duration::from_millis(6500);
/// Latency at or below which no better path is looked for; Go's
/// `goodEnoughLatency`.
pub(crate) const GOOD_ENOUGH_LATENCY: Duration = Duration::from_millis(5);
/// The least time between two pings to one address; Go's
/// `discoPingInterval`.
pub(crate) const PING_INTERVAL: Duration = Duration::from_secs(5);
/// How long to wait for a pong; Go's `pingTimeoutDuration`.
pub(crate) const PING_TIMEOUT: Duration = Duration::from_secs(5);
/// The least time between two call-me-maybes to one peer. Longer than Go,
/// which sends one with every round of pings (every 5 s while the path is
/// not trusted): each one makes the peer ping every address at once, which
/// restarts its own 5 s between rounds, so a peer's own round, the one that
/// sends us its endpoints, only comes when it happens to send in the gap.
/// When its NAT gave it a new port that the control server does not pass
/// on, that call-me-maybe is the only way to learn the port. With 8 s, one
/// of its 3 s heartbeats always falls in the gap.
pub(crate) const CALL_ME_MAYBE_INTERVAL: Duration =
    Duration::from_secs(PING_INTERVAL.as_secs() + HEARTBEAT.as_secs());
/// How long a WireGuard-only peer's address is trusted after it sent from
/// there.
const WIREGUARD_ONLY_TRUST: Duration = Duration::from_secs(5);
/// Candidates beyond this many get pruned, as in Go; a peer names no more at
/// once, and twice as many are kept at most.
const MAX_CANDIDATES: usize = 100;

/// What the caller should send for the path layer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    /// A disco ping over UDP.
    Ping {
        /// The address to ping.
        to: SocketAddr,
        /// The ping's transaction.
        tx: TxId,
    },
    /// A call-me-maybe with this node's endpoints, over DERP.
    CallMeMaybe,
}

/// Where a WireGuard packet for the peer goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Route {
    /// Over UDP to this address.
    pub(crate) udp: Option<SocketAddr>,
    /// Over DERP as well (or only).
    pub(crate) derp: bool,
}

#[derive(Debug, Default)]
struct Candidate {
    /// Whether the network map lists the address.
    in_netmap: bool,
    /// When the peer last named the address in a call-me-maybe.
    call_me_maybe: Option<Instant>,
    /// When the peer last pinged from the address (only for addresses
    /// learned that way).
    got_ping: Option<Instant>,
    /// The transaction of that ping, to tell retransmissions apart.
    got_ping_tx: Option<TxId>,
    /// When this side last pinged the address.
    last_ping: Option<Instant>,
    /// The latency of the last pong.
    latency: Option<Duration>,
}

impl Candidate {
    /// Whether the address is no longer worth keeping, as Go's
    /// `shouldDeleteLocked` decides.
    fn stale(&self, now: Instant) -> bool {
        if self.call_me_maybe.is_some() {
            return false;
        }
        match self.got_ping {
            None => !self.in_netmap,
            Some(at) => now.duration_since(at) > SESSION_ACTIVE,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Best {
    addr: SocketAddr,
    latency: Duration,
}

#[derive(Debug)]
struct SentPing {
    to: SocketAddr,
    at: Instant,
}

/// How packets reach one peer.
#[derive(Debug, Default)]
pub(crate) struct PeerPath {
    wireguard_only: bool,
    /// Whether the peer has a DERP home to fall back to.
    has_derp: bool,
    /// Whether the peer speaks disco (has a disco key).
    has_disco: bool,
    candidates: HashMap<SocketAddr, Candidate>,
    best: Option<Best>,
    trust_until: Option<Instant>,
    last_full_ping: Option<Instant>,
    last_call_me_maybe: Option<Instant>,
    /// The last WireGuard packet sent to the peer.
    last_send: Option<Instant>,
    next_heartbeat: Option<Instant>,
    sent: HashMap<TxId, SentPing>,
}

fn new_tx() -> TxId {
    let mut tx = [0; 12];
    random(&mut tx);
    tx
}

/// Whether `a` is a better path than `b`, as Go's `betterAddr` scores them:
/// up to 100 points for being faster, plus points for loopback (50),
/// link-local (30) and private (20) addresses and for IPv6 (10).
pub(crate) fn better(a: (SocketAddr, Duration), b: Option<(SocketAddr, Duration)>) -> bool {
    let Some(b) = b else {
        return true;
    };
    if a.0 == b.0 {
        return false;
    }
    let (mut a_points, mut b_points) = (0i64, 0i64);
    let (al, bl) = (a.1.as_nanos() as i64, b.1.as_nanos() as i64);
    if al > bl && al > 0 {
        b_points = 100 - (bl * 100) / al;
    } else if bl > 0 {
        a_points = 100 - (al * 100) / bl;
    }
    let bonus = |ip: IpAddr| -> i64 {
        let kind = if ip.is_loopback() {
            50
        } else if is_link_local(ip) {
            30
        } else if is_private(ip) {
            20
        } else {
            0
        };
        kind + if ip.is_ipv6() { 10 } else { 0 }
    };
    a_points += bonus(a.0.ip());
    b_points += bonus(b.0.ip());
    if a_points <= 1 && b_points == 0 {
        return false;
    }
    a_points > b_points
}

fn is_link_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_link_local(),
        IpAddr::V6(v6) => v6.is_unicast_link_local(),
    }
}

/// RFC 1918 and RFC 4193 addresses, as Go's `netip.Addr.IsPrivate`.
fn is_private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private(),
        IpAddr::V6(v6) => v6.is_unique_local(),
    }
}

impl PeerPath {
    /// A path for a peer, as the network map describes it.
    pub(crate) fn new(wireguard_only: bool) -> Self {
        Self {
            wireguard_only,
            ..Self::default()
        }
    }

    /// Takes the peer's facts from a new network map: whether it has a DERP
    /// home and a disco key, and its endpoints. A changed disco key resets
    /// the path (the peer restarted).
    pub(crate) fn update(
        &mut self,
        has_derp: bool,
        has_disco: bool,
        disco_changed: bool,
        endpoints: &[SocketAddr],
        now: Instant,
    ) {
        self.has_derp = has_derp;
        self.has_disco = has_disco;
        if disco_changed {
            self.reset();
        }
        for candidate in self.candidates.values_mut() {
            candidate.in_netmap = false;
        }
        for addr in endpoints {
            self.candidates.entry(*addr).or_default().in_netmap = true;
        }
        self.prune(now);
    }

    /// The peer's disco key changed outside the network map (over TSMP):
    /// as [`PeerPath::update`] with `disco_changed`, keeping the
    /// candidates.
    pub(crate) fn disco_changed(&mut self, has_disco: bool) {
        self.has_disco = has_disco;
        self.reset();
    }

    /// Forgets what was learned about the peer's paths, keeping its
    /// candidates; for a restarted peer.
    fn reset(&mut self) {
        self.last_send = None;
        self.last_full_ping = None;
        self.last_call_me_maybe = None;
        self.next_heartbeat = None;
        self.clear_best();
        for candidate in self.candidates.values_mut() {
            candidate.last_ping = None;
        }
        self.sent.clear();
    }

    fn clear_best(&mut self) {
        self.best = None;
        self.trust_until = None;
    }

    fn prune(&mut self, now: Instant) {
        let stale: Vec<SocketAddr> = self
            .candidates
            .iter()
            .filter(|(_, c)| c.stale(now))
            .map(|(addr, _)| *addr)
            .collect();
        for addr in stale {
            self.remove(addr);
        }
    }

    fn remove(&mut self, addr: SocketAddr) {
        self.candidates.remove(&addr);
        if self.best.is_some_and(|b| b.addr == addr) {
            self.clear_best();
        }
    }

    /// The trusted direct address, if packets go only over UDP now.
    pub(crate) fn direct(&self, now: Instant) -> Option<SocketAddr> {
        let best = self.best?;
        self.trust_until
            .is_some_and(|t| now <= t)
            .then_some(best.addr)
    }

    /// Whether packets went to the peer within [`SESSION_ACTIVE`].
    pub(crate) fn active(&self, now: Instant) -> bool {
        self.last_send
            .is_some_and(|at| now.duration_since(at) <= SESSION_ACTIVE)
    }

    /// The best address and its latency, trusted or not.
    pub(crate) fn best(&self) -> Option<(SocketAddr, Duration)> {
        self.best.map(|b| (b.addr, b.latency))
    }

    /// Where a WireGuard packet sent now goes, and the pings to send with
    /// it. Go's `endpoint.send`.
    pub(crate) fn on_send(&mut self, now: Instant, out: &mut Vec<Action>) -> Route {
        self.last_send = Some(now);
        if self.next_heartbeat.is_none() {
            self.next_heartbeat = Some(now + HEARTBEAT);
        }
        if let Some(addr) = self.direct(now) {
            return Route {
                udp: Some(addr),
                derp: false,
            };
        }
        if self.wireguard_only {
            return Route {
                udp: self.wireguard_only_addr(now),
                derp: false,
            };
        }
        if self.has_disco {
            self.full_ping(now, true, out);
        }
        Route {
            udp: self.best.map(|b| b.addr),
            derp: self.has_derp,
        }
    }

    /// A WireGuard-only peer's address: the trusted one, else the first
    /// candidate (IPv4 first). Trusted briefly, so traffic does not hop.
    fn wireguard_only_addr(&mut self, now: Instant) -> Option<SocketAddr> {
        let mut addrs: Vec<SocketAddr> = self.candidates.keys().copied().collect();
        addrs.sort_by_key(|a| (a.is_ipv6(), *a));
        let addr = self
            .best
            .map(|b| b.addr)
            .or_else(|| addrs.first().copied())?;
        self.best = Some(Best {
            addr,
            latency: Duration::ZERO,
        });
        self.trust_until = Some(now + Duration::from_secs(1));
        Some(addr)
    }

    /// A WireGuard packet arrived from `from`; for a WireGuard-only peer
    /// that address becomes the path. Go's `noteRecvActivity`.
    pub(crate) fn on_receive(&mut self, from: SocketAddr, now: Instant) {
        if self.wireguard_only {
            self.best = Some(Best {
                addr: from,
                latency: Duration::ZERO,
            });
            self.trust_until = Some(now + WIREGUARD_ONLY_TRUST);
        }
    }

    /// Pings every candidate not pinged within [`PING_INTERVAL`] and, when
    /// any was and `call_me_maybe` is set, asks the peer to ping back (at
    /// most every [`CALL_ME_MAYBE_INTERVAL`]). Go's `sendDiscoPingsLocked`.
    fn full_ping(&mut self, now: Instant, call_me_maybe: bool, out: &mut Vec<Action>) {
        self.last_full_ping = Some(now);
        self.prune(now);
        // Pings are added here; old ones go here too, not only on a tick,
        // since an idle peer is not ticked.
        self.forget_old_pings(now);
        let mut sent_any = false;
        let mut addrs: Vec<SocketAddr> = self.candidates.keys().copied().collect();
        addrs.sort();
        for addr in addrs {
            let candidate = &self.candidates[&addr];
            if candidate
                .last_ping
                .is_some_and(|at| now.duration_since(at) < PING_INTERVAL)
            {
                continue;
            }
            sent_any = true;
            self.ping(addr, now, out);
        }
        let due = self
            .last_call_me_maybe
            .is_none_or(|at| now.duration_since(at) >= CALL_ME_MAYBE_INTERVAL);
        if sent_any && call_me_maybe && self.has_derp && due {
            self.last_call_me_maybe = Some(now);
            out.push(Action::CallMeMaybe);
        }
    }

    fn ping(&mut self, to: SocketAddr, now: Instant, out: &mut Vec<Action>) {
        let Some(candidate) = self.candidates.get_mut(&to) else {
            return;
        };
        candidate.last_ping = Some(now);
        let tx = new_tx();
        self.sent.insert(tx, SentPing { to, at: now });
        out.push(Action::Ping { to, tx });
    }

    /// Whether a full round of pings is due. Go's `wantFullPingLocked`.
    fn want_full_ping(&self, now: Instant) -> bool {
        let Some(best) = self.best else {
            return true;
        };
        let Some(last) = self.last_full_ping else {
            return true;
        };
        if self.trust_until.is_none_or(|t| now > t) {
            return true;
        }
        if best.latency <= GOOD_ENOUGH_LATENCY {
            return false;
        }
        now.duration_since(last) >= UPGRADE_INTERVAL
    }

    /// When something about the path next changes with time alone: the
    /// heartbeat [`PeerPath::tick`] sends, or the trust in the direct
    /// address lapsing (which changes [`PeerPath::direct`]). `None` while
    /// neither is pending: an idle peer has no heartbeat. Pings that time
    /// out need no deadline: a late pong is ignored whenever it comes.
    pub(crate) fn next_deadline(&self, now: Instant) -> Option<Instant> {
        let heartbeat = self
            .next_heartbeat
            .filter(|_| !self.wireguard_only && self.has_disco);
        // Trusted up to and including `trust_until`.
        let lapse = self
            .best
            .and(self.trust_until)
            .filter(|until| *until >= now)
            .map(|until| until + Duration::from_nanos(1));
        heartbeat.into_iter().chain(lapse).min()
    }

    /// Forgets pings that timed out.
    pub(crate) fn forget_old_pings(&mut self, now: Instant) {
        self.sent
            .retain(|_, ping| now.duration_since(ping.at) < PING_TIMEOUT);
    }

    /// Runs the timers: forgets pings that timed out and, while the session
    /// is active, sends the heartbeat. Go's `heartbeat`. Due at
    /// [`PeerPath::next_deadline`].
    pub(crate) fn tick(&mut self, now: Instant, out: &mut Vec<Action>) {
        self.forget_old_pings(now);
        if self.wireguard_only || !self.has_disco {
            return;
        }
        let Some(due) = self.next_heartbeat else {
            return;
        };
        if now < due {
            return;
        }
        if self
            .last_send
            .is_none_or(|at| now.duration_since(at) > SESSION_ACTIVE)
        {
            // Idle: stop heartbeating until the next packet.
            self.next_heartbeat = None;
            return;
        }
        if let Some(addr) = self.direct(now) {
            self.ping(addr, now, out);
        }
        if self.want_full_ping(now) {
            self.full_ping(now, true, out);
        }
        self.next_heartbeat = Some(now + HEARTBEAT);
    }

    /// The peer pinged from `from` (over UDP): it becomes a candidate.
    /// Returns false for a retransmission of a ping already seen, which
    /// needs no second pong. Go's `addCandidateEndpoint`.
    pub(crate) fn on_ping(&mut self, from: SocketAddr, tx: TxId, now: Instant) -> bool {
        if let Some(candidate) = self.candidates.get_mut(&from) {
            let duplicate = candidate.got_ping_tx == Some(tx);
            candidate.got_ping_tx = Some(tx);
            if candidate.got_ping.is_some() {
                candidate.got_ping = Some(now);
            }
            return !duplicate;
        }
        if self.candidates.len() >= MAX_CANDIDATES {
            self.prune(now);
        }
        if self.candidates.len() >= 2 * MAX_CANDIDATES {
            // Answered, but not tried: none of the others went stale.
            return true;
        }
        self.candidates.insert(
            from,
            Candidate {
                got_ping: Some(now),
                got_ping_tx: Some(tx),
                ..Candidate::default()
            },
        );
        true
    }

    /// Tracks a CLI probe separately per candidate even if DERP answers first.
    pub(crate) fn track_cli_ping(&mut self, to: SocketAddr, tx: TxId, now: Instant) {
        self.sent.insert(tx, SentPing { to, at: now });
    }

    /// A pong for transaction `tx` came from `from` over UDP. Returns
    /// whether it answered a ping of ours. Go's `handlePongConnLocked`.
    pub(crate) fn on_pong(&mut self, tx: &TxId, from: SocketAddr, now: Instant) -> bool {
        let Some(sent) = self
            .sent
            .get(tx)
            .filter(|sent| now.duration_since(sent.at) < PING_TIMEOUT)
        else {
            return false;
        };
        if sent.to != from {
            // A pong from somewhere else than the ping went: not proof.
            return true;
        }
        let sent = self.sent.remove(tx).expect("looked up above");
        let latency = now.duration_since(sent.at);
        let Some(candidate) = self.candidates.get_mut(&sent.to) else {
            return true;
        };
        candidate.latency = Some(latency);
        // A best address no longer trusted gives way to any that answers,
        // however its last latency compares: it may be dead.
        let untrusted = self.trust_until.is_none_or(|t| now > t);
        if better((sent.to, latency), self.best()) || untrusted {
            tracing::debug!(addr = %sent.to, ?latency, "direct path");
            self.best = Some(Best {
                addr: sent.to,
                latency,
            });
        }
        if let Some(best) = &mut self.best
            && best.addr == sent.to
        {
            best.latency = latency;
            self.trust_until = Some(now + TRUST_UDP);
        }
        true
    }

    /// The peer sent its endpoints over DERP: they become candidates (the
    /// ones it no longer names are dropped) and all get pinged now, without
    /// asking back. Go's `handleCallMeMaybe`.
    pub(crate) fn on_call_me_maybe(
        &mut self,
        endpoints: &[SocketAddr],
        now: Instant,
        out: &mut Vec<Action>,
    ) {
        let named: Vec<SocketAddr> = endpoints
            .iter()
            .filter(|a| !matches!(a.ip(), IpAddr::V6(v6) if v6.is_unicast_link_local()))
            .copied()
            .take(MAX_CANDIDATES)
            .collect();
        let dropped: Vec<SocketAddr> = self
            .candidates
            .iter()
            .filter(|(addr, c)| c.call_me_maybe.is_some() && !named.contains(addr))
            .map(|(addr, _)| *addr)
            .collect();
        for addr in dropped {
            self.remove(addr);
        }
        for addr in named {
            self.candidates.entry(addr).or_default().call_me_maybe = Some(now);
        }
        for candidate in self.candidates.values_mut() {
            candidate.last_ping = None;
        }
        self.full_ping(now, false, out);
    }

    /// This node's network changed: nothing learned about direct paths
    /// holds any more. Go's `noteConnectivityChange`.
    pub(crate) fn on_network_change(&mut self) {
        self.sent.clear();
        self.last_call_me_maybe = None;
        self.clear_best();
        for candidate in self.candidates.values_mut() {
            candidate.last_ping = None;
            candidate.latency = None;
        }
    }

    /// This node has other endpoints: a peer without a direct path learns
    /// them with the next packet.
    pub(crate) fn on_endpoints_change(&mut self) {
        self.last_call_me_maybe = None;
    }

    /// The peer's candidate addresses, sorted.
    pub(crate) fn candidate_addrs(&self) -> Vec<SocketAddr> {
        let mut addrs: Vec<SocketAddr> = self.candidates.keys().copied().collect();
        addrs.sort();
        addrs
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    fn pings(actions: &[Action]) -> Vec<(SocketAddr, TxId)> {
        actions
            .iter()
            .filter_map(|a| match a {
                Action::Ping { to, tx } => Some((*to, *tx)),
                Action::CallMeMaybe => None,
            })
            .collect()
    }

    fn peer(endpoints: &[&str], now: Instant) -> PeerPath {
        let mut path = PeerPath::new(false);
        let endpoints: Vec<SocketAddr> = endpoints.iter().map(|e| addr(e)).collect();
        path.update(true, true, false, &endpoints, now);
        path
    }

    #[test]
    fn a_peer_cannot_name_any_number_of_addresses() {
        let t0 = Instant::now();
        let mut path = peer(&[], t0);
        let many: Vec<SocketAddr> = (1..4000)
            .map(|port| ([203, 0, 113, 1], port).into())
            .collect();
        let mut out = Vec::new();
        path.on_call_me_maybe(&many, t0, &mut out);
        assert_eq!(pings(&out).len(), MAX_CANDIDATES);
        for from in &many {
            assert!(path.on_ping(*from, new_tx(), t0), "every ping is answered");
        }
        assert_eq!(path.candidate_addrs().len(), 2 * MAX_CANDIDATES);
    }

    #[test]
    fn scores_follow_go() {
        let ms = Duration::from_millis;
        let public = addr("203.0.113.1:1");
        let other = addr("198.51.100.1:1");
        assert!(better((public, ms(10)), None));
        assert!(!better((public, ms(10)), Some((public, ms(50)))), "same");
        assert!(better((public, ms(10)), Some((other, ms(20)))), "faster");
        assert!(!better((public, ms(20)), Some((other, ms(10)))));
        // Within 1% is not better.
        assert!(!better((public, ms(100)), Some((other, ms(101)))));
        // A private address wins over a slightly faster public one.
        assert!(better(
            (addr("192.168.1.2:1"), ms(11)),
            Some((other, ms(10)))
        ));
        assert!(better(
            (addr("[2001:db8::1]:1"), ms(10)),
            Some((other, ms(10)))
        ));
        assert!(better((addr("127.0.0.1:1"), ms(10)), Some((other, ms(9)))));
        assert!(!better((addr("127.0.0.1:1"), ms(10)), Some((other, ms(1)))));
    }

    #[test]
    fn discovery_then_direct_then_fallback() {
        let t0 = Instant::now();
        let mut path = peer(&["203.0.113.1:41641", "10.0.0.2:41641"], t0);
        // The first packet goes over DERP and starts discovery: a ping to
        // each candidate and a call-me-maybe.
        let mut out = Vec::new();
        let route = path.on_send(t0, &mut out);
        assert_eq!(
            route,
            Route {
                udp: None,
                derp: true
            }
        );
        let sent = pings(&out);
        assert_eq!(sent.len(), 2);
        assert!(out.contains(&Action::CallMeMaybe));
        // Sending again within the ping interval pings nothing new.
        out.clear();
        path.on_send(t0 + Duration::from_millis(10), &mut out);
        assert!(out.is_empty());

        // A pong from the public address: direct.
        let (public, tx) = sent
            .iter()
            .find(|(to, _)| *to == addr("203.0.113.1:41641"))
            .copied()
            .unwrap();
        let t1 = t0 + Duration::from_millis(30);
        assert!(path.on_pong(&tx, public, t1));
        assert_eq!(path.direct(t1), Some(public));
        let route = path.on_send(t1, &mut out);
        assert_eq!(
            route,
            Route {
                udp: Some(public),
                derp: false
            }
        );
        // A pong for an unknown transaction is not ours.
        assert!(!path.on_pong(&[9; 12], public, t1));

        // Heartbeats ping the best address every 3 s while active.
        out.clear();
        path.tick(t1 + HEARTBEAT, &mut out);
        let beat = pings(&out);
        assert_eq!(beat.iter().filter(|(to, _)| *to == public).count(), 1);
        // Its pong renews the trust.
        let t2 = t1 + HEARTBEAT + Duration::from_millis(30);
        path.on_pong(&beat[0].1, public, t2);
        assert_eq!(
            path.direct(t2 + TRUST_UDP - Duration::from_millis(1)),
            Some(public)
        );

        // The path dies: no pong. Once the trust lapses, packets go over
        // both UDP and DERP, and discovery starts over.
        let t3 = t2 + TRUST_UDP + Duration::from_millis(1);
        assert_eq!(path.direct(t3), None);
        out.clear();
        let route = path.on_send(t3, &mut out);
        assert_eq!(
            route,
            Route {
                udp: Some(public),
                derp: true
            }
        );
        assert!(!pings(&out).is_empty());
        assert!(out.contains(&Action::CallMeMaybe));
        // It comes back: one pong and it is direct again.
        let (to, tx) = pings(&out)[0];
        path.on_pong(&tx, to, t3 + Duration::from_millis(20));
        assert!(path.direct(t3 + Duration::from_millis(20)).is_some());
    }

    #[test]
    fn better_paths_replace_slower_ones() {
        let t0 = Instant::now();
        let mut path = peer(&["203.0.113.1:1", "198.51.100.1:1"], t0);
        let mut out = Vec::new();
        path.on_send(t0, &mut out);
        let sent = pings(&out);
        let slow = sent
            .iter()
            .find(|(a, _)| a.ip().to_string() == "203.0.113.1")
            .unwrap();
        let fast = sent
            .iter()
            .find(|(a, _)| a.ip().to_string() == "198.51.100.1")
            .unwrap();
        path.on_pong(&slow.1, slow.0, t0 + Duration::from_millis(80));
        assert_eq!(path.best().unwrap().0, slow.0);
        path.on_pong(&fast.1, fast.0, t0 + Duration::from_millis(100));
        // The second answered later but measured 100 ms against 80 ms: the
        // first stays.
        assert_eq!(path.best().unwrap().0, slow.0);
        // Later, an upgrade round finds the other one faster.
        let later = t0 + UPGRADE_INTERVAL + Duration::from_secs(1);
        // Not trusted any more (no heartbeat pongs): the next packet starts
        // a full round.
        out.clear();
        path.on_send(later, &mut out);
        let round = pings(&out);
        let fast = round
            .iter()
            .find(|(a, _)| a.ip().to_string() == "198.51.100.1")
            .unwrap();
        path.on_pong(&fast.1, fast.0, later + Duration::from_millis(10));
        assert_eq!(path.best().unwrap().0, fast.0);
        // A pong from the wrong address proves nothing.
        let slow = round
            .iter()
            .find(|(a, _)| a.ip().to_string() == "203.0.113.1")
            .unwrap();
        assert!(path.on_pong(&slow.1, addr("192.0.2.9:9"), later));
        assert_eq!(path.best().unwrap().0, fast.0);
    }

    #[test]
    fn any_pong_replaces_a_best_address_no_longer_trusted() {
        let t0 = Instant::now();
        let old = addr("198.51.100.1:41643");
        let moved = addr("198.51.100.1:50000");
        let mut path = peer(&[&old.to_string()], t0);
        let mut out = Vec::new();
        path.on_send(t0, &mut out);
        let (to, tx) = pings(&out)[0];
        path.on_pong(&tx, to, t0 + Duration::from_micros(200));
        assert_eq!(path.direct(t0 + Duration::from_millis(1)), Some(old));
        // The peer's NAT moves it; the map names the new port. The old
        // address stops answering and its trust lapses.
        path.update(true, true, false, &[old, moved], t0);
        let later = t0 + TRUST_UDP + Duration::from_secs(1);
        out.clear();
        path.on_send(later, &mut out);
        let (to, tx) = pings(&out)
            .into_iter()
            .find(|(to, _)| *to == moved)
            .unwrap();
        // Slower than the old address's last pong, yet it answers: Go takes
        // it over a best address no longer trusted.
        path.on_pong(&tx, to, later + Duration::from_millis(1));
        assert_eq!(path.direct(later + Duration::from_millis(2)), Some(moved));
    }

    #[test]
    fn call_me_maybe_leaves_the_peer_room_for_its_own() {
        let t0 = Instant::now();
        let mut path = peer(&["198.51.100.1:41642"], t0);
        let mut out = Vec::new();
        path.on_send(t0, &mut out);
        assert!(out.contains(&Action::CallMeMaybe));
        // No pong: the next round pings again after 5 s, but asks the peer
        // back only once 8 s have passed.
        let mut rounds = Vec::new();
        for secs in [5, 10, 15, 20] {
            out.clear();
            path.on_send(t0 + Duration::from_secs(secs), &mut out);
            assert!(!pings(&out).is_empty(), "pings at {secs} s");
            rounds.push((secs, out.contains(&Action::CallMeMaybe)));
        }
        assert_eq!(rounds, [(5, false), (10, true), (15, false), (20, true)]);
        // A network change announces the new endpoints at once.
        path.on_network_change();
        out.clear();
        path.on_send(t0 + Duration::from_secs(21), &mut out);
        assert!(out.contains(&Action::CallMeMaybe));
    }

    #[test]
    fn idle_sessions_stop_heartbeating() {
        let t0 = Instant::now();
        let mut path = peer(&["203.0.113.1:1"], t0);
        let mut out = Vec::new();
        path.on_send(t0, &mut out);
        let (to, tx) = pings(&out)[0];
        path.on_pong(&tx, to, t0);
        let mut now = t0;
        let mut beats = 0;
        while now < t0 + SESSION_ACTIVE + Duration::from_secs(10) {
            now += Duration::from_secs(1);
            out.clear();
            path.tick(now, &mut out);
            for (to, tx) in pings(&out) {
                beats += 1;
                path.on_pong(&tx, to, now);
            }
        }
        assert!((14..=16).contains(&beats), "{beats} heartbeats");
        out.clear();
        path.tick(now + Duration::from_secs(5), &mut out);
        assert!(out.is_empty(), "idle");
    }

    #[test]
    fn deadlines_bring_heartbeats_on_time_and_go_away_when_idle() {
        let t0 = Instant::now();
        let mut path = peer(&["203.0.113.1:1"], t0);
        assert_eq!(path.next_deadline(t0), None, "nothing sent yet");
        let mut out = Vec::new();
        path.on_send(t0, &mut out);
        let (to, tx) = pings(&out)[0];
        path.on_pong(&tx, to, t0);
        // Tick only when the deadline comes, answering every ping at once.
        let mut now = t0;
        let mut beats = Vec::new();
        let mut wakes = 0;
        while let Some(at) = path.next_deadline(now) {
            assert!(at > now, "the deadline did not move past {:?}", now - t0);
            now = at;
            wakes += 1;
            out.clear();
            path.tick(now, &mut out);
            for (to, tx) in pings(&out) {
                beats.push(now);
                path.on_pong(&tx, to, now);
            }
            assert!(wakes < 100);
        }
        // A heartbeat every three seconds while the session is active.
        assert_eq!(beats.first(), Some(&(t0 + HEARTBEAT)));
        for pair in beats.windows(2) {
            assert_eq!(pair[1] - pair[0], HEARTBEAT);
        }
        let last = *beats.last().unwrap();
        assert!(last <= t0 + SESSION_ACTIVE && last + HEARTBEAT > t0 + SESSION_ACTIVE);
        // Then one wake to stop heartbeating and one for the trust to lapse.
        assert!(wakes <= beats.len() + 2, "{wakes} wakes");
        assert_eq!(path.direct(now), None);
        assert_eq!(path.direct(now - Duration::from_nanos(1)), Some(to));
        // A late pong is ignored, whether or not a tick forgot its ping.
        out.clear();
        let t = now + Duration::from_secs(100);
        path.on_send(t, &mut out);
        let (to, tx) = pings(&out)[0];
        assert!(!path.on_pong(&tx, to, t + PING_TIMEOUT));
    }

    #[test]
    fn pings_and_call_me_maybe_add_candidates() {
        let t0 = Instant::now();
        let mut path = peer(&["203.0.113.1:1"], t0);
        // A ping from a new address adds it; its retransmission does not
        // need a second pong.
        assert!(path.on_ping(addr("198.51.100.5:7"), [1; 12], t0));
        assert!(!path.on_ping(addr("198.51.100.5:7"), [1; 12], t0));
        assert!(path.on_ping(addr("198.51.100.5:7"), [2; 12], t0));
        assert_eq!(path.candidate_addrs().len(), 2);
        // Call-me-maybe adds its endpoints (not link-local IPv6) and pings
        // everything at once, without asking back.
        let mut out = Vec::new();
        path.on_call_me_maybe(&[addr("192.0.2.1:2"), addr("[fe80::1]:2")], t0, &mut out);
        assert_eq!(pings(&out).len(), 3);
        assert!(!out.contains(&Action::CallMeMaybe));
        // A new call-me-maybe drops the endpoints it no longer names.
        out.clear();
        path.on_call_me_maybe(&[addr("192.0.2.3:2")], t0, &mut out);
        assert!(!path.candidate_addrs().contains(&addr("192.0.2.1:2")));
        // Ping-learned addresses go once the peer stops pinging from them.
        path.update(
            true,
            true,
            false,
            &[addr("203.0.113.1:1")],
            t0 + SESSION_ACTIVE * 2,
        );
        assert_eq!(
            path.candidate_addrs(),
            [addr("192.0.2.3:2"), addr("203.0.113.1:1")]
        );
        // A restarted peer (new disco key) loses its best path.
        let t = t0 + SESSION_ACTIVE * 2 + Duration::from_secs(10);
        let mut out = Vec::new();
        path.on_send(t, &mut out);
        let (to, tx) = pings(&out)[0];
        path.on_pong(&tx, to, t);
        assert!(path.best().is_some());
        path.update(true, true, true, &[addr("203.0.113.1:1")], t);
        assert!(path.best().is_none());
    }

    #[test]
    fn peers_without_disco_stay_on_derp() {
        let t0 = Instant::now();
        let mut path = PeerPath::new(false);
        path.update(true, false, false, &[addr("203.0.113.1:1")], t0);
        let mut out = Vec::new();
        let route = path.on_send(t0, &mut out);
        assert_eq!(
            route,
            Route {
                udp: None,
                derp: true
            }
        );
        assert!(out.is_empty());
    }

    #[test]
    fn wireguard_only_peers_use_udp() {
        let t0 = Instant::now();
        let mut path = PeerPath::new(true);
        path.update(
            false,
            false,
            false,
            &[addr("[2001:db8::1]:51820"), addr("192.0.2.1:51820")],
            t0,
        );
        let mut out = Vec::new();
        let route = path.on_send(t0, &mut out);
        assert_eq!(
            route,
            Route {
                udp: Some(addr("192.0.2.1:51820")),
                derp: false
            }
        );
        assert!(out.is_empty(), "no disco");
        path.on_receive(addr("[2001:db8::1]:51820"), t0);
        assert_eq!(
            path.on_send(t0, &mut out).udp,
            Some(addr("[2001:db8::1]:51820"))
        );
        // Without endpoints there is no path at all.
        let mut empty = PeerPath::new(true);
        empty.update(false, false, false, &[], t0);
        assert_eq!(
            empty.on_send(t0, &mut out),
            Route {
                udp: None,
                derp: false
            }
        );
    }
}
