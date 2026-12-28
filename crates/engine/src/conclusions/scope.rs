//! What a conclusion on the direct path depends on: the Wi-Fi or wired
//! network itself, or, on cellular data, the carrier and the access network
//! where the device attaches to the carrier's core network. The platform
//! gives the facts; the kernel makes the identifiers.
//!
//! - The carrier: the MCC and MNC the platform reads (Android's
//!   `TelephonyManager.getNetworkOperator()`); otherwise the allocation
//!   the cellular interface's global IPv6 address comes from (its first
//!   [`CARRIER_PREFIX`] bits). Without either it is not known.
//! - The access network: the first [`ACCESS_PREFIX`] bits of that address,
//!   longer than the carrier's: a carrier's regional address pools. A new
//!   address may be another access network.
//!
//! Both prefix lengths wait for measurements on devices; until then
//! cellular conclusions stay in memory
//! ([`super::store::CELLULAR_PERSIST`]).
use rivulet_control::types::{ConclusionScope, NetworkKind};
use std::net::Ipv6Addr;

/// Prefix of the keys of cellular scopes.
pub(crate) const CELLULAR: &str = "cellular/";
/// Bits of the cellular address that tell the carrier, without the
/// platform's MCC and MNC: a provider's allocation. To be verified.
pub(crate) const CARRIER_PREFIX: u8 = 32;
/// Bits of the cellular address that tell the access network. To be
/// verified.
pub(crate) const ACCESS_PREFIX: u8 = 48;

/// The scope of the direct path's conclusions on a network.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Scope {
    /// A Wi-Fi, wired or other local network, by its identifier.
    Local { network: String },
    /// Cellular data: the network identifier every cellular network shares,
    /// with the carrier and the access network when known.
    Cellular {
        network: String,
        carrier: Option<String>,
        access: Option<String>,
    },
}

impl Scope {
    /// The network's identifier.
    pub fn network(&self) -> &str {
        match self {
            Self::Local { network } | Self::Cellular { network, .. } => network,
        }
    }

    pub fn is_cellular(&self) -> bool {
        matches!(self, Self::Cellular { .. })
    }

    /// The carrier, on cellular data, when known.
    pub fn carrier(&self) -> Option<&str> {
        match self {
            Self::Cellular { carrier, .. } => carrier.as_deref(),
            Self::Local { .. } => None,
        }
    }

    /// The key conclusions are kept under; none on cellular data while the
    /// carrier is not known: they then live only as long as the path.
    pub fn key(&self) -> Option<String> {
        match self {
            Self::Local { network } => Some(network.clone()),
            Self::Cellular {
                carrier: Some(carrier),
                access,
                ..
            } => Some(format!(
                "{CELLULAR}{carrier}/{}",
                access.as_deref().unwrap_or("-")
            )),
            Self::Cellular { carrier: None, .. } => None,
        }
    }

    /// The scope a conclusion kept here has: `carrier` for one the carrier
    /// has at its level.
    pub fn public(&self, carrier: bool) -> ConclusionScope {
        match self {
            Self::Local { .. } => ConclusionScope::LocalNetwork,
            Self::Cellular { .. } if carrier => ConclusionScope::Carrier,
            Self::Cellular { .. } => ConclusionScope::Access,
        }
    }

    /// Whether `other` is the same carrier at another access network.
    pub fn other_access(&self, other: &Self) -> bool {
        self.carrier().is_some() && self.carrier() == other.carrier() && self != other
    }
}

/// A local network, by its identifier: for the tests.
#[cfg(test)]
impl From<&str> for Scope {
    fn from(network: &str) -> Self {
        Self::Local {
            network: network.to_owned(),
        }
    }
}

/// The first `bits` of `address`, as text.
fn prefix(address: Ipv6Addr, bits: u8) -> String {
    let net = ipnet::Ipv6Net::new(address, bits)
        .map(|n| n.trunc())
        .unwrap_or_default();
    net.to_string()
}

/// Whether `address` is a global unicast address.
fn global(address: &Ipv6Addr) -> bool {
    // 2000::/3, as providers hand out.
    address.segments()[0] & 0xe000 == 0x2000
}

/// The scope of `network` with the platform's facts: its `kind`, the
/// carrier it reads (MCC and MNC) and the interface's IPv6 prefixes.
pub(crate) fn of(
    network: &str,
    kind: NetworkKind,
    carrier: Option<&str>,
    ipv6: &[ipnet::Ipv6Net],
) -> Scope {
    if kind != NetworkKind::Cellular {
        return Scope::Local {
            network: network.to_owned(),
        };
    }
    let address = ipv6.iter().map(|n| n.addr()).find(global);
    let carrier = carrier
        .filter(|c| !c.is_empty())
        .map(str::to_owned)
        .or_else(|| address.map(|a| prefix(a, CARRIER_PREFIX)));
    Scope::Cellular {
        network: network.to_owned(),
        carrier,
        access: address.map(|a| prefix(a, ACCESS_PREFIX)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v6(text: &str) -> Vec<ipnet::Ipv6Net> {
        vec![text.parse().unwrap()]
    }

    #[test]
    fn cellular_scopes_by_carrier_and_access() {
        let wifi = of(
            "home",
            NetworkKind::Wifi,
            Some("46000"),
            &v6("2001:db8:1::/64"),
        );
        assert_eq!(wifi.key().as_deref(), Some("home"));
        assert_eq!(wifi.public(false), ConclusionScope::LocalNetwork);
        // The platform's carrier, and the address's access network.
        let a = of(
            "cell",
            NetworkKind::Cellular,
            Some("46000"),
            &v6("2409:8a00:1:2::/64"),
        );
        assert_eq!(a.key().as_deref(), Some("cellular/46000/2409:8a00:1::/48"));
        let b = of(
            "cell",
            NetworkKind::Cellular,
            Some("46000"),
            &v6("2409:8a00:9:2::/64"),
        );
        assert!(a.other_access(&b) && !a.other_access(&a));
        // Without the platform's, the address's allocation is the carrier.
        let ios = of(
            "cell",
            NetworkKind::Cellular,
            None,
            &v6("2409:8a00:1:2::/64"),
        );
        assert_eq!(ios.carrier(), Some("2409:8a00::/32"));
        // Link-local addresses tell nothing; without a carrier nothing is
        // kept.
        let none = of("cell", NetworkKind::Cellular, None, &v6("fe80::1/64"));
        assert_eq!(none.key(), None);
        // A carrier without IPv6 is one access network.
        let v4 = of("cell", NetworkKind::Cellular, Some("46000"), &[]);
        assert_eq!(v4.key().as_deref(), Some("cellular/46000/-"));
    }
}
