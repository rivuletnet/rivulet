//! Distinguish an allocated subnet from a route carrying traffic across it.
use crate::{block, interface_index, interfaces, sys};
use ipnet::IpNet;
use std::{io, sync::LazyLock};

// TUN selects private subnets. FakeIP also selects benchmarking subnets.
static LOCAL_RANGES: LazyLock<[IpNet; 9]> = LazyLock::new(|| {
    [
        "10.0.0.0/8",
        "172.16.0.0/12",
        "192.168.0.0/16",
        "100.64.0.0/10",
        "169.254.0.0/16",
        "fc00::/7",
        "fe80::/10",
        "198.18.0.0/15",
        "2001:2::/48",
    ]
    .map(|s| s.parse().expect("fixed network prefix"))
});

/// All interface subnets and routes that do not strictly contain a whole
/// local range. A covering route can carry traffic to that range without
/// allocating it. Specific routes, including explicitly routed public
/// subnets, still conflict with an overlapping address.
pub fn occupied_subnets(
    interfaces: impl IntoIterator<Item = IpNet>,
    routes: impl IntoIterator<Item = IpNet>,
) -> Vec<IpNet> {
    let specific = routes.into_iter().filter(|route| {
        !LOCAL_RANGES
            .iter()
            .any(|local| route.prefix_len() < local.prefix_len() && route.contains(local))
    });
    let mut nets: Vec<_> = interfaces
        .into_iter()
        .chain(specific)
        .map(|n| n.trunc())
        .collect();
    nets.sort_unstable();
    nets.dedup();
    nets
}

/// Occupied subnets outside the current TUN, using [`occupied_subnets`].
/// The rules of a [`Block`](crate::Block) occupy nothing.
/// Returns `None` where the platform does not expose its routing table.
pub fn occupied_prefixes(exclude: Option<u32>) -> io::Result<Option<Vec<IpNet>>> {
    let own: Vec<u32> = exclude.into_iter().chain(block::own_interface()).collect();
    let Some(routes) = sys::route_prefixes(&own)? else {
        return Ok(None);
    };
    let mut prefixes = Vec::new();
    interfaces::visit_prefixes(|name, net| {
        if interface_index(name).is_none_or(|index| !own.contains(&index)) {
            prefixes.push(net);
        }
    })?;
    Ok(Some(occupied_subnets(prefixes, routes)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nets<const N: usize>(prefixes: [&str; N]) -> [IpNet; N] {
        prefixes.map(|p| p.parse().unwrap())
    }

    #[test]
    fn covering_routes_do_not_occupy_their_destinations() {
        let routes = nets([
            "0.0.0.0/0",
            "0.0.0.0/1",
            "128.0.0.0/1",
            "::/0",
            "::/1",
            "8000::/1",
            "10.0.0.0/7",
            "172.0.0.0/11",
            "fc00::/6",
        ]);
        assert!(occupied_subnets([], routes).is_empty());
    }

    #[test]
    fn local_ranges_and_concrete_public_routes_are_occupied() {
        let mut routes = LOCAL_RANGES.to_vec();
        routes.extend(nets(["10.32.0.0/12", "fd00::1/128", "203.0.113.0/24"]));
        routes.sort_unstable();
        assert_eq!(occupied_subnets([], routes.clone()), routes);
    }

    #[test]
    fn even_a_covering_interface_subnet_is_occupied() {
        let mut expected = nets(["128.0.0.0/1", "2001:db8::/64"]);
        expected.sort_unstable();
        assert_eq!(
            occupied_subnets(
                nets(["172.19.0.1/1", "2001:db8::2/64"]),
                nets(["128.0.0.0/1"])
            ),
            expected
        );
    }
}
