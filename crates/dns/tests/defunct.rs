//! Keep this test in its own executable: Darwin invalidates all of *its* sockets.
#![cfg(any(target_os = "macos", target_os = "linux"))]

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
use rivulet_transport::EgressPolicy;
use std::{sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpStream, UdpSocket},
    time::timeout,
};

struct Answer;
impl QueryHandler for Answer {
    fn handle<'a>(
        &'a self,
        request: &'a Message,
        _: &'a ClientInfo,
    ) -> BoxFuture<'a, Option<Message>> {
        let mut response = Message::new(request.metadata.id, MessageType::Response, OpCode::Query);
        response.queries.clone_from(&request.queries);
        Box::pin(async move { Some(response) })
    }
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn invalidate_own_sockets() {
    unsafe extern "C" {
        fn pid_shutdown_sockets(pid: i32, level: i32) -> i32;
    }
    // SAFETY: scope is the current test executable, with scalar arguments
    // requesting SHUTDOWN_SOCKET_LEVEL_DISCONNECT_ALL.
    let result = unsafe { pid_shutdown_sockets(std::process::id() as i32, 2) };
    assert_eq!(result, 0);
}

#[tokio::test]
async fn defunct_dns_listeners_answer_on_the_original_port() {
    let (report, mut failures) = tokio::sync::mpsc::unbounded_channel();
    let ctx = build_context(CountingDialer::new()).with_direct_udp(Arc::new(EgressPolicy {
        failure: Some(Arc::new(move |role| {
            report.send(role).unwrap();
        })),
        ..Default::default()
    }));
    let inbound =
        Arc::new(DnsInbound::new("127.0.0.1:0".parse().unwrap(), &ctx, Arc::new(Answer)).unwrap());
    let addr = inbound.local_addr();
    let serve = tokio::spawn({
        let inbound = inbound.clone();
        async move { inbound.serve().await }
    });
    let mut query = Message::new(73, MessageType::Query, OpCode::Query);
    query.add_query(Query::query(
        Name::from_ascii("socket.test.").unwrap(),
        RecordType::A,
    ));
    let request = query.to_vec().unwrap();
    let mut buf = [0; 512];

    #[cfg(target_os = "macos")]
    invalidate_own_sockets();
    let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    #[cfg(target_os = "linux")]
    {
        use rivulet_core::component::Inbound;
        use std::net::Shutdown;
        let resources = inbound
            .handoff()
            .unwrap()
            .downcast::<rivulet_dns::DnsSockets>()
            .unwrap();
        let (udp, tcp) = resources.duplicate().unwrap().unwrap();
        udp.connect(client.local_addr().unwrap()).unwrap();
        socket2::SockRef::from(&udp)
            .shutdown(Shutdown::Write)
            .unwrap();
        socket2::SockRef::from(&tcp)
            .shutdown(Shutdown::Both)
            .unwrap();
        // Sending the reply on the write-shutdown socket delivers EPIPE.
        client.send_to(&request, addr).await.unwrap();
    }

    timeout(Duration::from_secs(12), async {
        let mut roles = [
            failures.recv().await.unwrap(),
            failures.recv().await.unwrap(),
        ];
        roles.sort();
        assert_eq!(roles, ["dns.tcp", "dns.udp"]);
        client.send_to(&request, addr).await.unwrap();
        let (n, from) = client.recv_from(&mut buf).await.unwrap();
        assert_eq!(from, addr);
        assert_eq!(Message::from_vec(&buf[..n]).unwrap().metadata.id, 73);
        let mut tcp = TcpStream::connect(addr).await.unwrap();
        tcp.write_u16(request.len() as u16).await.unwrap();
        tcp.write_all(&request).await.unwrap();
        let n = tcp.read_u16().await.unwrap() as usize;
        tcp.read_exact(&mut buf[..n]).await.unwrap();
        assert_eq!(Message::from_vec(&buf[..n]).unwrap().metadata.id, 73);
    })
    .await
    .expect("UDP and TCP should answer again on the same port");
    ctx.cancel.cancel();
    serve.await.unwrap().unwrap();
}
