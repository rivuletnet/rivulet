//! Runs our Naive outbound in-process behind a SOCKS5 front that behaves like
//! the official client's: the SOCKS reply goes out before the tunnel is
//! established, reads take up to 64 KiB, and a failed tunnel resets the
//! application socket.
use crate::Result;
use rivulet_core::{
    addr::{DomainName, Target},
    buf::BufPool,
    cancel::CancellationToken,
    component::{
        BoxFuture, BuildContext, Dialer, OutboundFactory, ResolveStrategy, Resolver,
        SettingsFactory,
    },
    error::{FlowError, FlowErrorKind},
    flow::{FlowContext, Network},
    generation::Generation,
    stream::Duplex,
    tag::Tag,
};
use rivulet_proto_naive::NaiveFactory;
use rivulet_transport::{DialOptions, SystemDialer};
use serde_json::json;
use std::{
    fs,
    future::poll_fn,
    net::{IpAddr, SocketAddr},
    path::Path,
    sync::Arc,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
};

/// Naive's read buffer for application sockets (`kBufferSize`).
const READ_SIZE: usize = 64 * 1024;

struct NoResolver;
impl Resolver for NoResolver {
    fn resolve<'a>(
        &'a self,
        _: &'a DomainName,
        _: ResolveStrategy,
    ) -> BoxFuture<'a, std::result::Result<Vec<IpAddr>, FlowError>> {
        Box::pin(async { Err(FlowError::new(FlowErrorKind::Dns, "loopback only")) })
    }
}

/// A running in-process client; dropping it stops the SOCKS front.
pub struct Client {
    task: JoinHandle<()>,
    cancel: CancellationToken,
}

impl Client {
    /// Stops the client like killing the official process.
    pub fn stop(self) {
        self.cancel.cancel();
        self.task.abort();
    }
}

/// Our outbound with the buffer pool and lifetime signal it was built with.
pub struct Outbound {
    /// The dialer opening tunnels through the proxy.
    pub dialer: Arc<dyn Dialer>,
    /// Buffers for writes into tunnels.
    pub pool: BufPool,
    /// Stops the outbound's background tasks.
    pub cancel: CancellationToken,
}

/// Builds our outbound for the proxy at `server` (named `naive.test`),
/// trusting the CA in `ca`. Each call has its own negotiation cache.
pub fn outbound(ca: &Path, server: SocketAddr, user: &str, password: &str) -> Result<Outbound> {
    outbound_with(ca, server, user, password, json!({}))
}

/// [`outbound`] with more settings fields, such as `udp_over_tcp`.
pub fn outbound_with(
    ca: &Path,
    server: SocketAddr,
    user: &str,
    password: &str,
    extra: serde_json::Value,
) -> Result<Outbound> {
    let factory = NaiveFactory::new();
    let mut settings = json!({
        "server": server.ip().to_string(),
        "server_port": server.port(),
        "username": user,
        "password": password,
        "tls": {"enabled": true, "server_name": "naive.test", "certificate": fs::read_to_string(ca)?}
    });
    if let (Some(settings), serde_json::Value::Object(extra)) = (settings.as_object_mut(), extra) {
        settings.extend(extra);
    }
    let settings = factory
        .validate(&settings)
        .map_err(|e| format!("invalid settings: {e:?}"))?;
    let pool = BufPool::new(256 << 20);
    let cancel = CancellationToken::new();
    let resolver: Arc<dyn Resolver> = Arc::new(NoResolver);
    let base = Arc::new(SystemDialer::new(
        resolver.clone(),
        pool.clone(),
        cancel.clone(),
        DialOptions::default(),
    ));
    let ctx = BuildContext::new(base, resolver, pool.clone(), cancel.clone())
        .with_direct_udp(Arc::new(rivulet_transport::EgressPolicy::default()))
        .with_tag(Tag::new("naive")?);
    let dialer = factory.build(&settings, ctx).map_err(|e| e.to_string())?;
    Ok(Outbound {
        dialer,
        pool,
        cancel,
    })
}

/// Starts our client for the proxy at `server` (named `naive.test`), trusting `ca`.
pub async fn launch(ca: &Path, server: SocketAddr) -> Result<(Client, SocketAddr)> {
    let Outbound {
        dialer: outbound,
        pool,
        cancel,
    } = outbound(ca, server, "user", "test")?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let task = tokio::task::spawn_local(async move {
        while let Ok((socket, peer)) = listener.accept().await {
            tokio::task::spawn_local(serve(socket, peer, outbound.clone(), pool.clone()));
        }
    });
    Ok((Client { task, cancel }, addr))
}

async fn serve(mut socket: TcpStream, peer: SocketAddr, outbound: Arc<dyn Dialer>, pool: BufPool) {
    let _ = socket.set_nodelay(true);
    let Ok(target) = socks(&mut socket).await else {
        return;
    };
    // The official client answers SOCKS before it connects upstream.
    let reply = [5, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    if socket.write_all(&reply).await.is_err() {
        return;
    }
    let ctx = FlowContext::new(
        Network::Tcp,
        Tag::new("socks").expect("valid tag"),
        peer,
        target.clone(),
        Generation::default(),
    );
    let tunnel = match outbound.connect(&ctx, &target).await {
        Ok(t) => t,
        Err(_) => {
            // Reset the application socket, as the official client does.
            let _ = socket.set_zero_linger();
            return;
        }
    };
    relay(socket, tunnel, pool).await;
}

async fn socks(s: &mut TcpStream) -> Result<Target> {
    let mut head = [0; 2];
    s.read_exact(&mut head).await?;
    let mut methods = vec![0; usize::from(head[1])];
    s.read_exact(&mut methods).await?;
    s.write_all(&[5, 0]).await?;
    let mut req = [0; 4];
    s.read_exact(&mut req).await?;
    if req[..3] != [5, 1, 0] {
        return Err("unsupported SOCKS request".into());
    }
    Ok(match req[3] {
        1 => {
            let mut a = [0; 6];
            s.read_exact(&mut a).await?;
            Target::Socket(SocketAddr::from((
                [a[0], a[1], a[2], a[3]],
                u16::from_be_bytes([a[4], a[5]]),
            )))
        }
        3 => {
            let n = s.read_u8().await?;
            let mut name = vec![0; usize::from(n)];
            s.read_exact(&mut name).await?;
            let port = s.read_u16().await?;
            Target::Domain(DomainName::new(std::str::from_utf8(&name)?)?, port)
        }
        _ => return Err("unsupported SOCKS address".into()),
    })
}

// Copies both ways; either side ending closes the whole tunnel, like
// `NaiveConnection`.
async fn relay(socket: TcpStream, tunnel: Duplex, pool: BufPool) {
    let (mut read, mut write) = socket.into_split();
    let Duplex { mut recv, mut send } = tunnel;
    let upload = async {
        loop {
            let mut buf = pool.allocate(send.headroom(), READ_SIZE, send.tailroom());
            let n = match read.read(&mut buf.spare_mut()[..READ_SIZE]).await {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            buf.commit(n);
            if poll_fn(|cx| send.as_mut().poll_ready(cx)).await.is_err()
                || send.as_mut().start_send(buf).is_err()
            {
                break;
            }
            if poll_fn(|cx| send.as_mut().poll_flush(cx)).await.is_err() {
                break;
            }
        }
        let _ = poll_fn(|cx| send.as_mut().poll_close(cx)).await;
    };
    let download = async {
        while let Ok(Some(buf)) = poll_fn(|cx| recv.as_mut().poll_recv(cx)).await {
            if write.write_all(buf.as_slice()).await.is_err() {
                break;
            }
        }
        let _ = write.shutdown().await;
    };
    tokio::select! {
        _ = upload => {}
        _ = download => {}
    }
}
