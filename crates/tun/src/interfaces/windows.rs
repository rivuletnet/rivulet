//! Interface names (their aliases), indices and addresses, from the IP helper.
pub(crate) use rivulet_windows::net::{index_of, name_of};

/// Calls `visit` with every address of every interface, its prefix length
/// included.
pub(crate) fn visit_prefixes(mut visit: impl FnMut(&str, ipnet::IpNet)) -> std::io::Result<()> {
    for interface in rivulet_windows::net::interfaces()? {
        for &(address, prefix) in &interface.addresses {
            if let Ok(net) = ipnet::IpNet::new(address, prefix) {
                visit(&interface.name, net);
            }
        }
    }
    Ok(())
}
