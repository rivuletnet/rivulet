//! More queries than can be answered at once.
mod common;

use common::{CountingDialer, build_context};
use rivulet_core::component::BoxFuture;
use rivulet_dns::{
    ClientInfo, DnsInbound, QueryHandler,
    hickory_proto::{
        op::{Message, MessageType, OpCode, Query},
        rr::{Name, RecordType},
    },
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::AsyncWriteExt,
    net::{TcpStream, UdpSocket},
    time::sleep,
};

/// Never answers, and counts what waits.
#[derive(Default)]
struct Stuck(AtomicUsize);
impl QueryHandler for Stuck {
    fn handle<'a>(&'a self, _: &'a Message, _: &'a ClientInfo) -> BoxFuture<'a, Option<Message>> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Box::pin(std::future::pending())
    }
}

fn query() -> Vec<u8> {
    let mut query = Message::new(7, MessageType::Query, OpCode::Query);
    query.add_query(Query::query(
        Name::from_ascii("flood.test.").unwrap(),
        RecordType::A,
    ));
    query.to_vec().unwrap()
}

/// Waits until the count has not moved for a while.
async fn settled(stuck: &Stuck) -> usize {
    let mut before = usize::MAX;
    loop {
        let now = stuck.0.load(Ordering::Relaxed);
        if now == before {
            return now;
        }
        before = now;
        sleep(Duration::from_millis(300)).await;
    }
}

#[tokio::test]
async fn unanswered_queries_do_not_pile_up() {
    let stuck = Arc::new(Stuck::default());
    let ctx = build_context(CountingDialer::new());
    let inbound = DnsInbound::new("127.0.0.1:0".parse().unwrap(), &ctx, stuck.clone()).unwrap();
    let addr = inbound.local_addr();
    tokio::spawn(async move { inbound.serve().await });

    let mut tcp = TcpStream::connect(addr).await.unwrap();
    let query = query();
    let mut framed = u16::try_from(query.len()).unwrap().to_be_bytes().to_vec();
    framed.extend(&query);
    tcp.write_all(&framed.repeat(500)).await.unwrap();
    assert_eq!(settled(&stuck).await, 64);

    let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    for n in 0..4000 {
        udp.send_to(&query, addr).await.unwrap();
        if n % 50 == 0 {
            sleep(Duration::from_millis(1)).await;
        }
    }
    assert_eq!(settled(&stuck).await, 64 + 1024);
}
