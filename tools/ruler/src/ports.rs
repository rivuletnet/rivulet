//! Keep macOS loopback workloads within the shared ephemeral TCP port range.

use std::time::Duration;

pub struct PortBudget {
    pub waited: Duration,
    #[cfg(target_os = "macos")]
    capacity: u32,
}

impl PortBudget {
    pub fn new() -> Result<Self, String> {
        Ok(Self {
            waited: Duration::ZERO,
            #[cfg(target_os = "macos")]
            capacity: {
                let first = sysctl("net.inet.ip.portrange.first")?;
                let last = sysctl("net.inet.ip.portrange.last")?;
                last.checked_sub(first)
                    .ok_or("invalid macOS ephemeral port range")?
                    + 1
            },
        })
    }

    pub async fn wait(&mut self, connections: u32) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        {
            use std::time::Instant;

            // The forwarding path has up to three TCP hops with two PCBs
            // each. Leave room for REALITY's decoy and other processes.
            let reserve = connections
                .saturating_mul(6)
                .saturating_add(self.capacity / 4)
                .min(self.capacity * 3 / 4);
            let limit = self.capacity - reserve;
            let began = Instant::now();
            let mut waiting = false;
            loop {
                // This system-wide count includes PCBs kept in TIME_WAIT. It
                // overestimates ephemeral use, but works when netstat's socket
                // table is filtered based on the parent process.
                let used = sysctl("net.inet.tcp.pcbcount")?;
                if used <= limit {
                    if waiting {
                        self.waited += began.elapsed();
                    }
                    break;
                }
                if !waiting {
                    eprintln!("  waiting for TCP ports: {used} TCP PCBs (limit {limit})");
                    waiting = true;
                }
                if crate::guard::stopping() || began.elapsed() >= Duration::from_secs(120) {
                    return Err(format!(
                        "waiting for macOS ephemeral TCP ports: {used} TCP PCBs (limit {limit})"
                    ));
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = connections;
        Ok(())
    }
}

#[cfg(target_os = "macos")]
fn sysctl(key: &str) -> Result<u32, String> {
    crate::util::output("/usr/sbin/sysctl", &["-n", key])
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| format!("cannot read {key}"))
}
