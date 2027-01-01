//! §3.3 bit 18 and §4.1. A new UDP socket can take an existing path.
//! Keep the authenticated session, including its replay windows and counters.
use super::*;
use std::time::SystemTime;

pub(super) const SLEEP: u64 = 1 << 18;
const LEGACY: Duration = Duration::from_secs(120);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

pub(super) struct Retention {
    last: Instant,
    wall: SystemTime,
    limit: Duration,
}

impl Retention {
    pub(super) fn new(session: &Session, wire: &Wire) -> Option<Self> {
        let caps = session.capabilities();
        (caps & crate::streams::CAP != 0 && matches!(wire, Wire::Datagram(_))).then(|| Self {
            last: Instant::now(),
            wall: SystemTime::now(),
            limit: if caps & SLEEP != 0 { DAY } else { LEGACY },
        })
    }

    // On some platforms the monotonic clock stops during suspend. Never
    // let a backwards wall-clock adjustment extend the monotonic deadline.
    fn remaining(&self, now: Instant, wall: SystemTime) -> Duration {
        let elapsed = now
            .duration_since(self.last)
            .max(wall.duration_since(self.wall).unwrap_or_default());
        self.limit.saturating_sub(elapsed)
    }

    pub(super) fn release(&mut self) {
        self.limit = Duration::ZERO;
    }

    pub(super) fn heard(&mut self, now: Instant) -> io::Result<()> {
        let wall = SystemTime::now();
        if self.remaining(now, wall).is_zero() {
            self.release();
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.last = now;
        self.wall = wall;
        Ok(())
    }
}

impl Peer {
    pub(super) async fn run(
        &mut self,
        link: &mut Link,
        mut generation: u64,
        first: &mut Option<Payload>,
        network: &Notify,
    ) -> io::Result<()> {
        if self.retention.is_none() {
            return self.transfer(link, generation, first).await;
        }
        loop {
            let result = tokio::select! {
                () = network.notified() => Err(io::ErrorKind::NetworkUnreachable.into()),
                result = self.transfer(link, generation, first) => result,
            };
            let Some(streams) = &link.streams else {
                return result;
            };
            if !streams.has_open_streams() {
                return result;
            }
            if result.is_ok() && !streams.stalled(self.retention.as_ref().unwrap().last) {
                return Ok(());
            }
            // Once recovery starts, never fall through to a fresh handshake
            // carrying the old driver's queued bytes.
            let Some(current) = self.resume(link, network).await else {
                return Ok(());
            };
            generation = current;
            // A queued STREAM is already in the retry map or is a receipt.
            if matches!(first, Some(Payload::Stream(_))) {
                *first = None;
            }
            let streams = link.streams.as_mut().unwrap();
            if !streams.has_open_streams() || !streams.resume(self.control.mtu.frame_limit()) {
                return Ok(());
            }
        }
    }

    async fn resume(&mut self, link: &mut Link, network: &Notify) -> Option<u64> {
        let mut delay = Duration::from_millis(250);
        let mut buf = vec![0; 65536];
        loop {
            let now = Instant::now();
            let left = self.retention.as_ref()?.remaining(now, SystemTime::now());
            if left.is_zero() || !link.streams.as_ref()?.has_open_streams() {
                return None;
            }
            let until = now + delay.min(left);
            let generation = link.egress.generation();
            // A bind error, even on every path, must back off. Do not poll
            // the stream driver or spend its retry budget while offline.
            let attempt = async {
                if self.probe_session(link, generation, &mut buf).await.is_ok() {
                    return Some(generation);
                }
                if self.retention.as_ref()?.limit.is_zero() {
                    return None;
                }
                std::future::pending().await
            };
            tokio::select! {
                () = network.notified() => delay = Duration::from_millis(250),
                () = time::sleep_until(until) => delay = (delay * 2).min(KEEP),
                result = attempt => return result,
            }
        }
    }

    pub(super) async fn probe_session(
        &mut self,
        link: &mut Link,
        generation: u64,
        buf: &mut [u8],
    ) -> io::Result<()> {
        // The previous port and its traffic history belong to the old network.
        self.rotation = rotation::Rotation::new(self.paths.len());
        // Drop every old routing guard first. Bind only to the addresses
        // that carried this session, without another lookup or handshake.
        for path in &mut self.paths {
            if let Wire::Datagram(socket) = &path.wire {
                path.wire = Wire::Offline(socket.addr);
            }
            path.fail();
        }
        self.feedback = Feedback::new(self.paths.len());
        for index in 0..self.paths.len() {
            let Wire::Offline(addr) = self.paths[index].wire else {
                continue;
            };
            if let Ok(socket) = Datagram::bind(&*link.egress, addr).await
                && self.control.rebound(socket.payload)
            {
                self.paths[index].wire = Wire::Datagram(socket);
                self.write(index, &[0x43]).await?;
            }
        }
        if self.paths.iter().all(|path| path.failed) {
            return Err(io::ErrorKind::NetworkUnreachable.into());
        }
        let mut start = 0;
        loop {
            let (index, n) = receive(&mut self.paths, start, buf).await?;
            if link.egress.generation() != generation {
                return Err(io::ErrorKind::NetworkUnreachable.into());
            }
            start = (index + 1) % self.paths.len();
            self.input(link, index, &buf[..n], None).await?;
            if self.paths[index].live() {
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expiry_counts_suspend_even_if_only_the_wall_clock_advanced() {
        let last = Instant::now();
        let wall = SystemTime::now();
        let state = Retention {
            last,
            wall,
            limit: LEGACY,
        };
        assert!(state.remaining(last, wall + LEGACY).is_zero());
        assert!(state.remaining(last + LEGACY, wall - LEGACY).is_zero());
        assert_eq!(
            state.remaining(last, wall + LEGACY - Duration::from_secs(1)),
            Duration::from_secs(1)
        );
    }
}
