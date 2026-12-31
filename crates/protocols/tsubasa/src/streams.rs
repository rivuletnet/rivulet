//! Client-initiated TCP streams. Connection and credit survive wire rekeying.
//! Only long headers are negotiated. Each upload stripe holds one packet.
mod flow;
mod packet;
mod pipe;
mod stripes;
use flow::{DEFAULT, Flow, TOTAL, WINDOW};
use packet::{Event, Received, put};
use rivulet_core::{
    buf::BufPool,
    error::{FlowError, FlowErrorKind},
    stream::Duplex,
};
use std::{
    collections::{BTreeMap, VecDeque},
    net::SocketAddr,
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::{Notify, mpsc, oneshot},
    time::Instant,
};

pub(super) const CAP: u64 = 1 << 3;
const MAX_PENDING: usize = 64;
const MAX_FLOWS: usize = 256;
struct Open(SocketAddr, oneshot::Sender<Duplex>);
pub(super) struct Handle(mpsc::Sender<Open>);
impl Handle {
    pub async fn connect(&self, remote: SocketAddr) -> Result<Duplex, FlowError> {
        let (tx, rx) = oneshot::channel();
        let closed = || FlowError::new(FlowErrorKind::Io, "Tsubasa stream unavailable");
        self.0.send(Open(remote, tx)).await.map_err(|_| closed())?;
        rx.await.map_err(|_| closed())
    }
}
struct Sent {
    bytes: Vec<u8>,
    due: Instant,
    attempts: u8,
}
pub(super) struct Streams {
    pool: BufPool,
    open: mpsc::Receiver<Open>,
    wake: Arc<Notify>,
    token: [u8; 4],
    flows: BTreeMap<u64, Flow>,
    order: VecDeque<u64>,
    next_id: u64,
    outgoing: BTreeMap<u64, Sent>,
    number: u64,
    received: Received,
    stripes: stripes::Stripes,
    ended: bool,
    report: bool,
    explicit: bool,
    sent: u64,
    limit: u64,
    per_flow: u64,
    used: u64,
    consumed: u64,
    offered: u64,
}

pub(super) fn channel(pool: BufPool) -> (Handle, Streams) {
    let (tx, open) = mpsc::channel(32);
    let token = (rivulet_tls::crypto::random_u64() as u32 | 0x80000000).to_be_bytes();
    (
        Handle(tx),
        Streams {
            pool,
            open,
            wake: Arc::default(),
            token,
            flows: BTreeMap::new(),
            order: VecDeque::new(),
            next_id: 1,
            outgoing: BTreeMap::new(),
            number: 0,
            received: Received::default(),
            stripes: Default::default(),
            ended: false,
            report: false,
            explicit: false,
            sent: 0,
            limit: 4 * DEFAULT,
            per_flow: DEFAULT,
            used: 0,
            consumed: 0,
            offered: TOTAL,
        },
    )
}

impl Streams {
    fn frame(&self, data: &[u8]) -> Vec<u8> {
        let mut frame = Vec::with_capacity(data.len() + 7);
        frame.push(15);
        frame.extend((data.len() as u16).to_be_bytes());
        frame.extend(self.token);
        frame.extend(data);
        frame
    }
    fn issue(&mut self, body: Vec<u8>) -> Vec<u8> {
        self.number += 1;
        let mut out = Vec::new();
        put(&mut out, self.number);
        let floor = self.outgoing.keys().next().copied().unwrap_or(self.number);
        put(&mut out, self.number - floor);
        out.extend(body);
        out.extend([11, 0, 0]);
        let frame = self.frame(&out);
        self.outgoing.insert(
            self.number,
            Sent {
                bytes: out,
                due: Instant::now() + Duration::from_millis(350),
                attempts: 0,
            },
        );
        frame
    }
    fn accept(&mut self, Open(addr, reply): Open) -> Option<Vec<u8>> {
        if self.flows.len() >= MAX_FLOWS {
            return None;
        }
        let (pipe, duplex) = pipe::pair(self.wake.clone(), self.pool.clone());
        reply.send(duplex).ok()?;
        let id = self.next_id;
        self.next_id += 2;
        self.flows.insert(id, Flow::new(pipe, self.per_flow));
        self.order.push_back(id);
        let mut body = Vec::new();
        if id == 1 {
            body.push(14);
            put(&mut body, WINDOW);
            put(&mut body, TOTAL);
        }
        body.push(5);
        put(&mut body, id);
        let address = addr.to_string();
        body.push(address.len() as u8);
        body.extend(address.as_bytes());
        Some(self.issue(body))
    }
    fn remove(&mut self, id: u64) {
        if let Some(f) = self.flows.remove(&id) {
            let p = f.pipe.lock().unwrap();
            self.consumed += f.used - (f.read - p.input.len() as u64 - p.consumed);
        }
    }
    fn send_one(&mut self) -> Option<Vec<u8>> {
        for _ in 0..self.order.len() {
            let id = self.order.pop_front()?;
            let Some(flow) = self.flows.get_mut(&id) else {
                continue;
            };
            let (body, done) = flow.output(
                id,
                self.limit.saturating_sub(self.sent),
                &mut self.consumed,
                &mut self.sent,
            );
            if done {
                self.remove(id)
            } else {
                self.order.push_back(id)
            }
            if !body.is_empty() {
                return Some(self.issue(body));
            }
        }
        if self.consumed + TOTAL / 2 >= self.offered {
            self.offered = self.consumed + TOTAL;
            let mut body = vec![3, 0];
            put(&mut body, self.offered);
            return Some(self.issue(body));
        }
        None
    }
    pub fn take_report(&mut self) -> Option<Vec<u8>> {
        std::mem::take(&mut self.report).then(|| self.frame(&self.received.ack(&self.stripes)))
    }

    pub async fn next(&mut self) -> Option<Vec<u8>> {
        loop {
            if self.ended {
                return None;
            }
            if let Some(reply) = self.take_report() {
                return Some(reply);
            }
            let now = Instant::now();
            let mut deadline = now + Duration::from_secs(60);
            for pending in self.outgoing.values_mut() {
                if now >= pending.due {
                    if pending.attempts >= 8 {
                        return None;
                    }
                    pending.attempts += 1;
                    pending.due = now + Duration::from_millis(350 << pending.attempts.min(3));
                    let data = pending.bytes.clone();
                    return Some(self.frame(&data));
                }
                deadline = deadline.min(pending.due);
            }
            let ready = self.outgoing.len() < MAX_PENDING;
            if ready
                && let Ok(request) = self.open.try_recv()
                && let Some(packet) = self.accept(request)
            {
                return Some(packet);
            }
            if ready && let Some(packet) = self.send_one() {
                return Some(packet);
            }
            tokio::select! {
                request=self.open.recv(), if ready=>{
                    if let Some(packet)=self.accept(request?){return Some(packet)}
                }
                ()=self.wake.notified()=>{}
                ()=tokio::time::sleep_until(deadline),if !self.outgoing.is_empty()=>{}
            }
        }
    }
    pub fn input(&mut self, frame: &[u8]) {
        let Some((&[15, a, b, t0, t1, t2, t3], rest)) = frame.split_first_chunk::<7>() else {
            return;
        };
        if self.token != [t0, t1, t2, t3] {
            return;
        }
        let Some(data) = rest.get(..u16::from_be_bytes([a, b]) as usize) else {
            return;
        };
        if let Some(flags) = data.strip_prefix(&[0])
            && !flags.is_empty()
            && flags.len() >= 2
            && flags[0] as usize == flags.len() - 1
            && flags[1..].iter().all(|&b| b == 15)
        {
            self.ended = true;
            return;
        }
        let Some(packet) = packet::parse(data) else {
            return;
        };
        if let Some(ack) = &packet.ack {
            if ack.last > self.number {
                return;
            }
            self.outgoing.retain(|n, _| *n >= ack.next);
            for n in &ack.complete {
                self.outgoing.remove(n);
            }
            // Fast retransmit once when three newer packets have passed a
            // confirmed gap. Ignore stripes beyond a truncated report.
            for (&n, pending) in self.outgoing.range_mut(..ack.settled) {
                if n + 3 <= ack.last && pending.attempts == 0 {
                    pending.due = Instant::now();
                }
            }
        }
        if packet.number == 0 {
            return;
        }
        if packet
            .number
            .saturating_sub(packet.floor.max(self.received.next))
            > 65536
        {
            return;
        }
        self.report = true;
        if !self.received.mark(packet.number, packet.floor) {
            return;
        }
        let recovered = self.stripes.accept(&packet, self.received.floor);
        self.deliver(packet);
        for bytes in recovered {
            if let Some(repaired) = packet::parse(&bytes)
                && self.received.mark(repaired.number, self.received.floor)
            {
                self.deliver(repaired)
            }
        }
    }
    fn deliver(&mut self, packet: packet::Packet<'_>) {
        for event in packet.events {
            match event {
                Event::Credit(0, value) => {
                    self.explicit = true;
                    self.limit = self.limit.max(value)
                }
                Event::Credit(id, value) => {
                    if let Some(f) = self.flows.get_mut(&id) {
                        f.limit = if f.explicit {
                            f.limit.max(value)
                        } else {
                            value
                        };
                        f.explicit = true;
                    }
                }
                Event::Initial(single, total) => {
                    self.per_flow = single;
                    if !self.explicit {
                        self.limit = total;
                    }
                    for f in self.flows.values_mut() {
                        if !f.explicit {
                            f.limit = single
                        }
                    }
                }
                Event::Reset(id) => self.remove(id),
                Event::Data(id, offset, bytes, fin) => {
                    if let Some(f) = self.flows.get_mut(&id) {
                        match f.receive(offset, bytes, fin, self.offered.saturating_sub(self.used))
                        {
                            Some(extra) => self.used += extra,
                            None => f.pipe.lock().unwrap().fail(),
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
