//! Resource settings shared by the iOS extension and its performance model.

/// Memory budget of the network extension.
pub const MEMORY_LIMIT: u64 = 50 << 20;
/// Maximum capacity managed by the buffer pool, including active slabs.
pub const BUFFER_POOL: usize = 16 << 20;
/// Of the pool's capacity, at most this much is retained idle.
pub const BUFFER_POOL_IDLE: usize = 2 << 20;
/// Limit on concurrent flows, including idle flows.
pub const MAX_FLOWS: usize = 512;
/// Age at which a UDP session can yield its slot to a new flow.
pub const RECLAIM_UDP_IDLE: std::time::Duration = std::time::Duration::from_secs(15);
/// Age at which a TCP relay can yield its slot if no UDP session can.
pub const RECLAIM_TCP_IDLE: std::time::Duration = std::time::Duration::from_secs(30);
/// TCP receive gathering storage, including framing reserved by the relay.
pub const TCP_GATHER_BUFFER: usize = 8 << 10;
/// Queued backing storage at which a Naive stream stops accepting more
/// data. This allows 2 MiB across `MAX_FLOWS` plus one write per flow.
pub const NAIVE_SEND_QUEUE: usize = (2 << 20) / MAX_FLOWS;
/// Largest MTU supported by the iOS packet interface.
pub const MTU: u16 = 4064;
/// Number of TUN queues exposed to the network stack.
pub const QUEUES: usize = 1;
/// Idle spin time of the network stack.
pub const IDLE_SPIN: std::time::Duration = std::time::Duration::ZERO;
