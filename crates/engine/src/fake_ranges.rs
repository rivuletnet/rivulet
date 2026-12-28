//! Local address inventory for inferred and explicitly configured FakeIP prefixes.
use crate::{
    Snapshot,
    engine::{Env, Inner},
    tun::address::{first_free, overlaps},
};
use ipnet::IpNet;
use rivulet_config::{ComponentSettings, Config};
use rivulet_control::{
    Event, Reason,
    types::{
        ConfigFact, Empty, FactBasis, FactInference, FactScope, FactSource, FactStatus, FactValue,
    },
};
use rivulet_dns::FakeIpRanges;
use serde_json::{Value, json};
use std::collections::BTreeSet;

const V4: &[&str] = &[
    rivulet_dns::DEFAULT_INET4_RANGE,
    "10.252.0.0/15",
    "172.28.0.0/15",
    "10.248.0.0/15",
];
const V6: &[&str] = &[
    rivulet_dns::DEFAULT_INET6_RANGE,
    "fd31:7269:7601::/48",
    "fd5b:8ac3:1401::/48",
    "fda7:22c4:9b01::/48",
];

fn choose(occupied: &[IpNet]) -> (FakeIpRanges, BTreeSet<IpNet>) {
    let mut avoided = BTreeSet::new();
    let inet4 = first_free(V4, occupied, &mut avoided)
        .and_then(|n| if let IpNet::V4(v) = n { Some(v) } else { None });
    let inet6 = first_free(V6, occupied, &mut avoided)
        .and_then(|n| if let IpNet::V6(v) = n { Some(v) } else { None });
    (FakeIpRanges { inet4, inet6 }, avoided)
}

impl Env {
    pub(crate) fn initial_fake_ranges(&self, config: &Config) -> Result<(), crate::EngineError> {
        if !config.has_dns_servers() {
            let occupied = self.fake_inventory(None)?;
            self.network
                .destination_pool
                .select_ranges(choose(&occupied).0);
        }
        Ok(())
    }

    fn fake_inventory(&self, snapshot: Option<&Snapshot>) -> std::io::Result<Vec<IpNet>> {
        let routes = match snapshot {
            Some(s) => self.current_tun_prefixes(s)?,
            None => self.initial_prefixes()?,
        };
        Ok(routes.unwrap_or_default())
    }

    pub(crate) fn range_fact(&self, snapshot: &Snapshot, preview: bool) -> ConfigFact {
        let inventory = self.fake_inventory(Some(snapshot));
        let (suggested, avoided) = choose(inventory.as_deref().unwrap_or_default());
        let actual = if preview {
            suggested
        } else {
            self.network.destination_pool.ranges().unwrap_or(suggested)
        };
        let basis = avoided
            .iter()
            .map(|n| FactBasis::NetworkPrefix(n.to_string()))
            .collect();
        let status = match inventory {
            Err(e) => FactStatus::Invalid(Reason::config_tun_inventory_failed(e.to_string())),
            Ok(_) if actual.inet4.is_none() || actual.inet6.is_none() => FactStatus::Invalid(
                Reason::config_fakeip_conflict(avoided.iter().map(ToString::to_string).collect()),
            ),
            _ => FactStatus::Active(Empty {}),
        };
        ConfigFact {
            key: "dns.fakeip_range".into(),
            value: Some(FactValue::List(
                actual.prefixes().map(|n| n.to_string()).collect(),
            )),
            source: FactSource::Derived(FactInference {
                basis,
                reason: Reason::config_fakeip_range(),
            }),
            supersedes: None,
            scope: FactScope::Device,
            status,
        }
    }
}

impl Inner {
    pub(crate) fn refresh_fake_ranges(&self, snap: &Snapshot) {
        if snap.effective.has_dns_servers() {
            return;
        }
        if let Ok(inventory) = self.env.fake_inventory(Some(snap)) {
            let (ranges, _) = choose(&inventory);
            if self.env.network.destination_pool.select_ranges(ranges) {
                self.trim_redemption(ranges);
                self.publish(Event::FakeipChanged(Reason::dns_fakeip_range_changed(
                    ranges.prefixes().map(|n| n.to_string()).collect(),
                )));
            }
        }
    }
}

pub(crate) fn add_conflicts(
    config: &Config,
    record: &mut Value,
    inventory: impl FnOnce() -> std::io::Result<Option<Vec<IpNet>>>,
) {
    let servers = config.components().iter().filter_map(|(id, c)| {
        let ComponentSettings::Protocol(s) = &c.settings else {
            return None;
        };
        Some((&id.tag, rivulet_dns::fakeip_ranges(s)?))
    });
    let mut servers = servers.peekable();
    if servers.peek().is_none() {
        return;
    }
    let Ok(Some(occupied)) = inventory() else {
        return;
    };
    for (tag, ranges) in servers {
        let nets: Vec<_> = ranges.prefixes().collect();
        let overlap: Vec<String> = occupied
            .iter()
            .filter(|p| nets.iter().any(|n| overlaps(n, p)))
            .map(ToString::to_string)
            .collect();
        if overlap.is_empty() {
            continue;
        }
        let message = format!(
            "FakeIP server '{tag}' overlaps existing prefixes: {}",
            overlap.join(", ")
        );
        if record["advisories"].is_null() {
            record["advisories"] = json!([])
        }
        record["advisories"]
            .as_array_mut()
            .unwrap()
            .push(json!({"message":message,"reason":Reason::config_fakeip_conflict(overlap)}));
    }
}
