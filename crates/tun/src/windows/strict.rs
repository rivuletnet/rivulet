//! `strict_route`: filters that go away with the process.
use crate::{Error, Iface, Journal, StrictRouteConfig, StrictTicket};
use rivulet_core::fd::OwnedFd;
use rivulet_windows::{
    adapter,
    wfp::{Filters, Match, Rule},
};
use std::{io, net::IpAddr, path::PathBuf};

#[derive(Debug)]
pub(crate) struct Strict {
    /// `None` once removed.
    filters: Option<Filters>,
    families: crate::Families,
}

const TCP: u8 = 6;
const UDP: u8 = 17;

/// What may leave around the TUN interface: Rivulet's own connections, those
/// within the computer, and in a family the TUN does not carry what an
/// interface needs to work on its link.
fn rules(luid: u64, own: PathBuf, config: &StrictRouteConfig) -> Vec<Rule> {
    let mut rules = Vec::new();
    for (v6, carried) in [(false, config.families.ipv4), (true, config.families.ipv6)] {
        let mut rule = |allow, of: Vec<Match>| rules.push(Rule { allow, v6, of });
        rule(true, vec![Match::Program(own.clone())]);
        rule(true, vec![Match::Loopback]);
        rule(true, vec![Match::Interface(luid)]);
        for protocol in [TCP, UDP] {
            rule(
                false,
                vec![Match::Protocol(protocol), Match::RemotePort(53)],
            );
        }
        if carried {
            continue;
        }
        if v6 {
            for link in ["fe80::", "ff02::"] {
                let link: IpAddr = link.parse().expect("an address");
                let prefix = if link.is_multicast() { 16 } else { 10 };
                rule(true, vec![Match::Remote(link, prefix)]);
            }
        } else {
            // DHCP, or the lease runs out.
            rule(true, vec![Match::Protocol(UDP), Match::RemotePort(67)]);
        }
        rule(false, Vec::new());
    }
    rules
}

impl Strict {
    pub(crate) fn install(
        iface: &Iface,
        config: &StrictRouteConfig,
        _: &Journal,
    ) -> Result<Self, Error> {
        let filters =
            Filters::new("Rivulet strict_route").map_err(Error::at("open the firewall engine"))?;
        let mut strict = Self {
            filters: Some(filters),
            families: config.families,
        };
        strict.update(iface, config)?;
        Ok(strict)
    }
    pub(crate) fn update(
        &mut self,
        iface: &Iface,
        config: &StrictRouteConfig,
    ) -> Result<(), Error> {
        let Some(filters) = &mut self.filters else {
            return Ok(());
        };
        self.families = config.families;
        let own = std::env::current_exe().map_err(Error::at("find the own executable"))?;
        let luid = adapter::luid(iface.index).map_err(Error::at("find the TUN interface"))?;
        filters
            .set(&rules(luid, own, config))
            .map_err(Error::at("block traffic around the TUN interface"))
    }
    pub(crate) fn remove(&mut self) -> Result<(), Error> {
        self.filters = None;
        Ok(())
    }
    pub(crate) fn adopt(
        iface: &Iface,
        ticket: &StrictTicket,
        _: Option<OwnedFd>,
        journal: &Journal,
    ) -> Result<Self, Error> {
        let (ipv4, ipv6) = ticket
            .windows
            .ok_or_else(|| Error::InvalidConfig("missing strict route families".into()))?;
        Self::install(
            iface,
            &StrictRouteConfig::new(crate::Families { ipv4, ipv6 }),
            journal,
        )
    }
    pub(crate) fn ticket(&self) -> io::Result<(StrictTicket, Option<OwnedFd>)> {
        Ok((
            StrictTicket {
                windows: Some((self.families.ipv4, self.families.ipv6)),
                ..Default::default()
            },
            None,
        ))
    }
    pub(crate) fn disarm(self) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Families;

    #[test]
    fn a_missing_family_is_blocked_last() {
        let families = Families {
            ipv4: true,
            ..Families::default()
        };
        let rules = rules(7, "own.exe".into(), &StrictRouteConfig::new(families));
        let blocks = |v6| -> Vec<&Rule> {
            rules
                .iter()
                .filter(|rule| rule.v6 == v6 && !rule.allow)
                .collect()
        };
        assert_eq!(blocks(false).len(), 2);
        assert_eq!(blocks(true).len(), 3);
        assert!(blocks(true)[2].of.is_empty());
        assert_eq!(rules.last(), Some(blocks(true)[2]));
    }
}
