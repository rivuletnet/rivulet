//! Scenario descriptions and the two profiles.
//!
//! A scenario is a path through the client (what it does with a flow after the
//! SOCKS5 inbound, over which link) plus a workload. Routes are direct or
//! through a proxy protocol to a fixed server (`crate::server`): SOCKS5 and
//! Snell so far; Naive and emulated links are added as new variants.
//! Adapters refuse paths they do not support.
//!
//! A run measures one suite: `direct`, or a protocol suite such as `snell`
//! with one route per protocol variant. Each client process serves one route.

use crate::stats::Better;
use serde::{Deserialize, Serialize};
use std::time::Duration;

const MIB: u64 = 1024 * 1024;

/// What the client does with a flow it accepted on its SOCKS5 inbound.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Route {
    /// Connect straight to the destination.
    Direct,
    /// Through a proxy protocol to the fixed server, which connects to the
    /// destination.
    Proxy {
        /// The protocol and its variant.
        protocol: Protocol,
    },
}

impl Route {
    /// The protocol, for routes through a fixed server.
    pub fn protocol(&self) -> Option<Protocol> {
        match self {
            Self::Direct => None,
            Self::Proxy { protocol } => Some(*protocol),
        }
    }
}

/// A proxy protocol variant with a fixed reference server.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "kebab-case")]
pub enum Protocol {
    /// SOCKS5 (no authentication) against the ruler's own minimal forwarder.
    Socks5,
    /// Snell v5 against the official snell-server v5.0.1.
    SnellV5,
    /// Snell v6 `default` mode against the official snell-server v6.0.0.
    SnellV6Default,
    /// AnyTLS against sing-box's anytls inbound.
    #[serde(rename = "anytls")]
    AnyTls,
    /// VLESS over TLS 1.3 against Xray.
    VlessTls,
    /// VLESS over REALITY against Xray.
    VlessReality,
    /// VLESS with REALITY and Vision against Xray.
    VlessVision,
    /// Hysteria2 against the official server.
    Hy2,
    /// Hysteria2 with Salamander against the official server.
    Hy2Salamander,
    Tsubasa,
    TsubasaStreams,
    /// Shadowsocks `2022-blake3-aes-128-gcm` against shadowsocks-rust's
    /// ssserver.
    Ss2022Aes128Gcm,
    /// Shadowsocks `aes-128-gcm` (AEAD) against shadowsocks-rust's ssserver.
    SsAes128Gcm,
    /// Naive against sing-box's naive inbound (TUN suite only: the server
    /// runs in the suite's server namespace).
    Naive,
    /// A tailnet node whose peer (an official `tailscaled`) it reaches
    /// directly over UDP (Tailscale suite only).
    TailnetDirect,
    /// A tailnet node that reaches the peer only through DERP: UDP between
    /// the two is dropped (Tailscale suite only).
    TailnetDerp,
    /// A WireGuard peer of a kernel WireGuard interface (WireGuard suite
    /// only).
    #[serde(rename = "wireguard")]
    WireGuard,
}

impl Protocol {
    /// Short name, used in scenario ids and labels.
    pub fn name(self) -> &'static str {
        match self {
            Self::Socks5 => "socks5",
            Self::SnellV5 => "snell-v5",
            Self::SnellV6Default => "snell-v6",
            Self::AnyTls => "anytls",
            Self::VlessTls => "vless-tls",
            Self::VlessReality => "vless-reality",
            Self::VlessVision => "vless-vision",
            Self::Tsubasa => "tsubasa",
            Self::TsubasaStreams => "tsubasa-streams",
            Self::Hy2 => "hy2",
            Self::Hy2Salamander => "hy2-salamander",
            Self::Ss2022Aes128Gcm => "ss-2022",
            Self::SsAes128Gcm => "ss-aead",
            Self::Naive => "naive",
            Self::TailnetDirect => "ts-direct",
            Self::TailnetDerp => "ts-derp",
            Self::WireGuard => "wg",
        }
    }
    pub fn is_vless(self) -> bool {
        matches!(
            self,
            Self::VlessTls | Self::VlessReality | Self::VlessVision
        )
    }
    pub fn is_hysteria2(self) -> bool {
        matches!(self, Self::Hy2 | Self::Hy2Salamander)
    }
    pub fn is_reality(self) -> bool {
        matches!(self, Self::VlessReality | Self::VlessVision)
    }
    /// Whether this is a tailnet route of the Tailscale suite.
    pub fn is_tailnet(self) -> bool {
        matches!(self, Self::TailnetDirect | Self::TailnetDerp)
    }
    /// The Shadowsocks method, for Shadowsocks routes.
    pub fn shadowsocks_method(self) -> Option<&'static str> {
        match self {
            Self::Ss2022Aes128Gcm => Some("2022-blake3-aes-128-gcm"),
            Self::SsAes128Gcm => Some("aes-128-gcm"),
            _ => None,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Socks5 => "socks5",
            Self::SnellV5 => "v5",
            Self::SnellV6Default => "v6",
            Self::AnyTls => "anytls",
            Self::Ss2022Aes128Gcm => "2022",
            Self::SsAes128Gcm => "aead",
            Self::Naive => "naive",
            Self::TailnetDirect => "direct",
            Self::TailnetDerp => "derp",
            Self::WireGuard => "wg",
            p => p.name(),
        }
    }
}

/// The scenarios a run measures.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Suite {
    /// Plain forwarding.
    Direct,
    /// Plain forwarding through a SOCKS5 outbound.
    Socks,
    /// Snell v5 and v6 `default`.
    Snell,
    /// AnyTLS.
    #[serde(rename = "anytls")]
    AnyTls,
    /// Shadowsocks `2022-blake3-aes-128-gcm` and `aes-128-gcm`.
    Shadowsocks,
    /// VLESS over TLS 1.3, REALITY and REALITY with Vision.
    Vless,
    /// Hysteria2 with and without Salamander.
    Hysteria2,
    Tsubasa,
    TsubasaStreams,
    /// Through each client's TUN inbound (Linux, root): directly and through
    /// Naive, in network namespaces.
    Tun,
    /// Each client as a tailnet node (Linux, root) talking to an official
    /// `tailscaled`, directly and through DERP, under Headscale.
    Tailscale,
    /// Each client as a WireGuard peer (Linux, root) of a kernel WireGuard
    /// interface, with the target behind it.
    #[serde(rename = "wireguard")]
    WireGuard,
}

impl Suite {
    pub fn is_tsubasa(self) -> bool {
        matches!(self, Self::Tsubasa | Self::TsubasaStreams)
    }
    /// Parses a `--suite` value.
    pub fn parse(name: &str) -> Result<Self, String> {
        match name {
            "direct" => Ok(Self::Direct),
            "socks" => Ok(Self::Socks),
            "snell" => Ok(Self::Snell),
            "anytls" => Ok(Self::AnyTls),
            "vless" => Ok(Self::Vless),
            "tsubasa" => Ok(Self::Tsubasa),
            "tsubasa-streams" => Ok(Self::TsubasaStreams),
            "hysteria2" => Ok(Self::Hysteria2),
            "shadowsocks" => Ok(Self::Shadowsocks),
            "tun" => Ok(Self::Tun),
            "tailscale" => Ok(Self::Tailscale),
            "wireguard" => Ok(Self::WireGuard),
            other => Err(format!(
                "unknown suite {other:?}; use direct, socks, snell, shadowsocks, anytls, vless, hysteria2, tsubasa, tsubasa-streams, tun, tailscale or wireguard"
            )),
        }
    }
    /// The routes, in order.
    pub fn routes(self) -> Vec<Route> {
        match self {
            Self::Tsubasa => vec![Route::Proxy {
                protocol: Protocol::Tsubasa,
            }],
            Self::TsubasaStreams => vec![Route::Proxy {
                protocol: Protocol::TsubasaStreams,
            }],
            Self::Direct => vec![Route::Direct],
            Self::Socks => vec![Route::Proxy {
                protocol: Protocol::Socks5,
            }],
            Self::Snell => [Protocol::SnellV5, Protocol::SnellV6Default]
                .into_iter()
                .map(|protocol| Route::Proxy { protocol })
                .collect(),
            Self::AnyTls => vec![Route::Proxy {
                protocol: Protocol::AnyTls,
            }],
            Self::Vless => [
                Protocol::VlessTls,
                Protocol::VlessReality,
                Protocol::VlessVision,
            ]
            .into_iter()
            .map(|protocol| Route::Proxy { protocol })
            .collect(),
            Self::Hysteria2 => [Protocol::Hy2, Protocol::Hy2Salamander]
                .into_iter()
                .map(|protocol| Route::Proxy { protocol })
                .collect(),
            Self::Shadowsocks => [Protocol::Ss2022Aes128Gcm, Protocol::SsAes128Gcm]
                .into_iter()
                .map(|protocol| Route::Proxy { protocol })
                .collect(),
            // On macOS every client shares the machine's loopback, where the
            // target is: the TUN routes a stand-in address, and a relay that
            // ignores the requested address (or the Naive server's rule)
            // leads back to the target.
            Self::Tun => vec![
                if cfg!(target_os = "macos") {
                    Route::Proxy {
                        protocol: Protocol::Socks5,
                    }
                } else {
                    Route::Direct
                },
                Route::Proxy {
                    protocol: Protocol::Naive,
                },
            ],
            Self::Tailscale => [Protocol::TailnetDirect, Protocol::TailnetDerp]
                .into_iter()
                .map(|protocol| Route::Proxy { protocol })
                .collect(),
            Self::WireGuard => vec![Route::Proxy {
                protocol: Protocol::WireGuard,
            }],
        }
    }
    /// How the driver reaches the clients and the clients the target.
    pub fn link(self) -> Link {
        match self {
            Self::Tun => Link::Tun,
            Self::Tailscale => Link::Tailnet,
            Self::WireGuard => Link::WireGuard,
            _ => Link::Loopback,
        }
    }
    /// Clients measured when `--clients` is not given.
    pub fn default_clients(self) -> &'static str {
        match self {
            #[cfg(target_os = "linux")]
            Self::Direct => "rivulet,sing-box,minimal,min-splice",
            #[cfg(not(target_os = "linux"))]
            Self::Direct => "rivulet,sing-box,minimal",
            Self::Socks | Self::Snell | Self::Shadowsocks | Self::AnyTls | Self::Tun => {
                "rivulet,sing-box"
            }
            Self::Vless => "rivulet,sing-box,xray",
            Self::Tsubasa => "rivulet,yamabiko",
            Self::TsubasaStreams => "rivulet,yamabiko,meow",
            Self::Hysteria2 => "rivulet,sing-box,hysteria",
            Self::Tailscale => "rivulet,tailscaled,sing-box",
            Self::WireGuard => "rivulet,wg-kernel,sing-box",
        }
    }
}

/// The network between the client and the target.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Link {
    /// Plain loopback: measures implementation efficiency only.
    Loopback,
    /// The driver connects to the target's address from the client's
    /// network namespace, where the client's TUN inbound (`auto_route`)
    /// takes the connection; the client reaches the target (or the fixed
    /// server) over a veth pair into a second namespace.
    Tun,
    /// Each client is a tailnet node in a network namespace of its own;
    /// the target is on the peer's tailnet address. The driver reaches
    /// the client's SOCKS5 inbound inside that namespace, or (for a client
    /// in TUN mode) connects to the target from it.
    Tailnet,
    /// Each client is a WireGuard peer in a network namespace of its own;
    /// the target is behind a kernel WireGuard interface in the peer's
    /// namespace. The driver reaches the client's SOCKS5 inbound inside the
    /// client's namespace, or (kernel WireGuard) connects to the target
    /// from it.
    WireGuard,
}

/// Direction of a bulk transfer, seen from the driver.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// Driver to target.
    Upload,
    /// Target to driver.
    Download,
}

/// What the driver does in one sample.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Workload {
    /// Resident memory right after start-up and the readiness probe.
    IdleMemory,
    /// Bulk transfer over established connections.
    Transfer {
        /// Upload or download.
        direction: Direction,
        /// Parallel connections.
        connections: u32,
        /// Payload bytes per connection.
        bytes_per_connection: u64,
    },
    /// Small echo exchanges on one established connection.
    RoundTrip {
        /// Measured exchanges.
        requests: u32,
    },
    /// Small echo exchanges on many established TCP connections.
    SmallMessages {
        connections: u32,
        requests_per_connection: u32,
    },
    /// Small echo exchanges on one established UDP flow.
    UdpRoundTrip { requests: u32 },
    /// One-way UDP at the highest verified offered rate.
    UdpRate {
        payload_bytes: usize,
        flows: u32,
        probe_ms: u64,
        confirm_ms: u64,
    },
    /// Fresh connections one after another.
    Setup {
        /// Connections.
        connections: u32,
        /// The target closes first after the verified echo. Older results
        /// omit this field and used a driver-initiated close.
        #[serde(default)]
        target_closes: bool,
    },
    /// Resident memory while many connections are open.
    HeldMemory {
        /// Open connections.
        connections: u32,
    },
    /// Read at start-up: how long the fresh node took from starting to the
    /// first round trip with the peer, then how long its traffic went
    /// through DERP before the direct path carried it (direct route only).
    Contact,
    /// The client's network changes (its default route moves to a second
    /// interface, the first goes down) while it exchanges messages: how
    /// long until the direct path carries the traffic again.
    Rebind,
    /// Memory at the peak of a burst (half the connections upload, half
    /// download, all at once) and after the client then sat idle for
    /// `idle_ms`: what it gives back after a burst. Every client's idle
    /// spell runs at the same time, after all the bursts of the round.
    BurstIdle {
        /// Parallel connections, half each way.
        connections: u32,
        /// Payload bytes per connection.
        bytes_per_connection: u64,
        /// Idle time after the burst before memory is read.
        idle_ms: u64,
    },
}

/// UDP carrier used on the measured route.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum UdpPath {
    Native,
    OverTcp,
    Xudp,
    QuicDatagrams,
    Unsupported,
}

impl UdpPath {
    pub fn label(self) -> &'static str {
        match self {
            Self::Native => "native UDP",
            Self::OverTcp => "UDP over TCP",
            Self::Xudp => "XUDP",
            Self::QuicDatagrams => "QUIC datagrams",
            Self::Unsupported => "n/a: the route carries no UDP",
        }
    }
}

/// A metric a workload produces.
#[derive(Clone, Copy, Debug)]
pub struct MetricSpec {
    /// Key in results.
    pub key: &'static str,
    /// Label in summaries.
    pub label: &'static str,
    /// Unit.
    pub unit: &'static str,
    /// Which way is good.
    pub better: Better,
}

const fn metric(
    key: &'static str,
    label: &'static str,
    unit: &'static str,
    better: Better,
) -> MetricSpec {
    MetricSpec {
        key,
        label,
        unit,
        better,
    }
}

impl Workload {
    pub fn is_udp(&self) -> bool {
        matches!(self, Self::UdpRoundTrip { .. } | Self::UdpRate { .. })
    }

    /// The metrics this workload produces, main metric first.
    pub fn metrics(&self) -> Vec<MetricSpec> {
        match self {
            Self::IdleMemory => vec![
                metric("rss_kib", "RSS", "KiB", Better::Lower),
                metric("footprint_kib", "footprint", "KiB", Better::Lower),
            ],
            Self::Contact => vec![
                metric("first_ms", "first contact", "ms", Better::Lower),
                metric("derp_ms", "on DERP", "ms", Better::Lower),
            ],
            Self::Rebind => vec![metric(
                "direct_again_ms",
                "direct again",
                "ms",
                Better::Lower,
            )],
            Self::Transfer { .. } => vec![
                metric("cpu_ms_per_gib", "CPU", "ms/GiB", Better::Lower),
                metric("gbit_per_s", "throughput", "Gbit/s", Better::Higher),
            ],
            Self::SmallMessages { .. } => vec![
                metric("messages_per_s", "rate", "msg/s", Better::Higher),
                metric("p50_us", "p50", "us", Better::Lower),
                metric("p99_us", "p99", "us", Better::Lower),
                metric(
                    "cpu_ms_per_million_messages",
                    "CPU",
                    "ms/Mmsg",
                    Better::Lower,
                ),
            ],
            Self::UdpRate { .. } => vec![
                metric("packets_per_s", "rate", "pkt/s", Better::Higher),
                metric(
                    "cpu_ms_per_million_packets",
                    "CPU",
                    "ms/Mpkt",
                    Better::Lower,
                ),
            ],
            Self::RoundTrip { .. } | Self::UdpRoundTrip { .. } => vec![
                metric("p50_us", "p50", "us", Better::Lower),
                metric("p99_us", "p99", "us", Better::Lower),
            ],
            Self::Setup { .. } => vec![
                metric("p50_us", "p50", "us", Better::Lower),
                metric("p99_us", "p99", "us", Better::Lower),
            ],
            Self::HeldMemory { .. } => vec![
                metric("rss_kib", "RSS", "KiB", Better::Lower),
                metric("kib_per_connection", "per conn", "KiB", Better::Lower),
            ],
            Self::BurstIdle { .. } => vec![
                metric("after_rss_kib", "RSS after", "KiB", Better::Lower),
                metric("peak_rss_kib", "RSS peak", "KiB", Better::Lower),
                metric(
                    "after_footprint_kib",
                    "footprint after",
                    "KiB",
                    Better::Lower,
                ),
                metric("peak_footprint_kib", "footprint peak", "KiB", Better::Lower),
            ],
        }
    }
}

/// One measured scenario.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Scenario {
    /// Stable identifier, used to match scenarios between result files.
    pub id: String,
    /// Short label for summaries.
    pub label: String,
    /// What the client does with flows.
    pub route: Route,
    /// The link to the target.
    pub link: Link,
    /// What the driver does.
    pub workload: Workload,
}

impl Scenario {
    pub const SETTLE: Duration = Duration::from_millis(100);
    pub const IDLE_WINDOW: Duration = Duration::from_secs(1);

    pub fn measures_host_cpu(&self) -> bool {
        self.link == Link::Tun
            && matches!(
                self.workload,
                Workload::Transfer { .. }
                    | Workload::SmallMessages { .. }
                    | Workload::UdpRate { .. }
                    | Workload::Setup { .. }
            )
    }
}

/// Fully resolved run parameters. Two results are comparable only if these match.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Profile {
    /// `quick` or `full`.
    pub name: String,
    /// The measured suite.
    #[serde(default = "direct_suite")]
    pub suite: Suite,
    /// Rounds: every scenario is sampled once per client per round.
    pub rounds: u32,
    /// Factor applied to all byte, request and connection counts.
    pub scale: f64,
    /// Unrecorded bytes each way through every fresh client process.
    pub warmup_bytes: u64,
    /// Unrecorded small exchanges per fresh client process and per round-trip sample.
    pub warmup_requests: u32,
    /// Hard limit for one sample, in seconds.
    pub sample_timeout_s: u64,
    /// The scenarios, in the order they are run within a round.
    pub scenarios: Vec<Scenario>,
}

fn direct_suite() -> Suite {
    Suite::Direct
}

impl Profile {
    /// The named profile of `suite`, with optional overrides. Proxy suites
    /// move a quarter of the bytes: every byte is encrypted and decrypted
    /// twice on the machine, so the same volume would take four times as long.
    ///
    /// `only` keeps the scenarios whose id, or id without the route
    /// prefix, it lists (all when empty). `burst-idle` is part of `full`
    /// only: its idle spell adds 15 s to every round.
    pub fn resolve(
        name: &str,
        suite: Suite,
        rounds: Option<u32>,
        scale: f64,
        only: &[String],
    ) -> Result<Self, String> {
        let (default_rounds, single, multi_each, requests, setups, held, warmup, timeout) =
            match name {
                "quick" => (5, 96 * MIB, 24 * MIB, 2000, 200, 200, 8 * MIB, 30),
                "full" => (10, 1024 * MIB, 256 * MIB, 10_000, 500, 500, 64 * MIB, 120),
                other => return Err(format!("unknown profile {other:?}; use quick or full")),
            };
        let burst_each = 8 * MIB;
        // Encrypting routes move a quarter of the bytes.
        let sizes = |route: &Route| match route.protocol() {
            None | Some(Protocol::Socks5) => (single, multi_each, burst_each),
            // A relay: every byte also crosses the DERP server, over TCP.
            Some(Protocol::TailnetDerp) => (single / 16, multi_each / 16, burst_each / 16),
            Some(_) => (single / 4, multi_each / 4, burst_each / 4),
        };
        if !(scale > 0.0 && scale <= 100.0) {
            return Err("scale must be in (0, 100]".into());
        }
        let bytes = |b: u64| ((b as f64 * scale) as u64).max(64 * 1024);
        let count = |c: u32| ((f64::from(c) * scale) as u32).max(3);
        let multi = 8;
        let link = suite.link();
        let transfer = |direction, connections, bytes_per_connection| Workload::Transfer {
            direction,
            connections,
            bytes_per_connection,
        };
        let mut scenarios = vec![];
        for route in suite.routes() {
            let (single, multi_each, burst_each) = sizes(&route);
            let (id, label) = match (suite, route.protocol()) {
                (Suite::Tun, None) => ("tun-direct".to_owned(), "tun ".to_owned()),
                (Suite::Tun, Some(p)) => {
                    (format!("tun-{}", p.name()), format!("tun {} ", p.label()))
                }
                (Suite::Tailscale, Some(p)) => (p.name().to_owned(), format!("ts {} ", p.label())),
                (Suite::WireGuard, _) => ("wg".to_owned(), "wg ".to_owned()),
                (_, None) => ("direct".to_owned(), String::new()),
                (_, Some(p)) => (p.name().to_owned(), format!("{} ", p.label())),
            };
            let mut scenario = |key: &str, short: &str, workload| {
                scenarios.push(Scenario {
                    id: format!("{id}/{key}"),
                    label: format!("{label}{short}"),
                    route: route.clone(),
                    link: link.clone(),
                    workload,
                })
            };
            scenario("idle-memory", "idle", Workload::IdleMemory);
            if route.protocol().is_some_and(Protocol::is_tailnet) {
                scenario("contact", "contact", Workload::Contact);
            }
            scenario(
                "upload-1",
                "up x1",
                transfer(Direction::Upload, 1, bytes(single)),
            );
            scenario(
                "download-1",
                "down x1",
                transfer(Direction::Download, 1, bytes(single)),
            );
            scenario(
                "upload-8",
                "up x8",
                transfer(Direction::Upload, multi, bytes(multi_each)),
            );
            scenario(
                "download-8",
                "down x8",
                transfer(Direction::Download, multi, bytes(multi_each)),
            );
            scenario(
                "rtt-64b",
                "rtt 64B",
                Workload::RoundTrip {
                    requests: count(requests),
                },
            );
            scenario(
                "setup",
                "setup",
                Workload::Setup {
                    connections: count(setups),
                    target_closes: true,
                },
            );
            scenario(
                "tcp-small",
                "TCP small",
                Workload::SmallMessages {
                    connections: 100,
                    requests_per_connection: count(requests / 10),
                },
            );
            // Tsubasa uses namespace-local SOCKS even on LAN. The UDP driver cannot enter it.
            if !suite.is_tsubasa() && matches!(link, Link::Loopback | Link::Tun) {
                scenario(
                    "udp-rtt",
                    "UDP RTT",
                    Workload::UdpRoundTrip {
                        requests: count(requests),
                    },
                );
                for payload_bytes in [64, 512, 1200] {
                    for flows in [1, 8] {
                        scenario(
                            &format!("udp-rate-{payload_bytes}-{flows}"),
                            &format!("UDP {payload_bytes}B x{flows}"),
                            Workload::UdpRate {
                                payload_bytes,
                                flows,
                                probe_ms: if name == "quick" { 200 } else { 400 },
                                confirm_ms: if name == "quick" { 600 } else { 1200 },
                            },
                        );
                    }
                }
            }
            // The Naive server (Go's HTTP/2) allows 250 streams on a
            // connection, and both clients queue tunnels beyond that on it
            // instead of opening another: more held tunnels never open.
            let held = match route.protocol() {
                Some(Protocol::Naive) => count(held).min(200),
                _ => count(held),
            };
            scenario(
                "held-memory",
                &format!("{held} conns"),
                Workload::HeldMemory { connections: held },
            );
            // Last for the process: the network it leaves behind is changed
            // (and put back after the sample).
            if route.protocol() == Some(Protocol::TailnetDirect) {
                scenario("rebind", "rebind", Workload::Rebind);
            }
            if name == "full" || only.iter().any(|o| o.ends_with("burst-idle")) {
                scenario(
                    "burst-idle",
                    "burst, idle",
                    Workload::BurstIdle {
                        connections: 128,
                        bytes_per_connection: bytes(burst_each),
                        // Rivulet gives idle buffers back 10 s after the
                        // traffic stops, plus a second to notice.
                        idle_ms: 15_000,
                    },
                );
            }
        }
        if !only.is_empty() {
            let wanted = |id: &str| {
                let key = id.split_once('/').map_or(id, |(_, key)| key);
                only.iter().any(|o| o == id || o == key)
            };
            scenarios.retain(|s| wanted(&s.id));
            if scenarios.is_empty() {
                return Err(format!("no scenario matches {}", only.join(",")));
            }
        }
        Ok(Self {
            name: name.into(),
            suite,
            rounds: rounds.unwrap_or(default_rounds).max(1),
            scale,
            warmup_bytes: bytes(warmup),
            warmup_requests: 100,
            // A slow tailnet path should show as slow, not as a timeout.
            sample_timeout_s: if suite == Suite::Tailscale {
                timeout * 3
            } else {
                timeout
            },
            scenarios,
        })
    }
}

impl Profile {
    /// A rough duration of the whole run with `processes` client processes
    /// per route (the A/A copy included), from typical speeds on the test
    /// machines: printed before the first round, which then measures it.
    pub fn estimate_seconds(&self, processes: usize) -> f64 {
        let per_route = self.suite.routes().len() as f64;
        let mut round = 0.0;
        for s in &self.scenarios {
            if s.measures_host_cpu() {
                // Three windows before the first slot, then one gap between slots.
                let gap = Scenario::SETTLE + Scenario::IDLE_WINDOW;
                round += gap.as_secs_f64()
                    + 2.0 * Scenario::IDLE_WINDOW.as_secs_f64() / processes as f64;
            }
            let rate_gbit = match (&s.link, s.route.protocol()) {
                (Link::Loopback, None | Some(Protocol::Socks5)) => 30.0,
                (Link::Tun, None | Some(Protocol::Socks5)) => 15.0,
                (Link::Tun, Some(_)) => 2.5,
                (Link::Loopback, Some(_)) => 5.0,
                // Measured on sandbox-linux: the slowest client sets the pace.
                (Link::Tailnet, Some(Protocol::TailnetDerp)) => 0.15,
                (Link::Tailnet, _) => 0.7,
                (Link::WireGuard, _) => 2.0,
            };
            let transfer = |bytes: f64| bytes * 8.0 / (rate_gbit * 1e9);
            round += match s.workload {
                Workload::IdleMemory => 0.5,
                // Start-up up to the direct path (a fresh node registers
                // first); a network change.
                Workload::Contact => 9.0,
                Workload::Rebind => 5.0,
                Workload::Transfer {
                    connections,
                    bytes_per_connection,
                    ..
                } => transfer(f64::from(connections) * bytes_per_connection as f64) + 0.1,
                Workload::RoundTrip { requests } | Workload::UdpRoundTrip { requests } => {
                    f64::from(requests) * 100e-6
                }
                Workload::SmallMessages {
                    requests_per_connection,
                    ..
                } => f64::from(requests_per_connection) * 0.001 + 0.1,
                Workload::UdpRate {
                    probe_ms,
                    confirm_ms,
                    ..
                } => (10 * (probe_ms + 100) + 2 * (confirm_ms + 100)) as f64 / 1000.0,
                Workload::Setup { connections, .. } => f64::from(connections) * 600e-6,
                Workload::HeldMemory { connections } => 0.5 + f64::from(connections) * 1e-3,
                Workload::BurstIdle {
                    connections,
                    bytes_per_connection,
                    idle_ms,
                } => {
                    transfer(f64::from(connections) * bytes_per_connection as f64)
                        + idle_ms as f64 / 1e3 / processes as f64
                }
            };
        }
        // Start-up, readiness and warm-up of every process.
        let start = per_route * (1.0 + 2.0 * self.warmup_bytes as f64 * 8.0 / 10e9);
        f64::from(self.rounds) * processes as f64 * (round + start)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_packet_scenarios_have_the_expected_matrix() {
        let quick = Profile::resolve("quick", Suite::Shadowsocks, Some(3), 1.0, &[]).unwrap();
        for route in Suite::Shadowsocks.routes() {
            let workloads: Vec<_> = quick
                .scenarios
                .iter()
                .filter(|s| s.route == route)
                .map(|s| &s.workload)
                .collect();
            assert!(workloads.contains(&&Workload::SmallMessages {
                connections: 100,
                requests_per_connection: 200,
            }));
            assert!(workloads.contains(&&Workload::UdpRoundTrip { requests: 2000 }));
            for payload_bytes in [64, 512, 1200] {
                for flows in [1, 8] {
                    assert!(workloads.contains(&&Workload::UdpRate {
                        payload_bytes,
                        flows,
                        probe_ms: 200,
                        confirm_ms: 600,
                    }));
                }
            }
        }
        let picked = Profile::resolve(
            "quick",
            Suite::Tun,
            Some(3),
            1.0,
            &["udp-rate-1200-8".into()],
        )
        .unwrap();
        assert_eq!(picked.scenarios.len(), 2);
        assert!(
            picked
                .scenarios
                .iter()
                .all(|s| s.link == Link::Tun && s.workload.is_udp())
        );
    }

    #[test]
    fn profiles_resolve_and_scale() {
        let quick = Profile::resolve("quick", Suite::Direct, None, 1.0, &[]).unwrap();
        let full = Profile::resolve("full", Suite::Direct, None, 1.0, &[]).unwrap();
        // `full` adds the burst with its idle spell.
        assert_eq!(quick.scenarios.len() + 1, full.scenarios.len());
        assert_eq!(full.scenarios.last().unwrap().id, "direct/burst-idle");
        assert!(full.rounds > quick.rounds);
        let tiny = Profile::resolve("quick", Suite::Direct, Some(2), 0.01, &[]).unwrap();
        assert_eq!(tiny.rounds, 2);
        assert_ne!(tiny, quick);
        assert!(Profile::resolve("slow", Suite::Direct, None, 1.0, &[]).is_err());
        let ids: std::collections::BTreeSet<_> = full.scenarios.iter().map(|s| &s.id).collect();
        assert_eq!(ids.len(), full.scenarios.len());
        // The direct suite keeps its historical ids, so old results compare.
        assert_eq!(full.scenarios[1].id, "direct/upload-1");
    }

    #[test]
    fn protocol_suites_have_a_group_per_route() {
        let snell = Profile::resolve("full", Suite::Snell, None, 1.0, &[]).unwrap();
        let direct = Profile::resolve("full", Suite::Direct, None, 1.0, &[]).unwrap();
        assert_eq!(snell.scenarios.len(), 2 * direct.scenarios.len());
        let routes: std::collections::BTreeSet<_> =
            snell.scenarios.iter().map(|s| s.route.protocol()).collect();
        assert_eq!(
            routes.into_iter().collect::<Vec<_>>(),
            [Some(Protocol::SnellV5), Some(Protocol::SnellV6Default)]
        );
        assert!(
            snell
                .scenarios
                .iter()
                .any(|s| s.id == "snell-v6/download-8")
        );
        assert_ne!(snell, direct);
        assert!(Suite::parse("naive").is_err());
        let anytls =
            Profile::resolve("quick", Suite::parse("anytls").unwrap(), None, 1.0, &[]).unwrap();
        assert!(
            anytls.scenarios.iter().all(
                |s| s.route.protocol() == Some(Protocol::AnyTls) && s.id.starts_with("anytls/")
            )
        );
    }

    #[test]
    fn setup_records_target_first_close_for_every_route() {
        let previous: Workload =
            serde_json::from_str(r#"{"kind":"setup","connections":200}"#).unwrap();
        assert_eq!(
            previous,
            Workload::Setup {
                connections: 200,
                target_closes: false,
            }
        );
        for suite in [
            Suite::Direct,
            Suite::Socks,
            Suite::Snell,
            Suite::AnyTls,
            Suite::Shadowsocks,
            Suite::Vless,
            Suite::Hysteria2,
            Suite::Tun,
            Suite::Tailscale,
            Suite::WireGuard,
        ] {
            let profile =
                Profile::resolve("quick", suite, Some(3), 1.0, &["setup".into()]).unwrap();
            assert_eq!(profile.scenarios.len(), suite.routes().len());
            for scenario in profile.scenarios {
                assert!(matches!(
                    scenario.workload,
                    Workload::Setup {
                        target_closes: true,
                        ..
                    }
                ));
                assert_ne!(scenario.workload, previous, "{}", scenario.id);
            }
        }
    }

    #[test]
    fn the_tun_suite_goes_direct_and_through_naive() {
        let tun = Profile::resolve("full", Suite::parse("tun").unwrap(), None, 1.0, &[]).unwrap();
        assert!(tun.scenarios.iter().all(|s| s.link == Link::Tun));
        let ids: Vec<_> = tun.scenarios.iter().map(|s| s.id.as_str()).collect();
        // macOS goes through the loopback relay instead of direct.
        let first = if cfg!(target_os = "macos") {
            "tun-socks5"
        } else {
            "tun-direct"
        };
        assert!(ids.contains(&format!("{first}/upload-8").as_str()));
        assert!(ids.contains(&"tun-naive/download-1"));
        // Naive encrypts: a quarter of the bytes.
        let bytes = |id: &str| match tun.scenarios.iter().find(|s| s.id == id).unwrap().workload {
            Workload::Transfer {
                bytes_per_connection,
                ..
            } => bytes_per_connection,
            _ => unreachable!(),
        };
        assert_eq!(
            bytes(&format!("{first}/upload-1")),
            4 * bytes("tun-naive/upload-1")
        );
        assert_eq!(Suite::Tun.default_clients(), "rivulet,sing-box");
        let estimate = tun.estimate_seconds(3);
        let quick = Profile::resolve("quick", Suite::Tun, None, 1.0, &[]).unwrap();
        // Both routes measure UDP rates (Naive over UDP over TCP): about an
        // hour in `full`.
        assert!(
            estimate > quick.estimate_seconds(3) && estimate < 5400.0,
            "{estimate}"
        );
    }

    #[test]
    fn the_tailscale_suite_goes_direct_and_through_derp() {
        let ts =
            Profile::resolve("full", Suite::parse("tailscale").unwrap(), None, 1.0, &[]).unwrap();
        assert!(ts.scenarios.iter().all(|s| s.link == Link::Tailnet));
        let ids: Vec<_> = ts.scenarios.iter().map(|s| s.id.as_str()).collect();
        for id in [
            "ts-direct/contact",
            "ts-direct/rebind",
            "ts-direct/download-8",
            "ts-derp/contact",
            "ts-derp/upload-1",
        ] {
            assert!(ids.contains(&id), "{id}");
        }
        // The network change is for the direct path only.
        assert!(!ids.contains(&"ts-derp/rebind"));
        let bytes = |id: &str| match ts.scenarios.iter().find(|s| s.id == id).unwrap().workload {
            Workload::Transfer {
                bytes_per_connection,
                ..
            } => bytes_per_connection,
            _ => unreachable!(),
        };
        // WireGuard encrypts: a quarter of the bytes; DERP relays: a
        // quarter of that.
        let direct = Profile::resolve("full", Suite::Direct, None, 1.0, &[]).unwrap();
        let plain = match direct.scenarios[1].workload {
            Workload::Transfer {
                bytes_per_connection,
                ..
            } => bytes_per_connection,
            _ => unreachable!(),
        };
        assert_eq!(4 * bytes("ts-direct/upload-1"), plain);
        assert_eq!(4 * bytes("ts-derp/upload-1"), bytes("ts-direct/upload-1"));
        assert_eq!(
            Suite::Tailscale.default_clients(),
            "rivulet,tailscaled,sing-box"
        );
        assert!(ts.sample_timeout_s > direct.sample_timeout_s);
        let estimate = ts.estimate_seconds(4);
        assert!(estimate > 600.0 && estimate < 4.0 * 3600.0, "{estimate}");
    }

    #[test]
    fn scenarios_can_be_picked() {
        let only = |ids: &[&str]| -> Vec<String> { ids.iter().map(|s| s.to_string()).collect() };
        let picked = Profile::resolve(
            "quick",
            Suite::Shadowsocks,
            None,
            1.0,
            &only(&["burst-idle"]),
        )
        .unwrap();
        let ids: Vec<_> = picked.scenarios.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["ss-2022/burst-idle", "ss-aead/burst-idle"]);
        let one = Profile::resolve(
            "full",
            Suite::Direct,
            None,
            1.0,
            &only(&["direct/idle-memory", "setup"]),
        )
        .unwrap();
        assert_eq!(one.scenarios.len(), 2);
        assert!(Profile::resolve("full", Suite::Direct, None, 1.0, &only(&["nothing"])).is_err());
    }
}
