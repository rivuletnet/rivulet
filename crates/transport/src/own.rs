//! Ports of Rivulet's own outbound sockets, so a TUN inbound can recognise a
//! connection that left through the TUN interface and came straight back:
//! a routing loop.
//!
//! Registration happens only while a policy's [`RuntimeEgress`] asks for it
//! ([`RuntimeState::detect_loops`]): the socket is bound to an ephemeral port
//! of the wildcard address before it connects or sends, so the port is known
//! before the first packet leaves, and the port is registered until the
//! returned [`OwnPort`] is dropped. A TCP socket is registered while it
//! connects (a loop shows up as its own SYN arriving), a UDP socket for its
//! whole life.
//!
//! [`RuntimeEgress`]: crate::RuntimeEgress
//! [`RuntimeState::detect_loops`]: crate::RuntimeState::detect_loops
use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Mutex, PoisonError},
};

/// Transport of a registered port.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum OwnProtocol {
    /// A TCP socket that is connecting.
    Tcp,
    /// A UDP socket.
    Udp,
    /// An ICMP socket sending echo requests; the "port" is their identifier.
    Icmp,
}

type Key = (OwnProtocol, bool, u16);

static PORTS: Mutex<Option<HashMap<Key, usize>>> = Mutex::new(None);

fn key(protocol: OwnProtocol, local: SocketAddr) -> Key {
    (protocol, local.is_ipv6(), local.port())
}

/// Whether a flow from `source` came from one of Rivulet's own sockets: its
/// family and port belong to a registered socket of the same protocol.
pub fn is_own(protocol: OwnProtocol, source: SocketAddr) -> bool {
    let ports = PORTS.lock().unwrap_or_else(PoisonError::into_inner);
    ports
        .as_ref()
        .is_some_and(|p| p.contains_key(&key(protocol, source)))
}

/// Keeps a port registered until dropped.
#[derive(Debug)]
pub struct OwnPort(Key);

impl OwnPort {
    pub(crate) fn register(protocol: OwnProtocol, local: SocketAddr) -> Self {
        let key = key(protocol, local);
        let mut ports = PORTS.lock().unwrap_or_else(PoisonError::into_inner);
        *ports
            .get_or_insert_with(HashMap::new)
            .entry(key)
            .or_insert(0) += 1;
        Self(key)
    }
}

impl Drop for OwnPort {
    fn drop(&mut self) {
        let mut ports = PORTS.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(map) = ports.as_mut()
            && let Some(count) = map.get_mut(&self.0)
        {
            *count -= 1;
            if *count == 0 {
                map.remove(&self.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_follows_the_guard() {
        let local: SocketAddr = "0.0.0.0:47001".parse().unwrap();
        let seen: SocketAddr = "172.19.0.1:47001".parse().unwrap();
        assert!(!is_own(OwnProtocol::Tcp, seen));
        let a = OwnPort::register(OwnProtocol::Tcp, local);
        let b = OwnPort::register(OwnProtocol::Tcp, local);
        assert!(is_own(OwnProtocol::Tcp, seen));
        assert!(!is_own(OwnProtocol::Udp, seen));
        assert!(!is_own(
            OwnProtocol::Tcp,
            "[fd00::1]:47001".parse().unwrap()
        ));
        drop(a);
        assert!(is_own(OwnProtocol::Tcp, seen));
        drop(b);
        assert!(!is_own(OwnProtocol::Tcp, seen));
    }
}
