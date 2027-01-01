//! Client-initiated TCP streams. Connection and credit survive wire rekeying.
//! Only long headers are negotiated.
mod flow;
mod packet;
mod pipe;
mod stripes;
mod upload;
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
use upload::{Sent, Upload};

pub(super) const CAP: u64 = 1 << 3;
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
pub(super) struct Streams {
    pool: BufPool,
    open: mpsc::Receiver<Open>,
    wake: Arc<Notify>,
    token: [u8; 4],
    flows: BTreeMap<u64, Flow>,
    order: VecDeque<u64>,
    next_id: u64,
    outgoing: BTreeMap<u64, Sent>,
    upload: Upload,
    diag: Option<Box<upload::diag::Stats>>,
    number: u64,
    received: Received,
    stripes: stripes::Stripes,
    ended: bool,
    report: bool,
    explicit: bool,
    sent: u64,
    max_data: u64,
    limit: u64,
    per_flow: u64,
    used: u64,
    consumed: u64,
    offered: u64,
    credit_due: Option<Instant>,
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
            // Connection credit (id 0) gets one turn per round, even under load.
            order: VecDeque::from([0]),
            next_id: 1,
            outgoing: BTreeMap::new(),
            upload: Upload::default(),
            diag: std::env::var_os("RIVULET_TSUBASA_DIAG").map(|_| Box::default()),
            number: 0,
            received: Received::default(),
            stripes: Default::default(),
            ended: false,
            report: false,
            explicit: false,
            sent: 0,
            max_data: 1080,
            limit: 4 * DEFAULT,
            per_flow: DEFAULT,
            used: 0,
            consumed: 0,
            offered: TOTAL,
            credit_due: None,
        },
    )
}

impl Streams {
    pub(super) fn set_frame_limit(&mut self, limit: usize) {
        // Long STREAM header, number, floor, stripe, credit and DATA
        // with maximum-width varints. Already issued packets stay intact.
        self.max_data = limit.saturating_sub(80).min(1080) as u64;
    }

    fn frame(&self, data: &[u8]) -> Vec<u8> {
        let mut frame = Vec::with_capacity(data.len() + 7);
        frame.push(15);
        frame.extend((data.len() as u16).to_be_bytes());
        frame.extend(self.token);
        frame.extend(data);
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
            if id == 0 {
                self.order.push_back(id);
                if let Some(frame) = self.connection_credit() {
                    return Some(frame);
                }
                continue;
            }
            let Some(flow) = self.flows.get_mut(&id) else {
                continue;
            };
            let before = flow.sent;
            let (body, done) = flow.output(
                id,
                self.limit.saturating_sub(self.sent).min(self.max_data),
                &mut self.consumed,
                &mut self.sent,
            );
            if let Some(stats) = &mut self.diag {
                stats.output(id, flow, before, self.sent >= self.limit);
            }
            if done {
                self.remove(id)
            } else {
                self.order.push_back(id)
            }
            if !body.is_empty() {
                return Some(self.issue(body));
            }
        }
        // An otherwise idle scan may have collected reads after id 0's turn.
        self.connection_credit()
    }

    fn connection_credit(&mut self) -> Option<Vec<u8>> {
        let next = self.consumed + TOTAL;
        let pending = next - self.offered;
        // Stalled readers may hold more than half the connection window.
        // Near exhaustion even a small read must eventually unblock the peer.
        if pending == 0 || (pending < TOTAL / 2 && self.offered - self.used > WINDOW / 2) {
            return None;
        }
        if pending < WINDOW / 2 {
            let now = Instant::now();
            let due = self
                .credit_due
                .get_or_insert_with(|| now + Duration::from_millis(10));
            if now < *due {
                return None;
            }
        }
        self.credit_due = None;
        self.offered = next;
        let mut body = vec![3, 0];
        put(&mut body, self.offered);
        Some(self.issue(body))
    }
    // A bounded burst can reuse the outer readiness decision. Never
    // bypass a pending receipt, a due retry or a newly opened flow.
    pub(super) fn try_data(&mut self) -> Option<Vec<u8>> {
        if self.ended
            || self.report
            || !self.open.is_empty()
            || !self.can_send()
            || self
                .upload
                .deadline()
                .is_some_and(|due| due <= Instant::now())
        {
            return None;
        }
        self.send_one()
    }

    pub fn take_report(&mut self) -> Option<Vec<u8>> {
        std::mem::take(&mut self.report).then(|| self.received.ack(&self.stripes, self.token))
    }

    pub async fn next(&mut self) -> Option<Vec<u8>> {
        loop {
            if self.ended {
                return None;
            }
            // A busy sender may never reach the idle select below.
            if self.stripes.finished() {
                let recovered = self.stripes.finish().await.ok()?;
                self.recover(recovered);
            }
            if let Some(reply) = self.take_report() {
                return Some(reply);
            }
            let now = Instant::now();
            let deadline = self
                .upload
                .deadline()
                .unwrap_or(now + Duration::from_secs(60));
            if now >= deadline {
                return self.retry(now);
            }
            let ready = self.can_send();
            if ready
                && let Ok(request) = self.open.try_recv()
                && let Some(packet) = self.accept(request)
            {
                return Some(packet);
            }
            if ready && let Some(packet) = self.send_one() {
                return Some(packet);
            }
            let credit_due = self.credit_due.filter(|_| ready);
            let wake = credit_due.map_or(deadline, |due| due.min(deadline));
            tokio::select! {
                request=self.open.recv(), if ready=>{
                    if let Some(packet)=self.accept(request?){return Some(packet)}
                }
                result=self.stripes.finish(), if self.stripes.busy()=>self.recover(result.ok()?),
                ()=self.wake.notified()=>{}
                ()=tokio::time::sleep_until(wake),if !self.outgoing.is_empty() || credit_due.is_some()=>{}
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
            self.acknowledge(ack, Instant::now());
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
            // Even a duplicate can retire an in-flight repair.
            self.stripes.retire(self.received.floor);
            return;
        }
        let recovered = self.stripes.accept(&packet, self.received.floor);
        self.deliver(packet);
        self.recover(recovered);
    }
    fn recover(&mut self, recovered: Vec<Vec<u8>>) {
        self.report |= !recovered.is_empty();
        for bytes in recovered {
            if let Some(repaired) = packet::parse(&bytes)
                && self.received.mark(repaired.number, self.received.floor)
            {
                self.deliver(repaired)
            }
        }
    }
    fn deliver(&mut self, packet: packet::Packet<'_>) {
        for event in packet.events() {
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
