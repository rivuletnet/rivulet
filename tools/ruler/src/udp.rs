//! UDP echo latency and a paced, one-way search for sustainable delivery.

use crate::{
    driver::{Failure, Via, fail},
    pattern::Pattern,
    procstat::CpuDelta,
    socks,
    wire::SMALL,
};
use serde::{Deserialize, Serialize};
use std::{
    io,
    net::{Ipv4Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use tokio::{
    net::{TcpStream, UdpSocket},
    task::JoinSet,
    time::{Instant, sleep_until, timeout, timeout_at},
};

const MAX_PAYLOAD: usize = 1200;
const PREFIX: usize = 16;
const SLOT_MS: u64 = 4;
const DRAIN: Duration = Duration::from_millis(100);
const START_PPS: u32 = 4000;
const MAX_PPS: u32 = 256_000;
const BISECTIONS: usize = 4;

pub type Bind = Arc<dyn Fn(SocketAddr) -> io::Result<std::net::UdpSocket> + Send + Sync>;

struct Flow {
    driver: UdpSocket,
    _control: Option<TcpStream>,
    header: Vec<u8>,
    destination: SocketAddr,
    target: UdpSocket,
}

impl Flow {
    async fn open(
        via: &Via,
        target: UdpSocket,
        bind_driver: Option<&Bind>,
    ) -> Result<Self, Failure> {
        Self::connect(via, target, bind_driver)
            .await
            .map_err(|e| fail("open UDP flow", e))
    }

    async fn connect(via: &Via, target: UdpSocket, bind_driver: Option<&Bind>) -> io::Result<Self> {
        let destination = target.local_addr()?;
        let (driver, control, header) = match via {
            Via::Socks(proxy, _) => {
                let driver = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await?;
                let mut control = TcpStream::connect(proxy).await?;
                let relay = socks::associate(&mut control, driver.local_addr()?).await?;
                driver.connect(relay).await?;
                (driver, Some(control), socks::udp_header(destination))
            }
            Via::Direct(_, override_ip) => {
                let bind = bind_driver.ok_or_else(|| io::Error::other("missing TUN UDP socket"))?;
                let driver = socket(bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)))?)?;
                let addr =
                    SocketAddr::new(override_ip.unwrap_or(destination.ip()), destination.port());
                driver.connect(addr).await?;
                (driver, None, Vec::new())
            }
            Via::SocksIn(..) => {
                return Err(io::Error::other("UDP driver needs loopback SOCKS or TUN"));
            }
        };
        Ok(Self {
            driver,
            _control: control,
            header,
            destination,
            target,
        })
    }

    async fn exchange(&self, payload: &[u8]) -> Result<(), Failure> {
        let echo = async {
            // Extra byte detects payloads which would otherwise be truncated
            // to the expected length.
            let mut response = [0; MAX_PAYLOAD + 1];
            let (len, peer) = self
                .target
                .recv_from(&mut response)
                .await
                .map_err(|e| fail("UDP target receive", e))?;
            if &response[..len] != payload {
                return Err(Failure::integrity("UDP target received different bytes"));
            }
            self.target
                .send_to(&response[..len], peer)
                .await
                .map_err(|e| fail("UDP target echo", e))?;
            Ok(())
        };
        let driver = async {
            let mut request = [0; MAX_PAYLOAD + 22];
            request[..self.header.len()].copy_from_slice(&self.header);
            request[self.header.len()..self.header.len() + payload.len()].copy_from_slice(payload);
            self.driver
                .send(&request[..self.header.len() + payload.len()])
                .await
                .map_err(|e| fail("send UDP echo", e))?;
            let mut response = [0; MAX_PAYLOAD + 23];
            let len = self
                .driver
                .recv(&mut response)
                .await
                .map_err(|e| fail("receive UDP echo", e))?;
            let echoed = if self.header.is_empty() {
                &response[..len]
            } else {
                let (from, data) = socks::udp_payload(&response[..len])
                    .map_err(|e| Failure::integrity(e.to_string()))?;
                if from != self.destination {
                    return Err(Failure::integrity(
                        "UDP echo came from a different destination",
                    ));
                }
                data
            };
            if echoed != payload {
                return Err(Failure::integrity("UDP echo differs from the request"));
            }
            Ok(())
        };
        timeout(Duration::from_secs(2), async {
            tokio::try_join!(echo, driver)
        })
        .await
        .map_err(|_| Failure::from("UDP echo timed out"))??;
        Ok(())
    }
}

pub fn socket(socket: std::net::UdpSocket) -> io::Result<UdpSocket> {
    socket.set_nonblocking(true)?;
    UdpSocket::from_std(socket)
}

pub async fn round_trips(
    via: &Via,
    target: UdpSocket,
    bind: Option<&Bind>,
    warmup: u32,
    requests: u32,
    seed: u64,
) -> Result<Vec<f64>, Failure> {
    let flow = Flow::open(via, target, bind).await?;
    let pattern = Pattern::new(seed);
    let mut times = Vec::with_capacity(requests as usize);
    for index in 0..warmup + requests {
        let payload = pattern.chunk(u64::from(index) * SMALL as u64, SMALL);
        let began = Instant::now();
        flow.exchange(payload).await?;
        if index >= warmup {
            times.push(began.elapsed().as_secs_f64() * 1e6);
        }
    }
    Ok(times)
}

/// Details of the confirmed trial. A ceiling or a driver shortfall above
/// this rate makes it a lower bound on the forwarding path's capacity.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RateTrial {
    pub offered_pps: u32,
    pub planned: u32,
    pub sent: u32,
    pub received: u32,
    pub duration_ms: u64,
    /// Packets dropped by the target sockets during this trial (Linux).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_drops: Option<u32>,
    pub lower_bound: bool,
}

impl RateTrial {
    fn driver_kept_up(&self) -> bool {
        within_one_percent(self.planned, self.sent)
    }

    fn passed(&self) -> bool {
        self.driver_kept_up() && within_one_percent(self.sent, self.received)
    }

    /// A failed probe cannot bound the proxy if target queue overflow alone
    /// can account for the missing packets beyond the allowed one percent.
    fn measurement_limited(&self) -> bool {
        !self.driver_kept_up()
            || (!self.passed()
                && self.target_drops.is_some_and(|drops| {
                    within_one_percent(
                        self.sent,
                        self.received.saturating_add(drops).min(self.sent),
                    )
                }))
    }

    pub fn packets_per_s(&self) -> f64 {
        f64::from(self.received) * 1000.0 / self.duration_ms as f64
    }

    pub fn cpu_ms_per_million_packets(&self, cpu: &CpuDelta) -> f64 {
        cpu.ns as f64 / f64::from(self.received)
    }
}

fn within_one_percent(expected: u32, actual: u32) -> bool {
    expected > 0 && actual <= expected && u64::from(actual) * 100 >= u64::from(expected) * 99
}

struct Trial {
    id: u64,
    rate: u32,
    slots: u32,
    start: Instant,
    flows: u32,
}

impl Trial {
    // A shared schedule splits the total load as evenly as possible across
    // flows, without rounding each slot to a whole number of packets per flow.
    fn due(&self, slot: u32, flow: u32) -> u32 {
        let total = self.rate * slot * SLOT_MS as u32 / 1000;
        (total + self.flows - 1 - flow) / self.flows
    }

    fn time(&self, slot: u32) -> Instant {
        self.start + Duration::from_millis(u64::from(slot) * SLOT_MS)
    }
}

async fn send(flow: &Flow, index: u32, trial: &Trial, body: &[u8]) -> Result<u32, Failure> {
    let mut packet = [0; MAX_PAYLOAD + 22];
    let head = flow.header.len();
    packet[..head].copy_from_slice(&flow.header);
    packet[head..head + body.len()].copy_from_slice(body);
    packet[head..head + 8].copy_from_slice(&trial.id.to_be_bytes());
    let mut sent = 0;
    for slot in 0..trial.slots {
        sleep_until(trial.time(slot)).await;
        // A timer waking slightly late can use the following slot. Never
        // make up older batches or transmit past the end of the window.
        let deadline = trial.time((slot + 2).min(trial.slots));
        for seq in trial.due(slot, index)..trial.due(slot + 1, index) {
            if Instant::now() >= deadline {
                break;
            }
            packet[head + 8..head + PREFIX].copy_from_slice(&u64::from(seq).to_be_bytes());
            match timeout_at(deadline, flow.driver.send(&packet[..head + body.len()])).await {
                Ok(result) => {
                    result.map_err(|e| fail("send UDP packet", e))?;
                    sent += 1;
                }
                Err(_) => break,
            }
        }
    }
    Ok(sent)
}

fn count_packet(packet: &[u8], id: u64, body: &[u8], seen: &mut [bool]) -> Result<bool, Failure> {
    if packet.len() != body.len() || packet[PREFIX..] != body[PREFIX..] {
        return Err(Failure::integrity(
            "UDP rate target received different bytes",
        ));
    }
    let token = u64::from_be_bytes(packet[..8].try_into().expect("packet token"));
    if token < id && token > 0 {
        return Ok(false); // Late arrival from an earlier trial on this flow.
    }
    let seq = u64::from_be_bytes(packet[8..PREFIX].try_into().expect("packet sequence"));
    if token != id || seq >= seen.len() as u64 {
        return Err(Failure::integrity(
            "UDP packet has an invalid trial ID or sequence",
        ));
    }
    Ok(!std::mem::replace(&mut seen[seq as usize], true))
}

async fn receive(flow: &Flow, index: u32, trial: &Trial, body: &[u8]) -> Result<u32, Failure> {
    let mut seen = vec![false; trial.due(trial.slots, index) as usize];
    let end = trial.time(trial.slots) + DRAIN;
    let mut received = 0;
    #[cfg(not(target_os = "linux"))]
    let mut packet = [0; MAX_PAYLOAD + 1];
    while Instant::now() < end {
        #[cfg(target_os = "linux")]
        let read = std::future::poll_fn(|cx| {
            let mut counted = Ok(0);
            let ready =
                rivulet_transport::batch_udp::poll_recv_packets(&flow.target, cx, |_, data| {
                    if let Ok(n) = counted {
                        counted = count_packet(data, trial.id, body, &mut seen)
                            .map(|fresh| n + u32::from(fresh));
                    }
                });
            ready.map(|r| {
                r.map_err(|e| fail("UDP rate target receive", e))
                    .and(counted)
            })
        });
        #[cfg(not(target_os = "linux"))]
        let read = async {
            let (len, _) = flow
                .target
                .recv_from(&mut packet)
                .await
                .map_err(|e| fail("UDP rate target receive", e))?;
            count_packet(&packet[..len], trial.id, body, &mut seen).map(u32::from)
        };
        match timeout_at(end, read).await {
            Ok(count) => received += count?,
            Err(_) => break,
        }
    }
    Ok(received)
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn queue_drops(socket: &UdpSocket) -> Option<u32> {
    use std::os::fd::AsRawFd;
    let mut info = [0u32; libc::SK_MEMINFO_DROPS as usize + 1];
    let mut len = size_of_val(&info) as libc::socklen_t;
    // SAFETY: the live socket and writable buffer are valid for getsockopt;
    // the kernel receives its exact capacity and returns the actual length.
    let rc = unsafe {
        libc::getsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_MEMINFO,
            info.as_mut_ptr().cast(),
            &mut len,
        )
    };
    (rc == 0 && len as usize == size_of_val(&info)).then(|| info[libc::SK_MEMINFO_DROPS as usize])
}

struct RateSearch<'a, T> {
    flows: Vec<(Arc<Flow>, Arc<[u8]>)>,
    receiver: &'a tokio::runtime::Handle,
    cpu: &'a dyn Fn() -> Result<T, Failure>,
    next_id: u64,
}

impl<T> RateSearch<'_, T> {
    async fn attempt(&mut self, rate: u32, ms: u64) -> Result<(RateTrial, (T, T)), Failure> {
        #[cfg(target_os = "linux")]
        let drops_before: Vec<_> = self
            .flows
            .iter()
            .map(|(flow, _)| queue_drops(&flow.target))
            .collect();
        let before = (self.cpu)()?;
        let trial = Arc::new(Trial {
            id: self.next_id,
            rate,
            slots: (ms / SLOT_MS) as u32,
            start: Instant::now() + Duration::from_millis(SLOT_MS),
            flows: self.flows.len() as u32,
        });
        self.next_id += 1;
        let mut running = JoinSet::new();
        for (index, (flow, body)) in self.flows.iter().enumerate() {
            // Drain the target on its own task so the sender cannot fill its
            // receive queue while it spends a whole poll sending a burst.
            let (source, schedule, payload) = (flow.clone(), trial.clone(), body.clone());
            running.spawn(async move {
                send(&source, index as u32, &schedule, &payload)
                    .await
                    .map(|n| (n, 0))
            });
            let (target, schedule, payload) = (flow.clone(), trial.clone(), body.clone());
            running.spawn_on(
                async move {
                    receive(&target, index as u32, &schedule, &payload)
                        .await
                        .map(|n| (0, n))
                },
                self.receiver,
            );
        }
        let (mut sent, mut received) = (0, 0);
        while let Some(joined) = running.join_next().await {
            let (s, r) = joined.map_err(|e| fail("UDP rate flow", e))??;
            sent += s;
            received += r;
        }
        let after = (self.cpu)()?;
        let trial = RateTrial {
            offered_pps: rate,
            planned: rate * ms as u32 / 1000,
            sent,
            received,
            duration_ms: ms,
            #[cfg(target_os = "linux")]
            target_drops: self.flows.iter().zip(drops_before).try_fold(
                0u32,
                |sum, ((flow, _), before)| {
                    Some(sum.saturating_add(queue_drops(&flow.target)?.wrapping_sub(before?)))
                },
            ),
            #[cfg(not(target_os = "linux"))]
            target_drops: None,
            lower_bound: false,
        };
        Ok((trial, (before, after)))
    }

    async fn trial(&mut self, rate: u32, ms: u64) -> Result<(RateTrial, (T, T)), Failure> {
        let result = self.attempt(rate, ms).await?;
        if result.0.driver_kept_up() {
            return Ok(result);
        }
        // A transient timer delay must not cut off the search at a low rate.
        self.attempt(rate, ms).await
    }

    async fn search(
        &mut self,
        probe_ms: u64,
        confirm_ms: u64,
    ) -> Result<(RateTrial, (T, T)), Failure> {
        let mut passed = Vec::new();
        let mut high = START_PPS;
        let mut measurement_limited = loop {
            let (trial, _) = self.trial(high, probe_ms).await?;
            if !trial.passed() {
                break trial.measurement_limited();
            }
            passed.push(high);
            if high == MAX_PPS {
                break true;
            }
            high *= 2;
        };
        let mut low = passed.last().copied().unwrap_or(0);
        for _ in 0..BISECTIONS {
            if high - low < 2 {
                break;
            }
            let rate = (low + high) / 2;
            let (trial, _) = self.trial(rate, probe_ms).await?;
            if trial.passed() {
                low = rate;
                passed.push(rate);
            } else {
                high = rate;
                measurement_limited = trial.measurement_limited();
            }
        }
        for rate in passed.into_iter().rev() {
            let (mut trial, cpu) = self.trial(rate, confirm_ms).await?;
            if trial.passed() {
                trial.lower_bound = measurement_limited;
                return Ok((trial, cpu));
            }
            measurement_limited = trial.measurement_limited();
        }
        Err("no UDP packet rate passed the confirmation window".into())
    }
}

pub async fn rate<T>(
    via: &Via,
    (targets, receiver): (Vec<UdpSocket>, &tokio::runtime::Handle),
    bind: Option<&Bind>,
    payload_bytes: usize,
    windows: (u64, u64),
    seed: u64,
    cpu: &dyn Fn() -> Result<T, Failure>,
) -> Result<(RateTrial, (T, T)), Failure> {
    let mut opening = JoinSet::new();
    for (index, target) in targets.into_iter().enumerate() {
        #[cfg(target_os = "linux")]
        rivulet_transport::batch_udp::tune_recv_buffer(&target);
        let (via, bind) = (via.clone(), bind.cloned());
        opening.spawn(async move {
            let flow = Flow::open(&via, target, bind.as_ref()).await?;
            let pattern = Pattern::new(seed.wrapping_add(index as u64));
            let body: Arc<[u8]> = pattern.chunk(0, payload_bytes).into();
            flow.exchange(&body).await?;
            Ok::<_, Failure>((Arc::new(flow), body))
        });
    }
    let mut search = RateSearch {
        flows: Vec::new(),
        cpu,
        receiver,
        next_id: 1,
    };
    while let Some(joined) = opening.join_next().await {
        search
            .flows
            .push(joined.map_err(|e| fail("prepare UDP flow", e))??);
    }
    search.search(windows.0, windows.1).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn target_queue_overflow_is_observable() {
        let target = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        rustix::net::sockopt::set_socket_recv_buffer_size(&target, 4096).unwrap();
        let dest = target.local_addr().unwrap();
        let sender = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        assert_eq!(queue_drops(&target), Some(0));
        for _ in 0..64 {
            sender.send_to(&[0; 1200], dest).await.unwrap();
        }
        assert!(queue_drops(&target).is_some_and(|drops| drops > 0));
    }

    #[test]
    fn loss_and_driver_shortfall_are_separate() {
        let mut trial = RateTrial {
            offered_pps: 1000,
            planned: 600,
            sent: 600,
            received: 594,
            duration_ms: 600,
            target_drops: None,
            lower_bound: false,
        };
        assert!(trial.passed());
        assert_eq!(trial.packets_per_s(), 990.0);
        let cpu = CpuDelta {
            ns: 594_000,
            method: "test".into(),
            resolution_ns: 1,
        };
        assert_eq!(trial.cpu_ms_per_million_packets(&cpu), 1000.0);
        trial.received -= 1;
        assert!(trial.driver_kept_up());
        assert!(!trial.passed());
        assert!(!trial.measurement_limited());
        trial.target_drops = Some(1);
        assert!(trial.measurement_limited());
        assert!(!trial.passed());
        trial.received -= 1;
        assert!(!trial.measurement_limited());
        trial.sent = 593;
        trial.received = 593;
        assert!(!trial.passed());
    }

    #[test]
    fn detects_corruption_and_deduplicates_reordering_and_stale_packets() {
        let body = [0; 64];
        let mut packet = body;
        let mut seen = [false; 2];
        packet[..8].copy_from_slice(&2u64.to_be_bytes());
        packet[15] = 1;
        assert!(count_packet(&packet, 2, &body, &mut seen).unwrap());
        assert!(!count_packet(&packet, 2, &body, &mut seen).unwrap());
        packet[15] = 0;
        assert!(count_packet(&packet, 2, &body, &mut seen).unwrap());
        assert!(!count_packet(&packet, 3, &body, &mut seen).unwrap());
        packet[16] = 1;
        assert!(
            count_packet(&packet, 2, &body, &mut seen)
                .unwrap_err()
                .integrity
        );
    }

    #[test]
    fn schedule_preserves_rate_across_flows() {
        let trial = Trial {
            id: 1,
            rate: 1234,
            slots: 150,
            start: Instant::now(),
            flows: 8,
        };
        let planned: u32 = (0..8).map(|flow| trial.due(trial.slots, flow)).sum();
        assert_eq!(planned, 740);
        assert_eq!(trial.due(trial.slots, 0), 93);
        assert_eq!(trial.due(trial.slots, 7), 92);
    }
}
