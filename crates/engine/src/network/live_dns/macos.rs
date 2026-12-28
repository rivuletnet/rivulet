//! macOS keeps the servers of every network service, also while Rivulet's
//! resolver is in front of them.
use rivulet_tun::DnsNotifications;
use std::{
    io,
    net::{IpAddr, SocketAddr},
    sync::{
        Arc, Mutex, OnceLock, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
};

/// The network's DNS servers while Rivulet's resolver is the system's: configd
/// has them, and says when they change.
#[derive(Default)]
pub(super) struct LiveDns {
    generation: Arc<AtomicU64>,
    // The session stays open for the lifetime of the process-wide source.
    notifications: OnceLock<Option<DnsNotifications>>,
    cached: Mutex<Option<(u64, Vec<SocketAddr>)>>,
}

impl LiveDns {
    /// How often they may have changed.
    pub fn version(&self) -> Option<u64> {
        Some(self.generation())
    }

    fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Rivulet's resolver is now the system's.
    pub fn replaced(&self) {
        self.notifications
            .get_or_init(|| DnsNotifications::subscribe(self.generation.clone()).ok());
        self.invalidate();
    }

    /// The servers without Rivulet's `own`; `files` reads those the
    /// resolver's files name.
    pub fn nameservers(
        &self,
        own: &[IpAddr],
        _before: &[SocketAddr],
        files: impl FnOnce() -> io::Result<Vec<SocketAddr>>,
    ) -> Vec<SocketAddr> {
        self.servers(|| {
            rivulet_tun::system_dns_servers(own)
                .or_else(|_| files())
                .unwrap_or_default()
        })
    }

    fn invalidate(&self) {
        self.generation.fetch_add(1, Ordering::Release);
    }

    pub fn network_changed(&self) {
        self.invalidate();
        if matches!(self.notifications.get(), Some(None))
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            // If configd did not accept the subscription, give it a bounded
            // window to publish DNS after the routing socket notification.
            let generation = self.generation.clone();
            runtime.spawn(async move {
                for delay in [250, 750, 2_000] {
                    tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
                    generation.fetch_add(1, Ordering::Release);
                }
            });
        }
    }

    fn servers(&self, read: impl FnOnce() -> Vec<SocketAddr>) -> Vec<SocketAddr> {
        let mut cached = self.cached.lock().unwrap_or_else(PoisonError::into_inner);
        let version = self.generation();
        if let Some((seen, addresses)) = &*cached
            && *seen == version
        {
            return addresses.clone();
        }
        let addresses = read();
        *cached = Some((version, addresses.clone()));
        addresses
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_dns_reads_once_per_version() {
        let live = LiveDns::default();
        let reads = std::cell::Cell::new(0);
        let read = || {
            let count = reads.get() + 1;
            reads.set(count);
            vec![SocketAddr::from(([192, 0, 2, count], 53))]
        };
        let version = live.version();
        for _ in 0..32 {
            assert_eq!(live.version(), version);
            assert_eq!(live.servers(read), ["192.0.2.1:53".parse().unwrap()]);
        }
        assert_eq!(reads.get(), 1);
        live.invalidate();
        assert_eq!(live.servers(read), ["192.0.2.2:53".parse().unwrap()]);
        assert_eq!(reads.get(), 2);
    }
}
