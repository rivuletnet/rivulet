//! What the routing table, the neighbor table and the interfaces say.
use crate::{
    Error, Iface, LinkKind,
    monitor::{DefaultInterface, DefaultRoutes},
};
use ipnet::IpNet;
use rivulet_windows::{
    adapter,
    event::Event,
    net::{self, TYPE_ETHERNET, TYPE_WIFI, TYPE_WWANPP, TYPE_WWANPP2},
    routes::{NetworkWatch, Route, interface_metric, routes},
};
use std::{
    io,
    net::IpAddr,
    os::windows::io::{AsHandle, BorrowedHandle},
    sync::Arc,
};

/// The event the system's change notifications set.
pub(crate) struct RouteEvents {
    changed: Arc<Event>,
    _watch: NetworkWatch,
}
impl RouteEvents {
    pub(crate) fn open() -> io::Result<Self> {
        let changed = Arc::new(Event::auto_reset()?);
        let set = changed.clone();
        Ok(Self {
            changed,
            _watch: NetworkWatch::new(move || set.set())?,
        })
    }
}
impl AsHandle for RouteEvents {
    fn as_handle(&self) -> BorrowedHandle<'_> {
        self.changed.as_handle()
    }
}

/// Adds and removes routes through the TUN interface.
#[derive(Debug)]
pub(crate) struct RouteSocket;

impl RouteSocket {
    pub(crate) fn open() -> io::Result<Self> {
        Ok(Self)
    }
    pub(crate) fn add(&mut self, iface: &Iface, net: IpNet) -> Result<(), Error> {
        // Windows takes the same prefix on several interfaces and would
        // split the traffic between them.
        let taken = routes(net.addr().is_ipv6())
            .map_err(Error::at("read the routes"))?
            .into_iter()
            .any(|route| {
                route.index != iface.index
                    && route.destination == net.network()
                    && route.prefix == net.prefix_len()
            });
        if taken {
            return Err(Error::Conflict(format!(
                "there is already a route to {net} through another interface"
            )));
        }
        adapter::add_route(iface.index, net.network(), net.prefix_len())
            .map_err(Error::at("add a route"))
    }
    pub(crate) fn delete(&mut self, iface: &Iface, net: IpNet) -> io::Result<()> {
        adapter::delete_route(iface.index, net.network(), net.prefix_len())
    }
}

/// Every destination but the default ones, leaving out those of the
/// interface `exclude`.
pub(crate) fn route_prefixes(exclude: &[u32]) -> io::Result<Option<Vec<IpNet>>> {
    let mut nets = Vec::new();
    for v6 in [false, true] {
        for route in routes(v6)? {
            if route.prefix != 0
                && !exclude.contains(&route.index)
                && let Ok(net) = IpNet::new(route.destination, route.prefix)
            {
                nets.push(net);
            }
        }
    }
    Ok(Some(nets))
}

pub(crate) fn interface_routes(index: u32, v6: bool) -> io::Result<Vec<IpNet>> {
    Ok(routes(v6)?
        .iter()
        .filter(|route| route.index == index)
        .filter_map(|route| IpNet::new(route.destination, route.prefix).ok())
        .collect())
}

pub(crate) fn default_routes(exclude: &[u32]) -> io::Result<DefaultRoutes> {
    let pick = |v6| -> io::Result<Option<DefaultInterface>> {
        let best = select(&routes(v6)?, exclude, |index| interface_metric(index, v6));
        Ok(best.map(|route| DefaultInterface {
            index: route.index,
            name: net::name_of(route.index).unwrap_or_default(),
            gateway: route.gateway,
        }))
    };
    Ok(DefaultRoutes {
        ipv4: pick(false)?,
        ipv6: pick(true)?,
        ..DefaultRoutes::default()
    })
}

/// The default route the system prefers: the lowest sum of the route's
/// metric and its interface's. `metric` knows only connected interfaces.
fn select(routes: &[Route], exclude: &[u32], metric: impl Fn(u32) -> Option<u32>) -> Option<Route> {
    routes
        .iter()
        .filter(|route| route.prefix == 0 && !exclude.contains(&route.index))
        .filter_map(|route| Some((metric(route.index)?.saturating_add(route.metric), route)))
        .min_by_key(|(metric, _)| *metric)
        .map(|(_, route)| *route)
}

pub(crate) fn neighbor(index: u32, address: IpAddr) -> io::Result<Option<Vec<u8>>> {
    rivulet_windows::routes::neighbor(index, address)
}

pub(crate) fn wifi_name(_: u32) -> io::Result<Option<String>> {
    // Windows tells it only to programs the user lets know the location.
    Ok(None)
}

pub(crate) fn link_kind(name: &str) -> LinkKind {
    let kind = net::interfaces()
        .ok()
        .and_then(|all| all.into_iter().find(|i| i.name == name))
        .map(|interface| interface.kind);
    match kind {
        Some(TYPE_WIFI) => LinkKind::Wifi,
        Some(TYPE_ETHERNET) => LinkKind::Wired,
        Some(TYPE_WWANPP | TYPE_WWANPP2) => LinkKind::Cellular,
        _ => LinkKind::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lowest_metric_wins() {
        let route = |prefix, index, metric| Route {
            destination: "0.0.0.0".parse().unwrap(),
            prefix,
            index,
            gateway: Some("192.0.2.1".parse().unwrap()),
            metric,
        };
        let table = [
            route(0, 1, 0),
            route(0, 2, 10),
            route(0, 3, 0),
            route(1, 4, 0),
        ];
        // Interface 3 is not connected.
        let metric = |index| [None, Some(50), Some(20), None, Some(1)][index as usize];
        assert_eq!(select(&table, &[], metric).unwrap().index, 2);
        assert_eq!(select(&table, &[2], metric).unwrap().index, 1);
        assert_eq!(select(&table, &[1, 2], metric), None);
    }
}
