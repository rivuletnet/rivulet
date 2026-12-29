//! Names systemd-resolved sends to the servers of one link: the domains a
//! VPN or a company network sets on its interface (`resolvectl domain`).
//! `/run/systemd/resolve/resolv.conf` lists every server without them.
//!
//! Watch resolved's files in `/run/systemd/resolve` and the kernel's route
//! notifications. Read the domains over the system D-Bus on change.
use crate::{block::Resolvers, network::Domains};
use rivulet_dns::LinkServer;
use std::{
    collections::{BTreeMap, BTreeSet},
    net::{IpAddr, Ipv6Addr, SocketAddr, SocketAddrV6},
};

/// A name server of `DNSEx`: link (0 for the system-wide ones), address
/// family, address, port (0 for the usual one) and TLS name.
type Server = (i32, i32, Vec<u8>, u16, String);
/// An entry of `Domains`: link, domain, and whether it is for routing only.
type Domain = (i32, String, bool);

/// The servers by domain. `links` has the names of the links resolved sends
/// queries over now.
fn by_domain(servers: Vec<Server>, domains: Vec<Domain>, links: &BTreeMap<i32, String>) -> Domains {
    let mut found: BTreeMap<String, Vec<LinkServer>> = BTreeMap::new();
    // resolved asks the links of search domains too.
    let domains: BTreeSet<_> = domains
        .into_iter()
        .map(|(link, domain, _)| (domain.trim_end_matches('.').to_ascii_lowercase(), link))
        // `~.` marks a default route, not a split.
        .filter(|(domain, _)| !domain.is_empty())
        .collect();
    for (domain, link) in domains {
        let interface = links.get(&link).cloned();
        if link != 0 && interface.is_none() {
            continue;
        }
        let reached = servers
            .iter()
            .filter(|s| s.0 == link)
            .filter_map(|s| address(s, link))
            .map(|address| LinkServer {
                address,
                interface: interface.clone(),
            });
        found.entry(domain).or_default().extend(reached);
    }
    found.retain(|_, servers| !servers.is_empty());
    found.into_iter().collect()
}

/// The servers of the links in `restricted`, those asked for nothing but
/// their domains: apps' queries to them give away no other names.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn only_for_domains(domains: &Domains, restricted: &BTreeSet<String>) -> Resolvers {
    let servers: BTreeSet<_> = domains
        .iter()
        .flat_map(|(_, servers)| servers)
        .filter(|s| s.address.port() == 53)
        .filter_map(|s| {
            let interface = s.interface.as_ref()?;
            restricted
                .contains(interface)
                .then(|| (interface.clone(), s.address.ip()))
        })
        .collect();
    servers.into_iter().collect()
}

fn address((_, _, bytes, port, _): &Server, link: i32) -> Option<SocketAddr> {
    let port = if *port == 0 { 53 } else { *port };
    if let Ok(v4) = <[u8; 4]>::try_from(bytes.as_slice()) {
        return Some((IpAddr::from(v4), port).into());
    }
    let v6 = Ipv6Addr::from(<[u8; 16]>::try_from(bytes.as_slice()).ok()?);
    let scope = if v6.is_unicast_link_local() {
        u32::try_from(link).ok()?
    } else {
        0
    };
    Some(SocketAddrV6::new(v6, port, 0, scope).into())
}

#[cfg(target_os = "linux")]
pub(crate) use linux::watch;

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use crate::{engine::Inner, network::SYSTEM_SOURCE};
    use std::{path::PathBuf, sync::Weak, time::Duration};
    use zbus::{Connection, OwnedObjectPath, Type, as_variant};

    const DESTINATION: &str = "org.freedesktop.resolve1";
    const PATH: &str = "/org/freedesktop/resolve1";
    const MANAGER: &str = "org.freedesktop.resolve1.Manager";
    const LINK: &str = "org.freedesktop.resolve1.Link";
    /// `ScopesMask`: the link is used for unicast DNS.
    const UNICAST: u64 = 1;
    /// resolved writes several files for one change, and a change often
    /// comes in several calls (servers, then domains).
    const SETTLE: Duration = Duration::from_millis(100);
    /// After a read that failed, as while resolved restarts.
    const RETRIES: [Duration; 3] = [
        Duration::from_millis(250),
        Duration::from_millis(750),
        Duration::from_secs(2),
    ];
    const TIMEOUT: Duration = Duration::from_secs(2);

    /// Keeps [`SYSTEM_SOURCE`]'s domains as resolved has them.
    pub(crate) async fn watch(engine: Weak<Inner>) {
        let Some((stop, mut networks, routes)) = engine.upgrade().map(|inner| {
            let network = &inner.env.network;
            (
                inner.env.root.clone(),
                network.announced.subscribe(),
                network.recheck_dns.clone(),
            )
        }) else {
            return;
        };
        let follow = async {
            let Ok(mut files) = crate::watch::FileWatch::new() else {
                return;
            };
            // Watch the directory even when the file contents stay the same.
            let watched = [PathBuf::from("/run/systemd/resolve/resolv.conf")];
            loop {
                // Before reading, so that a change meanwhile is not missed.
                let _ = files.watch(&watched);
                let (domains, resolvers) = current().await;
                let has_links = domains
                    .iter()
                    .any(|(_, servers)| servers.iter().any(|server| server.interface.is_some()));
                {
                    let Some(inner) = engine.upgrade() else {
                        return;
                    };
                    inner
                        .env
                        .dns_cache
                        .update_network(|| SYSTEM_SOURCE.set_domains(domains));
                    inner
                        .refresh_block(move |blocker| blocker.set_resolvers(resolvers))
                        .await;
                }
                tokio::select! {
                    changed = files.changed() => if changed.is_err() { return },
                    // resolved 255 drops a removed link from D-Bus without
                    // rewriting resolv.conf. The default route may not move.
                    () = routes.notified(), if has_links => {}
                    // A link may have come into use; resolved's directory
                    // may be new.
                    changed = networks.recv() => {
                        if matches!(changed, Err(tokio::sync::broadcast::error::RecvError::Closed)) {
                            return;
                        }
                    }
                }
                tokio::time::sleep(SETTLE).await;
            }
        };
        tokio::select! {
            () = follow => {}
            () = stop.cancelled() => {}
        }
    }

    async fn current() -> (Domains, Resolvers) {
        for delay in [None].into_iter().chain(RETRIES.map(Some)) {
            if let Some(delay) = delay {
                tokio::time::sleep(delay).await;
            }
            if !rivulet_tun::resolved_manages_dns() {
                break;
            }
            if let Ok(Ok(read)) = tokio::time::timeout(TIMEOUT, read()).await {
                return read;
            }
        }
        Default::default()
    }

    async fn read() -> zbus::Result<(Domains, Resolvers)> {
        let connection = Connection::system().await?;
        // A call would start resolved.
        let bus = zbus::fdo::DBusProxy::new(&connection).await?;
        if !bus.name_has_owner(DESTINATION.try_into()?).await? {
            return Err(zbus::fdo::Error::NameHasNoOwner(DESTINATION.into()).into());
        }
        let domains: Vec<Domain> = get(&connection, PATH, MANAGER, "Domains").await?;
        if domains.is_empty() {
            return Ok(Default::default());
        }
        let servers: Vec<Server> = get(&connection, PATH, MANAGER, "DNSEx").await?;
        let mut links = BTreeMap::new();
        let mut restricted = BTreeSet::new();
        for link in domains.iter().map(|d| d.0).collect::<BTreeSet<_>>() {
            let Some(name) = u32::try_from(link)
                .ok()
                .filter(|link| *link != 0)
                .and_then(rivulet_tun::interface_name)
            else {
                continue;
            };
            let path = connection
                .call_method(Some(DESTINATION), PATH, Some(MANAGER), "GetLink", &(link,))
                .await;
            // The link may be gone by now.
            let Ok(path) = path else { continue };
            let path: OwnedObjectPath = path.body().deserialize()?;
            let scopes: u64 = get(&connection, path.as_str(), LINK, "ScopesMask").await?;
            if scopes & UNICAST == 0 {
                continue;
            }
            if !get::<bool>(&connection, path.as_str(), LINK, "DefaultRoute").await? {
                restricted.insert(name.clone());
            }
            links.insert(link, name);
        }
        let domains = by_domain(servers, domains, &links);
        let resolvers = only_for_domains(&domains, &restricted);
        Ok((domains, resolvers))
    }

    async fn get<T>(
        connection: &Connection,
        path: &str,
        interface: &str,
        property: &str,
    ) -> zbus::Result<T>
    where
        T: serde::de::DeserializeOwned + Type,
    {
        let reply = connection
            .call_method(
                Some(DESTINATION),
                path,
                Some("org.freedesktop.DBus.Properties"),
                "Get",
                &(interface, property),
            )
            .await?;
        let body = reply.body();
        let value: as_variant::Deserialize<'_, T> = body.deserialize()?;
        Ok(value.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_in_use_serve_their_domains() {
        let v4 = |link, last| (link, 2, vec![10, 0, 0, last], 0, String::new());
        let servers = vec![
            v4(0, 1),
            v4(2, 2),
            v4(3, 3),
            v4(4, 4),
            (3, 2, vec![10, 0, 0, 33], 5353, "dns.corp.test".into()),
            (
                3,
                10,
                "fe80::1".parse::<Ipv6Addr>().unwrap().octets().into(),
                0,
                String::new(),
            ),
            (3, 2, vec![1, 2], 0, String::new()),
        ];
        let domain = |link, name: &str, only| (link, name.to_owned(), only);
        let domains = vec![
            domain(0, "global.test", true),
            domain(2, "home.test", false),
            domain(2, ".", true),
            domain(2, "both.test", true),
            domain(3, "Corp.Test.", true),
            domain(3, "both.test", true),
            // Not in use, and without servers.
            domain(4, "down.test", true),
            domain(5, "empty.test", true),
        ];
        let links = [(2, "eth0"), (3, "wg0"), (5, "tun5")]
            .map(|(i, name)| (i, name.to_owned()))
            .into();
        let domains = by_domain(servers, domains, &links);
        // Asked for other names too, eth0's server stays refused.
        assert_eq!(
            only_for_domains(&domains, &BTreeSet::from(["wg0".to_owned()])),
            ["10.0.0.3", "fe80::1"].map(|ip| ("wg0".to_owned(), ip.parse().unwrap()))
        );
        let found: Vec<_> = domains
            .into_iter()
            .map(|(domain, servers)| {
                let servers: Vec<_> = servers
                    .into_iter()
                    .map(|s| format!("{}@{}", s.address, s.interface.unwrap_or_default()))
                    .collect();
                (domain, servers.join(" "))
            })
            .collect();
        let corp = "10.0.0.3:53@wg0 10.0.0.33:5353@wg0 [fe80::1%3]:53@wg0";
        assert_eq!(
            found,
            [
                ("both.test", format!("10.0.0.2:53@eth0 {corp}")),
                ("corp.test", corp.to_owned()),
                ("global.test", "10.0.0.1:53@".to_owned()),
                ("home.test", "10.0.0.2:53@eth0".to_owned()),
            ]
            .map(|(domain, servers)| (domain.to_owned(), servers))
        );
    }
}
