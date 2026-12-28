//! Linux system network changes: routes through the TUN interface, the
//! default route, `strict_route`, and reverting journaled changes.
use super::{
    netlink::{Netlink, select_default},
    nft::{OwnedTable, TABLE},
};
use crate::{
    Iface,
    error::Error,
    interfaces::name_of,
    journal::{Change, EntryId, Journal, RuleAction, RuleSpec},
    monitor::{DefaultInterface, DefaultRoutes},
    resolv_conf,
    strict_route::StrictRouteConfig,
};
use ipnet::IpNet;
use std::{fmt, io, net::IpAddr};

/// Priority of the `strict_route` rules: after the local table (0), before
/// the main table (32766).
const RULE_PRIORITY: u32 = 9000;

/// Adds and deletes routes through a TUN interface.
pub(crate) struct RouteSocket {
    nl: Netlink,
}

impl fmt::Debug for RouteSocket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RouteSocket")
    }
}

impl RouteSocket {
    pub(crate) fn open() -> io::Result<Self> {
        Ok(Self {
            nl: Netlink::open()?,
        })
    }

    pub(crate) fn add(&mut self, iface: &Iface, net: IpNet) -> Result<(), Error> {
        match self.nl.add_route(iface.index, net) {
            Ok(()) => Ok(()),
            Err(err) if err.raw_os_error() == Some(libc::EEXIST) => {
                let family = match net {
                    IpNet::V4(_) => libc::AF_INET,
                    IpNet::V6(_) => libc::AF_INET6,
                } as u8;
                let routes = self
                    .nl
                    .routes(family)
                    .map_err(Error::at("read the routing table"))?;
                let ours = routes.iter().any(|r| {
                    r.table == 254
                        && r.dst_len == net.prefix_len()
                        && r.dst.unwrap_or(unspecified(&net)) == net.network()
                        && r.oif == Some(iface.index)
                });
                if ours {
                    Ok(())
                } else {
                    Err(Error::Conflict(format!(
                        "the main routing table already has a route to {net} through another interface"
                    )))
                }
            }
            Err(err) => Err(Error::sys("add a route", err)),
        }
    }

    pub(crate) fn delete(&mut self, iface: &Iface, net: IpNet) -> io::Result<()> {
        self.nl.delete_route(iface.index, net)
    }
}

fn unspecified(net: &IpNet) -> IpAddr {
    match net {
        IpNet::V4(_) => IpAddr::from([0u8; 4]),
        IpNet::V6(_) => IpAddr::from([0u8; 16]),
    }
}

pub(crate) fn route_prefixes(exclude: &[u32]) -> io::Result<Option<Vec<IpNet>>> {
    let mut nl = Netlink::open()?;
    let mut nets = Vec::new();
    for family in [libc::AF_INET, libc::AF_INET6] {
        for route in nl.routes(family as u8)? {
            if route.dst_len == 0 || route.oif.is_some_and(|oif| exclude.contains(&oif)) {
                continue;
            }
            if let Some(dst) = route.dst
                && let Ok(net) = IpNet::new(dst, route.dst_len)
            {
                nets.push(net.trunc());
            }
        }
    }
    Ok(Some(nets))
}

pub(crate) fn interface_routes(index: u32, v6: bool) -> io::Result<Vec<IpNet>> {
    let (family, unspecified) = if v6 {
        (libc::AF_INET6, IpAddr::from([0u8; 16]))
    } else {
        (libc::AF_INET, IpAddr::from([0u8; 4]))
    };
    Ok(Netlink::open()?
        .routes(family as u8)?
        .into_iter()
        .filter(|route| route.table == 254 && route.oif == Some(index))
        .filter_map(|route| IpNet::new(route.dst.unwrap_or(unspecified), route.dst_len).ok())
        .collect())
}

pub(crate) fn default_routes(exclude: &[u32]) -> io::Result<DefaultRoutes> {
    let mut nl = Netlink::open()?;
    let pick = |routes: Vec<_>| {
        select_default(&routes, exclude).map(|(index, gateway)| DefaultInterface {
            index,
            name: name_of(index).unwrap_or_default(),
            gateway,
        })
    };
    Ok(DefaultRoutes {
        ipv4: pick(nl.routes(libc::AF_INET as u8)?),
        ipv6: pick(nl.routes(libc::AF_INET6 as u8)?),
        ..DefaultRoutes::default()
    })
}

/// The link-layer address the neighbor table holds for `address` on
/// interface `index` (rtnetlink, which needs no privileges). Reads the table
/// only: nothing is sent to resolve a missing entry.
pub(crate) fn neighbor(index: u32, address: IpAddr) -> io::Result<Option<Vec<u8>>> {
    let family = match address {
        IpAddr::V4(_) => libc::AF_INET,
        IpAddr::V6(_) => libc::AF_INET6,
    };
    Ok(Netlink::open()?
        .neighbors(family as u8)?
        .into_iter()
        .find(|n| n.index == index && n.address == address)
        .map(|n| n.link))
}

/// The kind of the interface named `name`, from `/sys/class/net`.
pub(crate) fn link_kind(name: &str) -> crate::LinkKind {
    link_kind_in(std::path::Path::new("/sys/class/net"), name)
}

fn link_kind_in(root: &std::path::Path, name: &str) -> crate::LinkKind {
    use crate::LinkKind;
    // A name with a separator would leave the directory.
    if name.is_empty() || name.contains('/') || name == "." || name == ".." {
        return LinkKind::Other;
    }
    let dir = root.join(name);
    let devtype = std::fs::read_to_string(dir.join("uevent"))
        .ok()
        .and_then(|uevent| {
            uevent
                .lines()
                .find_map(|l| l.strip_prefix("DEVTYPE=").map(str::to_owned))
        });
    if dir.join("wireless").exists()
        || dir.join("phy80211").exists()
        || devtype.as_deref() == Some("wlan")
    {
        return LinkKind::Wifi;
    }
    if devtype.as_deref() == Some("wwan") {
        return LinkKind::Cellular;
    }
    // ARPHRD_ETHER: Ethernet and what is built on it (bridges, bonds, VLANs).
    match std::fs::read_to_string(dir.join("type")).map(|t| t.trim().to_owned()) {
        Ok(t) if t == "1" => LinkKind::Wired,
        _ => LinkKind::Other,
    }
}

/// The `strict_route` blocks: journaled `unreachable` rules and an owned
/// nftables table.
pub(crate) struct Strict {
    journal: Journal,
    rules: Vec<(EntryId, RuleSpec)>,
    table: Option<OwnedTable>,
}

impl fmt::Debug for Strict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Strict")
            .field("rules", &self.rules)
            .field("table", &self.table)
            .finish()
    }
}

impl Strict {
    pub(crate) fn install(
        iface: &Iface,
        config: &StrictRouteConfig,
        journal: &Journal,
    ) -> Result<Self, Error> {
        // On failure, dropping `this` removes what was installed.
        let mut this = Self {
            journal: journal.clone(),
            rules: Vec::new(),
            table: None,
        };
        this.add_rules(config)?;
        let table = OwnedTable::create(iface.index, config.bypass_mark).map_err(table_error)?;
        this.table = Some(table);
        Ok(this)
    }

    /// Changes the blocks to `config` without a gap: rules that are new are
    /// added first, the nftables rules are replaced in one transaction, and
    /// only then are rules that are no longer wanted deleted.
    pub(crate) fn update(
        &mut self,
        iface: &Iface,
        config: &StrictRouteConfig,
    ) -> Result<(), Error> {
        self.add_rules(config)?;
        match &mut self.table {
            Some(table) => table
                .replace(iface.index, config.bypass_mark)
                .map_err(Error::at("replace the nftables rules"))?,
            None => {
                self.table =
                    Some(OwnedTable::create(iface.index, config.bypass_mark).map_err(table_error)?)
            }
        }
        let wanted = wanted_rules(config);
        let stale: Vec<(EntryId, RuleSpec)> = self
            .rules
            .iter()
            .filter(|(_, rule)| !wanted.contains(rule))
            .copied()
            .collect();
        if stale.is_empty() {
            return Ok(());
        }
        let mut nl = Netlink::open().map_err(Error::at("open a netlink socket"))?;
        for (id, rule) in stale {
            nl.delete_rule(&rule)
                .map_err(Error::at("delete a routing rule"))?;
            self.rules.retain(|(i, _)| *i != id);
            self.journal.forget(id)?;
        }
        Ok(())
    }

    /// Adds the wanted rules that are not installed yet, each journaled
    /// first.
    fn add_rules(&mut self, config: &StrictRouteConfig) -> Result<(), Error> {
        let missing: Vec<RuleSpec> = wanted_rules(config)
            .into_iter()
            .filter(|rule| !self.rules.iter().any(|(_, r)| r == rule))
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        let mut nl = Netlink::open().map_err(Error::at("open a netlink socket"))?;
        for rule in missing {
            let id = self.journal.record(Change::IpRule(rule))?;
            if let Err(err) = nl.add_rule(&rule) {
                let _ = self.journal.forget(id);
                return Err(Error::sys("add a routing rule", err));
            }
            self.rules.push((id, rule));
        }
        Ok(())
    }
}

/// The `unreachable` rules for the families not routed into the TUN.
fn wanted_rules(config: &StrictRouteConfig) -> Vec<RuleSpec> {
    [(4, config.families.ipv4), (6, config.families.ipv6)]
        .into_iter()
        .filter(|(_, routed)| !routed)
        .map(|(family, _)| RuleSpec {
            family,
            priority: RULE_PRIORITY,
            action: RuleAction::Unreachable,
            unless_mark: config.bypass_mark,
        })
        .collect()
}

fn table_error(err: io::Error) -> Error {
    match err.raw_os_error() {
        Some(libc::EEXIST) => Error::Conflict(format!(
            "an nftables table `inet {TABLE}` already exists (another Rivulet instance?)"
        )),
        // No nf_tables, or no owner flag (before Linux 5.12).
        Some(libc::EOPNOTSUPP | libc::EPROTONOSUPPORT | libc::ENOENT) => {
            Error::Unsupported("strict_route without nf_tables owner tables (Linux 5.12)")
        }
        _ => Error::sys("create the nftables table", err),
    }
}

impl Strict {
    pub(crate) fn adopt(
        _iface: &Iface,
        ticket: &crate::StrictTicket,
        table: Option<std::os::fd::OwnedFd>,
        journal: &Journal,
    ) -> Result<Self, Error> {
        if ticket.table != table.is_some() {
            return Err(Error::InvalidConfig(
                "the nftables table's socket did not come with strict_route".into(),
            ));
        }
        Ok(Self {
            journal: journal.clone(),
            rules: ticket.rules.clone(),
            table: table.map(OwnedTable::from_fd),
        })
    }

    pub(crate) fn ticket(&self) -> io::Result<(crate::StrictTicket, Option<std::os::fd::OwnedFd>)> {
        let fd = self.table.as_ref().map(OwnedTable::duplicate).transpose()?;
        Ok((
            crate::StrictTicket {
                rules: self.rules.clone(),
                table: fd.is_some(),
                macos: None,
            },
            fd,
        ))
    }

    pub(crate) fn disarm(mut self) {
        self.rules.clear();
        // Closing this descriptor leaves the table to the adopted one.
        self.table = None;
    }

    pub(crate) fn remove(&mut self) -> Result<(), Error> {
        self.table = None;
        if self.rules.is_empty() {
            return Ok(());
        }
        let mut nl = Netlink::open().map_err(Error::at("open a netlink socket"))?;
        while let Some(&(id, rule)) = self.rules.last() {
            nl.delete_rule(&rule)
                .map_err(Error::at("delete a routing rule"))?;
            self.rules.pop();
            self.journal.forget(id)?;
        }
        Ok(())
    }
}

impl Drop for Strict {
    fn drop(&mut self) {
        let _ = self.remove();
    }
}

/// Undoes a journaled change.
pub(crate) fn revert(change: &Change) -> io::Result<()> {
    match change {
        Change::IpRule(rule) => Netlink::open()?.delete_rule(rule),
        Change::ResolvConf { path, original } => resolv_conf::restore(path, original),
        // Of other systems; nothing of the kind exists here.
        Change::ScopedDefault { .. }
        | Change::SystemProxy { .. }
        | Change::MacStrict(_)
        | Change::MtuRoute { .. }
        | Change::FirewallRule { .. } => Ok(()),
    }
}

pub(crate) fn add_mtu_route(
    _: IpAddr,
    _: u32,
    _: &str,
    _: Option<IpAddr>,
    _: u32,
) -> io::Result<bool> {
    Ok(false)
}

pub(crate) fn delete_mtu_route(_: IpAddr, _: u32) -> io::Result<()> {
    Ok(())
}

pub(crate) fn add_scoped_default(_: u32, _: &str, _: Option<IpAddr>, _: bool) -> io::Result<bool> {
    Ok(false)
}

pub(crate) fn delete_scoped_default(_: u32, _: bool) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_kinds_from_sysfs() {
        use crate::LinkKind;
        let root = tempfile::tempdir().unwrap();
        let link = |name: &str, files: &[(&str, &str)], dirs: &[&str]| {
            let dir = root.path().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            for (file, text) in files {
                std::fs::write(dir.join(file), text).unwrap();
            }
            for sub in dirs {
                std::fs::create_dir_all(dir.join(sub)).unwrap();
            }
        };
        link(
            "wlan0",
            &[
                ("type", "1\n"),
                ("uevent", "DEVTYPE=wlan\nINTERFACE=wlan0\n"),
            ],
            &[],
        );
        link("wlp2s0", &[("type", "1\n")], &["wireless"]);
        link(
            "wwan0",
            &[("type", "65534\n"), ("uevent", "DEVTYPE=wwan\n")],
            &[],
        );
        link(
            "eth0",
            &[("type", "1\n"), ("uevent", "INTERFACE=eth0\n")],
            &[],
        );
        link(
            "br0",
            &[("type", "1\n"), ("uevent", "DEVTYPE=bridge\n")],
            &[],
        );
        link("tun0", &[("type", "65534\n")], &[]);
        let kind = |name| link_kind_in(root.path(), name);
        assert_eq!(kind("wlan0"), LinkKind::Wifi);
        assert_eq!(kind("wlp2s0"), LinkKind::Wifi);
        assert_eq!(kind("wwan0"), LinkKind::Cellular);
        assert_eq!(kind("eth0"), LinkKind::Wired);
        assert_eq!(kind("br0"), LinkKind::Wired);
        assert_eq!(kind("tun0"), LinkKind::Other);
        assert_eq!(kind("missing"), LinkKind::Other);
        assert_eq!(kind("../wlan0"), LinkKind::Other);
    }

    /// Reads the neighbor table, only reading it, and compares the default
    /// gateways' entries with what `ip neigh` says.
    #[test]
    fn reads_the_gateways_neighbor_entry() {
        let routes = default_routes(&[]).unwrap();
        for interface in [routes.ipv4.as_ref(), routes.ipv6.as_ref()]
            .into_iter()
            .flatten()
        {
            let Some(gateway) = interface.gateway else {
                continue;
            };
            let found = neighbor(interface.index, gateway).unwrap();
            let Ok(output) = std::process::Command::new("ip")
                .args([
                    "neigh",
                    "show",
                    &gateway.to_string(),
                    "dev",
                    &interface.name,
                ])
                .output()
            else {
                continue;
            };
            let text = String::from_utf8_lossy(&output.stdout);
            // "192.168.5.2 lladdr 52:55:55:12:34:56 REACHABLE"
            let listed: Option<Vec<u8>> = text
                .split_whitespace()
                .skip_while(|w| *w != "lladdr")
                .nth(1)
                .filter(|_| !text.contains("INCOMPLETE") && !text.contains("FAILED"))
                .map(|mac| {
                    mac.split(':')
                        .map(|b| u8::from_str_radix(b, 16).unwrap())
                        .collect()
                });
            assert_eq!(found, listed, "{text}");
        }
    }
}
