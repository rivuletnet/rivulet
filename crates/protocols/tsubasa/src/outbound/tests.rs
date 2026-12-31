use super::*;
use rivulet_core::{component::DirectSocket, flow::Network, tag::Tag};
use rivulet_transport::carrier::Server;
use std::{
    future::pending,
    io,
    task::{Context, Waker},
};

struct Offline;

impl Dialer for Offline {
    fn capabilities(&self) -> &Capabilities {
        &CAPABILITIES
    }

    fn connect<'a>(
        &'a self,
        _: &'a FlowContext,
        _: &'a Target,
    ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        panic!("direct TCP connection")
    }

    fn open_datagrams<'a>(
        &'a self,
        _: &'a FlowContext,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        panic!("direct UDP session")
    }
}

impl DirectUdp for Offline {
    fn bind(&self, _: bool, _: u16) -> io::Result<Option<DirectSocket>> {
        panic!("unexpected tunnel socket")
    }
}

impl Resolver for Offline {
    fn resolve<'a>(
        &'a self,
        name: &'a DomainName,
        _: ResolveStrategy,
    ) -> BoxFuture<'a, Result<Vec<IpAddr>, FlowError>> {
        match name.as_str() {
            "v6.example" => Box::pin(async { Ok(vec!["2001:db8::1".parse().unwrap()]) }),
            "pending.example" => Box::pin(pending()),
            _ => panic!("unexpected name"),
        }
    }
}

fn settings() -> ValidatedSettings {
    Box::new(Arc::new(Settings {
        server: Server::parse("tunnel.example", 1234).unwrap(),
        address: "10.1.2.3".parse().unwrap(),
        password: "secret".to_owned().into(),
        fec: false,
        obfs: false,
        paths: 1,
    }))
}

fn context() -> BuildContext {
    BuildContext::new(
        Arc::new(Offline),
        Arc::new(Offline),
        BufPool::new(1 << 20),
        CancellationToken::new(),
    )
}

fn flow(name: &str) -> FlowContext {
    FlowContext::new(
        Network::Tcp,
        Tag::new("test").unwrap(),
        "127.0.0.1:3000".parse().unwrap(),
        Target::Domain(DomainName::new(name).unwrap(), 99),
        Default::default(),
    )
}

#[test]
fn requires_direct_udp_and_refuses_detour() {
    assert!(TsubasaFactory.build(&settings(), context()).is_err());
    let mut ctx = context().with_direct_udp(Arc::new(Offline));
    ctx.detoured = true;
    assert!(TsubasaFactory.build(&settings(), ctx).is_err());
}

#[tokio::test]
async fn unusable_targets_do_not_start_a_tunnel_or_bypass_it() {
    let udp = Arc::new(Offline);
    let ctx = context().with_direct_udp(udp.clone());
    let cancel = ctx.cancel.clone();
    let owners = Arc::strong_count(&udp);
    let outbound = TsubasaFactory.build(&settings(), ctx).unwrap();
    let mut v6 = flow("v6.example");
    v6.to_self = true;
    let err = outbound
        .connect(&v6, v6.original_target())
        .await
        .unwrap_err();
    assert_eq!(err.kind, FlowErrorKind::Unsupported);

    let lookup = flow("pending.example");
    let mut dial = outbound.connect(&lookup, lookup.original_target());
    assert!(
        dial.as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
    cancel.cancel();
    assert_eq!(dial.await.unwrap_err().kind, FlowErrorKind::Cancelled);
    assert_eq!(
        Arc::strong_count(&udp),
        owners,
        "only the connector holds egress"
    );
}

#[tokio::test]
async fn session_key_lifetime_matches_the_outbound() {
    let connector = Connector {
        #[cfg(target_os = "ios")]
        base_dir: None,
        #[cfg(not(target_os = "ios"))]
        key: Arc::default(),
        settings: settings().downcast_ref::<Arc<Settings>>().unwrap().clone(),
        egress: Arc::new(Offline),
        node_resolver: Arc::new(Offline),
        strategy: context().strategy,
        pool: context().pool,
        compact: true,
        cancel: CancellationToken::new(),
    };
    #[cfg(target_os = "ios")]
    assert_eq!(connector.psk().await.unwrap_err().kind, FlowErrorKind::Auth);
    #[cfg(not(target_os = "ios"))]
    {
        let (first, other) = tokio::try_join!(connector.psk(), connector.psk()).unwrap();
        assert!(Arc::ptr_eq(&first, &other));
        let key = Arc::downgrade(&first);
        drop((first, other));
        assert!(key.upgrade().is_some());
        drop(connector);
        assert!(key.upgrade().is_none());
    }
}
