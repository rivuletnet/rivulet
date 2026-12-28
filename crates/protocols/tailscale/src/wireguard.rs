//! WireGuard, from `rivulet-wireguard`, with peers named by node key.
use crate::key::NodePublic;
pub(crate) use rivulet_wireguard::{PeerStats, is_hybrid_retry};

/// The node's WireGuard device.
pub(crate) type Device = rivulet_wireguard::Device<NodePublic>;
/// What the device asks the node to do.
pub(crate) type Output = rivulet_wireguard::Output<NodePublic>;
/// A peer as the network map describes it.
pub(crate) type PeerConfig = rivulet_wireguard::PeerConfig<NodePublic>;
