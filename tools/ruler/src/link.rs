//! Conditions on the client-to-server hop. RTT and jitter are split
//! between directions; packet loss and the rate apply to each direction.

use std::{fmt, str::FromStr};

/// The TUN delay queue must fit the bandwidth-delay product of a fast link.
#[cfg(target_os = "linux")]
pub const TUN_NETEM_LIMIT: u32 = 10_000;

#[cfg(target_os = "macos")]
pub mod macos;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Conditions {
    rtt_ms: u32,
    jitter_ms: u32,
    loss_bp: u32,
    rate_mbps: u32,
}

impl Conditions {
    pub fn shaped(self) -> bool {
        self != Self::default()
    }

    /// Netem with a rate bases each send time on the latest queued send time.
    #[cfg(target_os = "linux")]
    pub fn rate_orders_jitter(self) -> bool {
        self.jitter_ms != 0 && self.rate_mbps != 0
    }

    fn loss_percent(self) -> f64 {
        f64::from(self.loss_bp) / 100.0
    }
}

impl FromStr for Conditions {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let (rtt_ms, jitter_ms, loss_bp, rate_mbps) = match value {
            "lan" => (0, 0, 0, 0),
            "cross-border" => (80, 0, 50, 0),
            "lossy" => (150, 20, 300, 0),
            "wifi" => (8, 3, 10, 200),
            "mobile" => (60, 30, 100, 50),
            custom => {
                let fields: Vec<_> = custom.split(',').collect();
                let [rtt, jitter, loss, rate] = fields.as_slice() else {
                    return Err("use lan, cross-border, lossy, wifi, mobile or RTT_MS,JITTER_MS,LOSS_PERCENT,RATE_MBPS".into());
                };
                let integer = |s: &str, name: &str| {
                    s.parse::<u32>()
                        .map_err(|_| format!("invalid link {name}: {s}"))
                };
                let (whole, fraction) = loss.split_once('.').unwrap_or((loss, ""));
                if fraction.len() > 2 || !fraction.bytes().all(|b| b.is_ascii_digit()) {
                    return Err("link loss must have at most two decimal places".into());
                }
                let fraction = integer(&format!("{fraction:0<2}"), "loss")?;
                (
                    integer(rtt, "RTT")?,
                    integer(jitter, "jitter")?,
                    integer(whole, "loss")?
                        .saturating_mul(100)
                        .saturating_add(fraction),
                    integer(rate, "rate")?,
                )
            }
        };
        if jitter_ms > rtt_ms || loss_bp >= 10_000 {
            return Err("link jitter must be at most RTT and loss must be below 100%".into());
        }
        Ok(Self {
            rtt_ms,
            jitter_ms,
            loss_bp,
            rate_mbps,
        })
    }
}

impl fmt::Display for Conditions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.shaped() {
            return f.write_str("lan");
        }
        write!(
            f,
            "RTT {} ms, jitter ±{} ms, loss {:.2}% per direction, rate ",
            self.rtt_ms,
            self.jitter_ms,
            self.loss_percent()
        )?;
        if self.rate_mbps == 0 {
            f.write_str("unlimited")
        } else {
            write!(f, "{} Mbit/s per direction", self.rate_mbps)
        }
    }
}

#[cfg(target_os = "linux")]
pub fn apply_netem(
    net: &crate::tunnet::Net,
    conditions: Conditions,
    queue_limit: Option<u32>,
) -> Result<(), String> {
    use crate::resilience::netns::sh;
    for (index, client) in net.clients.iter().enumerate() {
        let peer = format!("c{index}");
        for (ns, dev) in [(&client.name, "eth0"), (&net.server.name, peer.as_str())] {
            // Model packets after segmentation; otherwise loss can hit a
            // whole offloaded batch and rate accounts for too few headers.
            sh(
                "ip",
                &[
                    "netns",
                    "exec",
                    ns,
                    "ethtool",
                    "-K",
                    dev,
                    "tso",
                    "off",
                    "gso",
                    "off",
                    "gro",
                    "off",
                    "tx-udp-segmentation",
                    "off",
                ],
            )?;
            let args = netem_args(ns, dev, conditions, queue_limit);
            let args: Vec<_> = args.iter().map(String::as_str).collect();
            sh("ip", &args)?;
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn netem_args(ns: &str, dev: &str, c: Conditions, queue_limit: Option<u32>) -> Vec<String> {
    let mut args = [
        "netns", "exec", ns, "tc", "qdisc", "add", "dev", dev, "root", "netem",
    ]
    .map(str::to_owned)
    .to_vec();
    if let Some(limit) = queue_limit {
        args.extend(["limit".into(), limit.to_string()]);
    }
    if c.rtt_ms != 0 {
        args.extend(["delay".into(), format!("{}us", u64::from(c.rtt_ms) * 500)]);
        if c.jitter_ms != 0 {
            args.push(format!("{}us", u64::from(c.jitter_ms) * 500));
        }
    }
    if c.loss_bp != 0 {
        args.extend(["loss".into(), format!("{:.2}%", c.loss_percent())]);
    }
    if c.rate_mbps != 0 {
        args.extend(["rate".into(), format!("{}mbit", c.rate_mbps)]);
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_and_custom_conditions() {
        for (preset, custom) in [
            ("lan", "0,0,0,0"),
            ("cross-border", "80,0,0.50,0"),
            ("lossy", "150,20,3,0"),
            ("wifi", "8,3,0.1,200"),
            ("mobile", "60,30,1,50"),
        ] {
            assert_eq!(preset.parse::<Conditions>(), custom.parse::<Conditions>());
            assert!(preset.parse::<Conditions>().is_ok());
        }
        #[cfg(target_os = "linux")]
        {
            for ordered in ["wifi", "mobile"] {
                assert!(ordered.parse::<Conditions>().unwrap().rate_orders_jitter());
            }
            assert!(!"lossy".parse::<Conditions>().unwrap().rate_orders_jitter());
        }
        for invalid in [
            "40,0",
            "40,41,1,0",
            "40,0,100,0",
            "40,0,0.001,0",
            "40,0,2,-1",
            "40,0,NaN,0",
        ] {
            assert!(invalid.parse::<Conditions>().is_err(), "{invalid}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn netem_uses_one_way_delay() {
        let args = netem_args(
            "rlrz-42-t-s",
            "c0",
            "mobile".parse().unwrap(),
            Some(TUN_NETEM_LIMIT),
        );
        assert_eq!(
            args.join(" "),
            "netns exec rlrz-42-t-s tc qdisc add dev c0 root netem limit 10000 delay 30000us 15000us loss 1.00% rate 50mbit"
        );
    }
}
