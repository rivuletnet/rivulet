//! What a flow learns of its setup from an endpoint on loopback.
#[path = "../../../engine/tests/support/https.rs"]
mod https;

use rivulet_core::{
    addr::{DomainName, Target},
    buf::BufPool,
    cancel::CancellationToken,
    component::{
        BoxFuture, BuildContext, Dialer, OutboundFactory, ResolveStrategy, Resolver,
        SettingsFactory,
    },
    error::FlowError,
    flow::{FlowContext, Milestone, Network, TimingObserver},
    generation::Generation,
    tag::Tag,
};
use rivulet_proto_trusttunnel::TrustTunnelFactory;
use rivulet_transport::{DialOptions, SystemDialer};
use serde_json::json;
use std::{
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpListener, time::Instant};

/// How long the endpoint takes to reach a target.
const SITE: Duration = Duration::from_millis(100);
/// A target the endpoint cannot reach.
const UNREACHABLE: &str = "192.0.2.9:80";

struct NoResolver;
impl Resolver for NoResolver {
    fn resolve<'a>(
        &'a self,
        _: &'a DomainName,
        _: ResolveStrategy,
    ) -> BoxFuture<'a, Result<Vec<IpAddr>, FlowError>> {
        panic!("the node is an address")
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Seen {
    Reached(Milestone),
    /// Another flow's session, or a new one, with this round trip.
    Reused(Option<Duration>),
    NodeRtt(Duration),
}

#[derive(Default)]
struct Timings(Mutex<Vec<(Seen, Instant)>>);
impl Timings {
    fn push(&self, seen: Seen) {
        self.0.lock().unwrap().push((seen, Instant::now()));
    }
}
impl TimingObserver for Timings {
    fn reached(&self, milestone: Milestone) {
        self.push(Seen::Reached(milestone));
    }
    fn reused(&self, rtt: Option<Duration>) {
        self.push(Seen::Reused(rtt));
    }
    fn node_rtt(&self, rtt: Duration) {
        self.push(Seen::NodeRtt(rtt));
    }
}

/// Answers each CONNECT once it "reached" the target.
async fn endpoint(tls: rivulet_tls::ServerConfig) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let tls = tls.accept(tcp).await.unwrap();
            tokio::spawn(async move {
                let mut connection = h2::server::handshake(tls).await.unwrap();
                while let Some(Ok((request, mut respond))) = connection.accept().await {
                    let refused = request.uri().authority().unwrap() == UNREACHABLE;
                    tokio::spawn(async move {
                        tokio::time::sleep(SITE).await;
                        let status = if refused { 502 } else { 200 };
                        let answer = http::Response::builder().status(status).body(()).unwrap();
                        respond.send_response(answer, refused).unwrap()
                    });
                }
            });
        }
    });
    address
}

/// Connects to `target` and returns what the flow saw.
async fn connect(dialer: &dyn Dialer, target: &str) -> (bool, Vec<(Seen, Instant)>) {
    let target = Target::Socket(target.parse().unwrap());
    let mut flow = FlowContext::new(
        Network::Tcp,
        Tag::new("test").unwrap(),
        "127.0.0.1:1".parse().unwrap(),
        target.clone(),
        Generation::default(),
    );
    let timings = Arc::new(Timings::default());
    let observer: Arc<dyn TimingObserver> = timings.clone();
    flow.timing = Some(Arc::downgrade(&observer));
    let connected = dialer.connect(&flow, &target).await.is_ok();
    let seen = std::mem::take(&mut *timings.0.lock().unwrap());
    (connected, seen)
}

/// The site's share of a flow's setup is the wait between the request and
/// the answer less a round trip to the node: a flow learns all three, on a
/// session of its own as on one it shares.
#[tokio::test]
async fn a_flow_learns_when_the_endpoint_reached_its_target() {
    let (ca, tls) = https::tls(&[b"h2"]);
    let address = endpoint(tls).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("ca.pem"), ca).unwrap();
    let factory = TrustTunnelFactory;
    let settings = factory
        .validate(&json!({
            "server": "127.0.0.1", "server_port": address.port(),
            "username": "user", "password": "password",
            "tls": {"server_name": "example.org", "certificate_path": dir.path().join("ca.pem")},
        }))
        .unwrap();
    let pool = BufPool::new(16 << 20);
    let cancel = CancellationToken::new();
    let resolver: Arc<dyn Resolver> = Arc::new(NoResolver);
    let dialer = factory
        .build(
            &settings,
            BuildContext::new(
                Arc::new(SystemDialer::new(
                    resolver.clone(),
                    pool.clone(),
                    cancel.clone(),
                    DialOptions::default(),
                )),
                resolver,
                pool,
                cancel,
            ),
        )
        .unwrap();

    for (target, reached) in [
        ("192.0.2.1:80", true),
        ("192.0.2.2:80", true),
        (UNREACHABLE, false),
    ] {
        let (connected, seen) = connect(dialer.as_ref(), target).await;
        assert_eq!(connected, reached, "{target}: {seen:?}");
        let at = |milestone| {
            seen.iter()
                .find(|(s, _)| *s == Seen::Reached(milestone))
                .map(|(_, at)| *at)
        };
        let rtt = seen.iter().find_map(|(s, _)| match s {
            Seen::NodeRtt(rtt) | Seen::Reused(Some(rtt)) => Some(*rtt),
            _ => None,
        });
        assert!(rtt.is_some_and(|rtt| rtt < SITE), "{target}: {seen:?}");
        let requested = at(Milestone::Requested).expect("the request");
        match at(Milestone::Confirmed) {
            Some(confirmed) => assert!(reached && confirmed - requested >= SITE, "{seen:?}"),
            None => assert!(!reached, "{target}: {seen:?}"),
        }
    }
}
