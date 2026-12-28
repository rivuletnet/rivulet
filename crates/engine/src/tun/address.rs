//! Select interface addresses only when installing or previewing a configuration.
use super::{InheritedTun, TunResource, TunSettings};
use crate::{EngineError, Snapshot, engine::Env};
use ipnet::IpNet;
use rivulet_config::{ComponentId, ComponentSettings, Config};
use rivulet_control::Reason;
use std::collections::BTreeSet;

const V4: [&str; 4] = [
    "172.19.0.1/30",
    "172.30.255.253/30",
    "10.254.255.253/30",
    "192.168.254.253/30",
];
const V6: [&str; 4] = [
    "fdfe:dcba:9876::1/126",
    "fd31:7269:7675::1/126",
    "fd5b:8ac3:14d2::1/126",
    "fda7:22c4:9b06::1/126",
];

pub(super) fn first_pair() -> Vec<String> {
    vec![V4[0].into(), V6[0].into()]
}

#[derive(Clone, Debug)]
pub(crate) struct Selected {
    pub id: ComponentId,
    pub settings: TunSettings,
    pub suggested: Option<Vec<IpNet>>,
    pub avoided: BTreeSet<IpNet>,
    visible: bool,
    pub conflicts: Vec<String>,
}

pub(crate) fn overlaps(a: &IpNet, b: &IpNet) -> bool {
    a.contains(&b.network()) || b.contains(&a.network())
}

pub(crate) fn first_free(
    candidates: &[&str],
    occupied: &[IpNet],
    avoided: &mut BTreeSet<IpNet>,
) -> Option<IpNet> {
    candidates
        .iter()
        .map(|s| s.parse::<IpNet>().expect("fixed address prefix"))
        .find(|net| {
            let mut free = true;
            for collision in occupied.iter().filter(|p| overlaps(net, p)) {
                avoided.insert(*collision);
                free = false;
            }
            free
        })
}

fn conflicts(addresses: &[IpNet], occupied: &[IpNet]) -> Vec<String> {
    occupied
        .iter()
        .filter(|net| addresses.iter().any(|a| overlaps(a, net)))
        .map(ToString::to_string)
        .collect()
}

impl Selected {
    /// What the interface has.
    pub fn addresses(&self) -> &[IpNet] {
        &self.settings.device.addresses
    }

    pub fn reason(&self) -> Reason {
        Reason::config_tun_address(self.visible)
    }

    pub fn live_conflicts(&self, snapshot: &Snapshot, env: &Env) -> std::io::Result<Vec<String>> {
        let occupied = env.current_tun_prefixes(snapshot)?;
        Ok(conflicts(
            self.addresses(),
            occupied.as_deref().unwrap_or_default(),
        ))
    }

    pub fn restart_required(&self, snapshot: &Snapshot) -> Option<String> {
        let previous = snapshot.tun.as_ref()?;
        if self.id != previous.id
            || self.settings.device == previous.settings.device
            || self.settings.device.name.is_none()
            || self.settings.device.name != previous.settings.device.name
        {
            return None;
        }
        let resource = owned_resource(snapshot)?;
        (!resource.is_stopped()).then(|| resource.tun.name().to_owned())
    }

    pub fn addresses_changed(&self, old: Option<&Self>) -> bool {
        old.is_some_and(|old| {
            old.id == self.id && self.settings.device.addresses != old.settings.device.addresses
        })
    }
}

fn owned_resource(snapshot: &Snapshot) -> Option<std::sync::Arc<TunResource>> {
    let selected = snapshot.tun.as_ref()?;
    snapshot
        .components
        .get(&selected.id)?
        .inbound()?
        .handoff()?
        .downcast::<TunResource>()
        .ok()
}

pub(crate) fn select(
    config: &Config,
    inventory: impl FnOnce() -> std::io::Result<Option<Vec<IpNet>>>,
    inherited: Option<&[IpNet]>,
) -> Result<Option<Selected>, EngineError> {
    for (id, comp) in config.components() {
        if let ComponentSettings::Protocol(s) = &comp.settings
            && let Some(settings) = s.downcast_ref::<TunSettings>()
        {
            let occupied = inventory().map_err(EngineError::Io)?;
            return choose(
                id,
                settings,
                comp.raw().get("address").is_some(),
                occupied.as_deref(),
                inherited,
            )
            .map(Some);
        }
    }
    Ok(None)
}

fn choose(
    id: &ComponentId,
    settings: &TunSettings,
    explicit: bool,
    inventory: Option<&[IpNet]>,
    inherited: Option<&[IpNet]>,
) -> Result<Selected, EngineError> {
    let occupied = inventory.unwrap_or_default();
    let mut avoided = BTreeSet::new();
    let v4 = first_free(&V4, occupied, &mut avoided);
    let v6 = first_free(&V6, occupied, &mut avoided);
    let suggested = v4.zip(v6).map(|(v4, v6)| vec![v4, v6]);
    let mut settings = settings.clone();
    if !explicit {
        // An upgrade adopts the existing interface, including its addresses.
        let chosen = inherited.or(suggested.as_deref()).ok_or_else(|| {
            EngineError::InvalidRequest(format!(
                "no free TUN {} prefix for '{}'; set address explicitly",
                if v4.is_none() { "IPv4" } else { "IPv6" },
                id.tag
            ))
        })?;
        settings.device.addresses = chosen.to_vec();
        if settings.system_dns {
            settings.dns_servers = chosen.iter().filter_map(super::next_in_subnet).collect();
        }
    }
    Ok(Selected {
        id: id.clone(),
        conflicts: conflicts(&settings.device.addresses, occupied),
        settings,
        suggested,
        avoided,
        visible: inventory.is_some(),
    })
}

impl Env {
    pub(crate) fn current_tun_prefixes(
        &self,
        snapshot: &Snapshot,
    ) -> std::io::Result<Option<Vec<IpNet>>> {
        let resource = owned_resource(snapshot).or_else(|| self.capture.grace_resource());
        self.tun_prefixes(resource.as_ref().map(|r| r.tun.index()))
    }

    pub(crate) fn tun_prefixes(&self, exclude: Option<u32>) -> std::io::Result<Option<Vec<IpNet>>> {
        if let Some(platform) = &self.options.platform
            && let Some(reported) = platform.prefixes.read().unwrap().as_ref()
        {
            return Ok(Some(reported.clone()));
        }
        rivulet_tun::occupied_prefixes(exclude)
    }

    fn inherited_tun(&self) -> Option<std::sync::Arc<InheritedTun>> {
        self.inherited
            .lock()
            .unwrap()
            .values()
            .find_map(|r| r.clone().downcast::<InheritedTun>().ok())
    }
    pub(crate) fn initial_prefixes(&self) -> std::io::Result<Option<Vec<IpNet>>> {
        self.tun_prefixes(self.inherited_tun().as_ref().map(|r| r.tun.index()))
    }

    pub(crate) fn select_tun(
        &self,
        config: &Config,
        current: Option<&Snapshot>,
    ) -> Result<Option<Selected>, EngineError> {
        if let Some(snapshot) = current {
            return select(config, || self.current_tun_prefixes(snapshot), None);
        }
        let inherited = self.inherited_tun();
        select(
            config,
            || self.tun_prefixes(inherited.as_ref().map(|r| r.tun.index())),
            inherited.as_ref().map(|r| r.device.addresses.as_slice()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_core::{component::ComponentKind, tag::Tag};

    #[test]
    fn candidates_are_ordered_independently_per_family() {
        let id = ComponentId {
            kind: ComponentKind::Inbound,
            tag: Tag::new("vpn").unwrap(),
        };
        let settings = super::super::parse(&serde_json::json!({"system_dns": true})).unwrap();
        let routes = ["fdfe:dcba:9876::2/128", "10.0.0.0/8"].map(|s| s.parse().unwrap());
        let chosen = choose(&id, &settings, false, Some(&routes), None).unwrap();
        assert_eq!(chosen.settings.device.addresses[0].to_string(), V4[0]);
        assert_eq!(chosen.settings.device.addresses[1].to_string(), V6[1]);
        assert_eq!(chosen.avoided, BTreeSet::from([routes[0]]));
        let hidden = choose(&id, &settings, false, None, None).unwrap();
        assert_eq!(hidden.reason().params["route_table_visible"], false);
        assert_eq!(hidden.settings.device.addresses, settings.device.addresses);

        let exhausted = V4.map(|s| s.parse::<IpNet>().unwrap().trunc());
        assert!(choose(&id, &settings, false, Some(&exhausted), None).is_err());
        let explicit = choose(&id, &settings, true, Some(&exhausted), None).unwrap();
        assert!(explicit.suggested.is_none());
        assert_eq!(
            explicit.settings.device.addresses,
            settings.device.addresses
        );
    }
}
