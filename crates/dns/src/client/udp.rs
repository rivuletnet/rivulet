//! Plain DNS over UDP through a dialer's datagram session, with TCP for truncated answers.
use super::{Common, Transport, flow, random_id, stream};
use crate::{
    message::{self, Question},
    upstream::{Exchange, ServerInfo, Upstream},
};
use hickory_proto::op::Message;
use ipnet::IpNet;
use rivulet_core::{
    addr::Target,
    buf::BufPool,
    component::{BoxFuture, Dialer},
    datagram::Datagram,
    error::{FlowError, FlowErrorKind},
    flow::Network,
    tag::Tag,
};
use std::{future::poll_fn, time::Duration};
use tokio::time::{Instant, sleep_until};

/// How long a query waits before it is sent again: past what a resolver with
/// the answer at hand takes, since one lost packet holds up a connection for
/// all of it. Each wait after it is twice as long.
const RESEND: Duration = Duration::from_millis(400);
/// A short timeout still leaves room for this many sends.
const SENDS: u32 = 3;
/// A server that has left two sends unanswered for this long is one to stop
/// counting on.
pub(crate) const UNANSWERED: Duration = Duration::from_millis(1200);

pub(crate) struct UdpUpstream {
    common: Common,
    transport: Transport,
}
impl UdpUpstream {
    pub(crate) fn new(common: Common, transport: Transport) -> Self {
        Self { common, transport }
    }
}
impl Upstream for UdpUpstream {
    fn info(&self) -> &ServerInfo {
        &self.common.info
    }
    fn exchange<'a>(&'a self, question: &'a Question) -> BoxFuture<'a, Exchange> {
        Box::pin(self.common.bounded(async move {
            let t = &self.transport;
            let target = t.endpoints.pick().await?;
            let result = exchange(
                t.dialer.as_ref(),
                &t.tag,
                &target,
                question,
                self.common.subnet,
                self.common.timeout,
                &t.pool,
            )
            .await;
            if result.is_err() {
                t.endpoints.failed();
            }
            result
        }))
    }
}

async fn send(
    session: &mut rivulet_core::datagram::DatagramSession,
    pool: &BufPool,
    peer: &Target,
    bytes: &[u8],
) -> Result<(), FlowError> {
    let io = |e| FlowError::new(FlowErrorKind::Io, e);
    poll_fn(|cx| session.send.as_mut().poll_ready(cx))
        .await
        .map_err(io)?;
    let mut buf = pool.allocate(
        session.send.headroom(),
        bytes.len(),
        session.send.tailroom(),
    );
    buf.append(bytes);
    session
        .send
        .as_mut()
        .start_send(Datagram {
            peer: peer.clone(),
            payload: buf,
        })
        .map_err(io)?;
    poll_fn(|cx| session.send.as_mut().poll_flush(cx))
        .await
        .map_err(io)
}

/// Sends one question to `target` over UDP, resending while it goes
/// unanswered (the caller ends it once `budget` elapsed), and repeats it over TCP if the answer is truncated.
pub(crate) async fn exchange(
    dialer: &dyn Dialer,
    tag: &Tag,
    target: &Target,
    question: &Question,
    subnet: Option<IpNet>,
    budget: Duration,
    pool: &BufPool,
) -> Result<Message, FlowError> {
    let id = random_id();
    let bytes = message::encode(&question.to_query(id, subnet))?;
    let mut session = dialer
        .open_datagrams(&flow(Network::Udp, tag, target.clone()))
        .await?;
    let mut wait = RESEND.min(budget / SENDS);
    let mut resend = Instant::now();
    let response = loop {
        if Instant::now() >= resend {
            send(&mut session, pool, target, &bytes).await?;
            resend += wait;
            wait *= 2;
        }
        tokio::select! {
            packet = poll_fn(|cx| session.recv.as_mut().poll_recv(cx)) => {
                let packet = packet
                    .map_err(|e| FlowError::new(FlowErrorKind::Io, e))?
                    .ok_or_else(|| FlowError::new(FlowErrorKind::Io, "datagram session closed"))?;
                // A proxy may report the peer of a host-name target either
                // way; the question check below still guards the answer.
                if let (Target::Socket(expected), Target::Socket(peer)) = (target, &packet.peer)
                    && peer != expected
                {
                    continue;
                }
                // Ignore unrelated or malformed datagrams, as a spoofed reply would be.
                match message::decode(packet.payload.as_slice()) {
                    Ok(m) if question.check(id, &m).is_ok() => break m,
                    _ => continue,
                }
            }
            _ = sleep_until(resend) => {}
        }
    };
    if response.metadata.truncation {
        return stream::exchange_once(dialer, tag, target, question, subnet, pool).await;
    }
    Ok(response)
}
