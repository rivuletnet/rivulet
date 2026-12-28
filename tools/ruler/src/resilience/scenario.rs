//! Resilience scenarios and their parameters.
//!
//! Every trial follows the same timeline: the probe runs for `warm_s`
//! (baseline), the fault starts, the network is usable again at the
//! "restore" moment, and the probe keeps running for `after_s`. What
//! "restore" means depends on the fault (see [`Fault`]). All parameters are
//! part of the scenario, so a result file says exactly what was done.

use serde::{Deserialize, Serialize};

/// How the probe reaches the client.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    /// Through the SOCKS5 inbound; names are resolved by the node.
    Socks,
    /// Through a TUN inbound with automatic routes; the probe resolves the
    /// site through the system DNS, which the client hijacks.
    Tun,
}

impl Access {
    /// Short name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Socks => "socks",
            Self::Tun => "tun",
        }
    }
    /// Parses a name.
    pub fn parse(name: &str) -> Result<Self, String> {
        match name {
            "socks" => Ok(Self::Socks),
            "tun" => Ok(Self::Tun),
            other => Err(format!("unknown access {other:?}; use socks or tun")),
        }
    }
}

/// One fault, with its parameters.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Fault {
    /// Sleep: the probe pauses, the client process is stopped (`SIGSTOP`)
    /// and every packet on the access links is dropped silently for
    /// `frozen_s`; then everything resumes at once. With `nat_reset` the
    /// "router" forgets every connection while asleep (conntrack flushed,
    /// later packets of old connections dropped silently), as when a NAT
    /// mapping expires. Restore: the moment the client resumes.
    Sleep {
        /// Seconds frozen.
        frozen_s: u64,
        /// Whether the router forgets the connections.
        nat_reset: bool,
    },
    /// The default interface goes away (address flushed, link down) and the
    /// second uplink, whose default route has a higher metric, takes over.
    /// Restore: immediately.
    SwitchInterface,
    /// The default interface's address changes (`10.250.1.2` to `.3`) and
    /// the default route is added back. Restore: immediately.
    ChangeAddress,
    /// The system DNS server stops answering (queries dropped silently) and
    /// `/etc/resolv.conf` is rewritten to name a second server. Restore:
    /// immediately.
    ChangeDns,
    /// The node's server process gets `SIGTERM`, stays down for `down_s`
    /// and is started again. Restore: when it listens again.
    NodeRestart {
        /// Seconds down.
        down_s: u64,
    },
    /// Every packet to and from the node is dropped silently (no RST) for
    /// `duration_s`. Restore: when packets flow again.
    NodeBlackhole {
        /// Seconds.
        duration_s: u64,
    },
    /// `tc netem` on both directions of the access link for `duration_s`:
    /// each direction delays by `delay_ms` ± `jitter_ms` (normal
    /// distribution, which also reorders) and loses `loss_pct` percent.
    /// Restore: when the link is clean again.
    LossJitter {
        /// Seconds.
        duration_s: u64,
        /// Mean one-way delay added per direction.
        delay_ms: u64,
        /// Jitter of that delay.
        jitter_ms: u64,
        /// Loss per direction, in percent.
        loss_pct: f64,
    },
    /// A network that wants a login, for `duration_s`: the router forgets
    /// old connections (as on joining a new network), every DNS answer
    /// points to the portal with TTL `portal_ttl_s`, new TCP connections to
    /// port 80 are redirected to the portal (`302` to its login page), to
    /// 443 to a portal port that closes the connection (a failed TLS
    /// handshake), and to other ports dropped. Restore: the user logged in
    /// (all of that undone).
    Captive {
        /// Seconds before the login.
        duration_s: u64,
        /// TTL of the portal's DNS answers.
        portal_ttl_s: u32,
    },
    /// The client is replaced by a new process of the same program: Rivulet
    /// with `rivulet upgrade` (the new process takes over; the old one keeps
    /// its connections for up to `drain_s`), other clients by stopping and
    /// starting them again, the only way they have. Restore: the new
    /// process admits connections (Rivulet: the upgrade command returned;
    /// others: the probe's path works again).
    Upgrade {
        /// Seconds the old Rivulet process may keep its connections.
        drain_s: u64,
    },
}

/// One scenario.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Scenario {
    /// Stable identifier.
    pub id: String,
    /// The fault.
    pub fault: Fault,
    /// Baseline before the fault, seconds.
    pub warm_s: u64,
    /// Observation after the restore moment, seconds. A probe that never
    /// succeeds again counts as recovering after exactly this long.
    pub after_s: u64,
    /// Repeated this many times more than the profile says: its trials fall
    /// into a fast and a slow kind, so more are needed to tell how often each
    /// happens.
    #[serde(default = "one")]
    pub reps_factor: u32,
}

fn one() -> u32 {
    1
}

/// The probe's parameters, the same for every scenario of a run.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ProbeParams {
    /// Milliseconds between fresh connections.
    pub interval_ms: u64,
    /// Keep-alive connections.
    pub long: u32,
    /// Milliseconds between round trips on a keep-alive connection.
    pub long_interval_ms: u64,
    /// Limit for one fresh-connection request, name lookup included.
    pub timeout_ms: u64,
}

/// TTL of the DNS answers for the node and the site.
pub const DNS_TTL_S: u32 = 10;

/// A fully resolved resilience profile.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Profile {
    /// `quick` or `full`.
    pub name: String,
    /// Repetitions of every scenario for every slot.
    pub reps: u32,
    /// The probe.
    pub probe: ProbeParams,
    /// TTL of normal DNS answers.
    pub dns_ttl_s: u32,
    /// The scenarios, in run order.
    pub scenarios: Vec<Scenario>,
}

impl Profile {
    /// The named profile, optionally with other repetitions or only some
    /// scenarios (by id).
    pub fn resolve(name: &str, reps: Option<u32>, only: &[String]) -> Result<Self, String> {
        let quick = match name {
            "quick" => true,
            "full" => false,
            other => return Err(format!("unknown profile {other:?}; use quick or full")),
        };
        let pick = |q: u64, f: u64| if quick { q } else { f };
        let (warm_s, after_s) = (pick(8, 10), pick(30, 40));
        let scenario = |id: &str, fault: Fault| Scenario {
            id: id.into(),
            fault,
            warm_s,
            after_s,
            reps_factor: 1,
        };
        let mut scenarios = vec![
            scenario(
                "sleep",
                Fault::Sleep {
                    frozen_s: pick(30, 180),
                    nat_reset: false,
                },
            ),
            scenario(
                "sleep-nat-reset",
                Fault::Sleep {
                    frozen_s: pick(30, 180),
                    nat_reset: true,
                },
            ),
            scenario("switch-interface", Fault::SwitchInterface),
            scenario("change-address", Fault::ChangeAddress),
            scenario("change-dns", Fault::ChangeDns),
            scenario("node-restart", Fault::NodeRestart { down_s: 2 }),
            scenario("node-blackhole", Fault::NodeBlackhole { duration_s: 30 }),
            scenario(
                "loss-jitter",
                Fault::LossJitter {
                    duration_s: pick(30, 60),
                    delay_ms: 40,
                    jitter_ms: 20,
                    loss_pct: 3.0,
                },
            ),
            scenario("upgrade", Fault::Upgrade { drain_s: 600 }),
            Scenario {
                reps_factor: 2,
                ..scenario(
                    "captive",
                    Fault::Captive {
                        duration_s: pick(20, 30),
                        portal_ttl_s: 10,
                    },
                )
            },
        ];
        if !only.is_empty() {
            for id in only {
                if !scenarios.iter().any(|s| &s.id == id) {
                    return Err(format!(
                        "unknown scenario {id:?}; known: {}",
                        scenarios
                            .iter()
                            .map(|s| s.id.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
            }
            scenarios.retain(|s| only.contains(&s.id));
        }
        Ok(Self {
            name: name.into(),
            reps: reps.unwrap_or(if quick { 3 } else { 5 }).max(1),
            probe: ProbeParams {
                interval_ms: 100,
                long: 4,
                long_interval_ms: 1000,
                timeout_ms: 5000,
            },
            dns_ttl_s: DNS_TTL_S,
            scenarios,
        })
    }
}

impl Scenario {
    /// Repetitions of this scenario in `profile`.
    pub fn reps(&self, profile: &Profile) -> u32 {
        profile.reps * self.reps_factor
    }

    /// Seconds from the fault to the restore moment as planned (the node's
    /// restart may take a little longer).
    pub fn outage_s(&self) -> u64 {
        match self.fault {
            Fault::Sleep { frozen_s, .. } => frozen_s,
            Fault::SwitchInterface
            | Fault::ChangeAddress
            | Fault::ChangeDns
            | Fault::Upgrade { .. } => 0,
            Fault::NodeRestart { down_s } => down_s,
            Fault::NodeBlackhole { duration_s }
            | Fault::LossJitter { duration_s, .. }
            | Fault::Captive { duration_s, .. } => duration_s,
        }
    }

    /// Planned length of one trial in seconds, start-up excluded.
    pub fn length_s(&self) -> u64 {
        self.warm_s + self.outage_s() + self.after_s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_resolve() {
        let quick = Profile::resolve("quick", None, &[]).unwrap();
        let full = Profile::resolve("full", None, &[]).unwrap();
        assert_eq!(quick.scenarios.len(), full.scenarios.len());
        assert!(full.reps > quick.reps);
        let ids: std::collections::BTreeSet<_> = full.scenarios.iter().map(|s| &s.id).collect();
        assert_eq!(ids.len(), full.scenarios.len());
        let only = Profile::resolve("quick", Some(1), &["captive".into()]).unwrap();
        assert_eq!(only.scenarios.len(), 1);
        assert_eq!(only.reps, 1);
        assert!(Profile::resolve("quick", None, &["nope".into()]).is_err());
        assert!(Profile::resolve("slow", None, &[]).is_err());
        let blackhole = full
            .scenarios
            .iter()
            .find(|s| s.id == "node-blackhole")
            .unwrap();
        assert_eq!(blackhole.outage_s(), 30);
        let captive = full.scenarios.iter().find(|s| s.id == "captive").unwrap();
        assert_eq!(captive.reps(&full), 10);
        assert_eq!(blackhole.reps(&full), 5);
    }
}
