//! A fresh local UDP port for a download that lost speed and started dropping
//! packets on every active path (§4.1, §5.9). Thresholds are local policy.
use super::*;

const WINDOW: Duration = Duration::from_secs(4);
const MIN_DATA: u64 = 32 * 1024;
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const RETRY: Duration = Duration::from_secs(30);

#[derive(Default)]
struct Health {
    highest: Option<u64>,
    previous: Option<u64>,
    received: u64,
    data: u64,
    volume: u64,
    baseline: Option<Sample>,
    bad: u8,
}

#[derive(Clone, Copy, Default)]
struct Sample {
    bytes: u64,
    loss: u64, // per mille
}

impl Health {
    fn record(&mut self, number: u64, data: u64) {
        self.previous.get_or_insert(number.saturating_sub(1));
        self.highest = Some(self.highest.map_or(number, |n| n.max(number)));
        self.received += 1;
        self.data += data;
    }

    fn sample(&mut self) -> Sample {
        let bytes = std::mem::take(&mut self.data);
        let count = std::mem::take(&mut self.received);
        let span = match (self.previous, self.highest) {
            (Some(old), Some(new)) => new - old,
            _ => 0,
        };
        self.previous = self.highest;
        // Late packets fill earlier gaps. Never count reordering as negative
        // loss, or a short burst or idle window as sustained degradation.
        let loss = (u128::from(span.saturating_sub(count)) * 1000)
            .checked_div(u128::from(span))
            .unwrap_or(0) as u64;
        let sample = Sample { bytes, loss };
        if bytes < MIN_DATA || span < 96 {
            self.bad = 0;
            self.baseline = None;
            self.volume = 0;
        } else {
            let base = *self.baseline.get_or_insert(sample);
            if self.volume >= 8 * 1024 * 1024 && loss >= base.loss + 100 && bytes * 2 < base.bytes {
                self.bad = self.bad.saturating_add(1);
            } else {
                self.bad = 0;
                self.baseline = Some(Sample {
                    bytes: (base.bytes * 3 + bytes) / 4,
                    loss: (base.loss * 3 + loss) / 4,
                });
            }
            self.volume = self.volume.saturating_add(bytes);
        }
        sample
    }
}

struct Trial {
    index: usize,
    before: Sample,
    remaining: u16,
    first: bool,
}

pub(super) struct Rotation {
    paths: Vec<Health>,
    pub(super) next: Option<Instant>,
    trial: Option<Trial>,
    backup: Option<(usize, Wire, Health)>,
    retry: Instant,
    delay: Duration,
}

impl Rotation {
    pub(super) fn new(count: usize) -> Self {
        Self {
            paths: (0..count).map(|_| Health::default()).collect(),
            next: None,
            trial: None,
            backup: None,
            retry: Instant::now(),
            delay: RETRY,
        }
    }

    pub(super) fn record(&mut self, index: usize, number: u64, body: &[u8], now: Instant) {
        let Some(path) = self.paths.get_mut(index) else {
            return;
        };
        // Every authenticated packet fills a counter gap. Ignore small frames,
        // standalone path reports, keepalives and IP repairs as demand.
        let data = if matches!(body[0], 1 | 2 | 7 | 15) && body.len() >= 256 {
            body.len() as u64
        } else {
            0
        };
        path.record(number, data);
        if data != 0 && self.next.is_none() {
            self.next = Some(now + WINDOW);
        }
    }

    fn back_off(&mut self, now: Instant) {
        self.trial = None;
        self.retry = now + self.delay;
        self.delay = (self.delay * 2).min(Duration::from_secs(300));
    }

    fn tick(&mut self, now: Instant, live: impl Fn(usize) -> bool) -> Option<usize> {
        let late = self.next.is_some_and(|at| now >= at + WINDOW);
        let mut samples = [Sample::default(); 16];
        let mut total = 0;
        let mut active = 0u16;
        let mut bad = 0u16;
        for (i, path) in self.paths.iter_mut().enumerate() {
            if late || !live(i) {
                *path = Health::default();
            }
            let sample = path.sample();
            samples[i] = sample;
            total += sample.bytes;
            if sample.bytes != 0 {
                active |= 1 << i;
                if path.bad >= 2 {
                    bad |= 1 << i;
                }
            }
        }
        self.next = (total != 0).then_some(now + WINDOW);
        let first = self.trial.is_none();
        let candidates = if let Some(trial) = self.trial.take() {
            let after = samples[trial.index];
            // Only a clear gain on a fresh port justifies touching another
            // degraded route. A shared bottleneck would follow the socket.
            if !live(trial.index)
                || (trial.first && after.bytes * 2 <= total)
                || after.bytes < trial.before.bytes * 2
                || after.loss + 50 > trial.before.loss
            {
                self.back_off(now);
                return None;
            }
            self.delay = RETRY;
            trial.remaining & bad
        } else if now >= self.retry && active == bad {
            bad
        } else {
            return None;
        };
        let index = (0..self.paths.len())
            .filter(|i| candidates & (1 << i) != 0)
            .max_by_key(|&i| samples[i].loss)?;
        self.trial = Some(Trial {
            index,
            first,
            before: samples[index],
            remaining: candidates & !(1 << index),
        });
        Some(index)
    }
}

// Keep receiving and forwarding on the original path during the probe.
// A connected UDP send alone says nothing about the new return route.
pub(super) struct Probe {
    index: usize,
    wire: Wire,
    buf: Vec<u8>,
    deadline: Instant,
}

impl Probe {
    pub(super) async fn read(&mut self) -> io::Result<usize> {
        time::timeout_at(self.deadline, self.wire.recv(&mut self.buf)).await?
    }
}

impl Peer {
    async fn probe(&mut self, link: &Link, index: usize) -> io::Result<Probe> {
        let deadline = Instant::now() + PROBE_TIMEOUT;
        let Wire::Datagram(old) = &self.paths[index].wire else {
            return Err(io::ErrorKind::Unsupported.into());
        };
        let new = Datagram::bind(&*link.egress, old.socket.peer_addr()?).await?;
        if new.payload < self.control.mtu.local
            || new.socket.local_addr()? == old.socket.local_addr()?
        {
            return Err(io::ErrorKind::AddrNotAvailable.into());
        }
        let mut wire = Wire::Datagram(new);
        time::timeout_at(deadline, wire.send(&self.seal(index as u8, &[0x43])?)).await??;
        Ok(Probe {
            index,
            wire,
            buf: vec![0; 65536],
            deadline,
        })
    }

    pub(super) async fn rotate(&mut self, link: &Link, now: Instant) -> Option<Probe> {
        let index = self.rotation.tick(now, |i| self.paths[i].live());
        if self.rotation.retry > now {
            self.restore().await;
        } else {
            self.rotation.backup = None;
        }
        let i = index?;
        match self.probe(link, i).await {
            Ok(probe) => Some(probe),
            Err(_) => {
                self.rotation.back_off(now);
                None
            }
        }
    }

    pub(super) async fn probed(
        &mut self,
        link: &mut Link,
        probe: Probe,
        read: io::Result<usize>,
    ) -> io::Result<()> {
        let i = probe.index;
        if let Ok(n) = read {
            self.input(link, i, &probe.buf[..n], Some(probe.wire))
                .await?;
        }
        if self.rotation.backup.is_some() {
            self.receipt(link, i).await?;
        } else if self.rotation.trial.is_some() {
            self.rotation.back_off(Instant::now());
            self.reassert(i).await;
        }
        Ok(())
    }

    fn replace(&mut self, index: usize, wire: Wire) -> Wire {
        // Preserve §5.3 cumulative receipts and session counters/replay
        // windows. Only the estimates belong to the old address pair.
        self.feedback.replaced(index, self.session.sent(index));
        std::mem::replace(&mut self.paths[index].wire, wire)
    }

    pub(super) async fn promote(&mut self, index: usize, wire: Wire) {
        let old = self.replace(index, wire);
        let health = std::mem::take(&mut self.rotation.paths[index]);
        self.rotation.backup = Some((index, old, health));
        self.reassert(index).await;
    }

    pub(super) async fn restore(&mut self) -> bool {
        let Some((i, old, health)) = self.rotation.backup.take() else {
            return false;
        };
        if self.rotation.trial.is_some() {
            self.rotation.back_off(Instant::now());
        }
        self.replace(i, old);
        // The counter gap while the new socket was in use is not loss.
        self.rotation.paths[i] = Health {
            baseline: health.baseline,
            volume: health.volume,
            ..Health::default()
        };
        self.paths[i].failed = false;
        self.paths[i].confirmed = true;
        self.reassert(i).await;
        true
    }

    async fn reassert(&mut self, index: usize) {
        // A packet on the original socket may have overtaken the probe.
        // Move the server to the selected port with a newer counter (§4.1).
        if let Ok(packet) = self.seal(index as u8, &[0x43]) {
            self.feedback
                .sent(index, self.session.sent(index) - 1, true);
            let _ = time::timeout(PROBE_TIMEOUT, self.paths[index].wire.send(&packet)).await;
        }
    }
}

#[cfg(test)]
mod tests;
