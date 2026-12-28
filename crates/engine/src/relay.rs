//! Moving owned buffers between the two sides of a stream flow.
use crate::{
    telemetry::Counter,
    transfer::{
        Dir, Moves,
        path::{PathSlot, READ_EVERY},
    },
};
use futures_util::future::BoxFuture;
use rivulet_core::reason::Reason;
use rivulet_core::{
    cancel::CancellationToken,
    error::{FlowError, FlowErrorKind},
    stream::{Duplex, RawSocket, Receive, RecvStream, SendStream},
};
use std::{
    future::poll_fn,
    io,
    pin::Pin,
    sync::atomic::{AtomicU64, Ordering},
    task::Poll,
    time::Duration,
};
use tokio::time::{Instant, sleep_until};

/// Where a relay failed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Side {
    /// Moving data from the client toward the destination.
    Upload,
    /// Moving data from the destination back to the client.
    Download,
    /// The client side of a datagram session.
    Client,
}

/// Which end of a flow an error came from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Peer {
    /// The app's side: the inbound stream or datagram session. Its errors
    /// are the app's doing (it reset or closed the connection), not the
    /// network's.
    App,
    /// The outbound side: the destination, or the node and its session.
    Remote,
}

/// A relay failure, reduced to what is safe to report: the direction, the
/// end it came from and the I/O error category. The error's message is
/// dropped because protocol errors can quote addresses or credentials.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Failure {
    pub side: Side,
    pub peer: Peer,
    pub kind: io::ErrorKind,
    pub node_handshake: Option<FlowErrorKind>,
    /// The node answered late that it could not reach the destination,
    /// such as a CONNECT reply that arrives after Fast Open.
    pub destination_reply: bool,
}
impl Failure {
    pub fn new(side: Side, peer: Peer, error: &io::Error) -> Self {
        let flow = (peer == Peer::Remote).then(|| flow_error(error)).flatten();
        Self {
            side,
            peer,
            kind: error.kind(),
            node_handshake: flow
                .filter(|error| !error.is_destination_reply())
                .map(|error| error.kind),
            destination_reply: flow.is_some_and(FlowError::is_destination_reply),
        }
    }
    fn side(self) -> &'static str {
        match self.side {
            Side::Upload => "upload",
            Side::Download => "download",
            Side::Client => "client",
        }
    }
    fn peer(self) -> &'static str {
        match self.peer {
            Peer::App => "app",
            Peer::Remote => "remote",
        }
    }

    /// Whether the network or the node failed the flow, as opposed to the
    /// app ending its side abruptly.
    pub fn remote(self) -> bool {
        self.peer == Peer::Remote
    }

    /// Whether one side dropped a flow that `received` something, which is no
    /// failure: browsers and servers reset connections they are done with.
    pub fn hung_up(self, received: bool) -> bool {
        let reset = self.kind == io::ErrorKind::ConnectionReset && !self.unreached();
        received && (reset || !self.remote())
    }

    /// Whether the node said it could not reach the destination, or did not
    /// get as far as trying.
    pub fn unreached(self) -> bool {
        self.node_handshake.is_some() || self.destination_reply
    }

    /// Short description such as `app upload: connection reset` (the app
    /// reset the connection) or `remote download: connection reset`.
    pub fn describe(self) -> String {
        match self.side {
            Side::Client => format!("{}: {}", self.side(), self.kind),
            _ => format!("{} {}: {}", self.peer(), self.side(), self.kind),
        }
    }

    pub fn reason(self) -> Reason {
        Reason::flow_relay_failed(
            self.side().into(),
            self.peer().into(),
            self.kind.to_string(),
        )
    }
}

/// The outbound's own account of `error`, possibly under the I/O errors
/// that carry it (such as a lazy carrier's rejection).
fn flow_error(error: &io::Error) -> Option<&FlowError> {
    let mut next: Option<&(dyn std::error::Error + 'static)> = error.get_ref().map(|e| e as _);
    while let Some(error) = next {
        if let Some(flow) = error.downcast_ref::<FlowError>() {
            return Some(flow);
        }
        next = match error.downcast_ref::<io::Error>() {
            Some(io) => io.get_ref().map(|e| e as _),
            None => error.source(),
        };
    }
    None
}

/// The end of one direction an error came from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Spot {
    /// The stream read from.
    Source,
    /// The stream written to.
    Sink,
}
type PumpError = (Spot, io::Error);
fn at(spot: Spot) -> impl FnOnce(io::Error) -> PumpError {
    move |error| (spot, error)
}

/// Why a relay ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum End {
    /// Both directions finished, or the remote ended the flow and refused
    /// the rest of the upload.
    Completed,
    /// One side failed; the other was torn down.
    Failed(Failure),
    /// Nothing moved in either direction for the idle timeout.
    Idle,
    /// The flow's cancellation token fired.
    Cancelled,
}

/// Shown the first chunk a direction moves through the daemon, and those
/// after it for as long as it asks for more. A closure is shown the first
/// alone.
pub(crate) trait Watch: Sync {
    /// `chunk` is about to be sent on; whether to be shown the next one too.
    fn chunk(&self, chunk: &[u8]) -> bool;
    /// Whether it saw a chunk and asked for more. The direction is not
    /// spliced meanwhile.
    fn waiting(&self) -> bool {
        false
    }
}
impl<F: Fn(&[u8]) + Sync> Watch for F {
    fn chunk(&self, chunk: &[u8]) -> bool {
        self(chunk);
        false
    }
}
pub(crate) type FirstChunk<'a> = &'a dyn Watch;

/// Last time payload moved, in milliseconds since the relay started.
#[derive(Debug)]
pub(crate) struct Activity {
    start: Instant,
    last_ms: AtomicU64,
    /// The direction that finished first: [`Activity::UP`] when the
    /// client ended its upload, [`Activity::DOWN`] when the remote ended
    /// the download; zero before either.
    first_end: std::sync::atomic::AtomicU8,
    /// What had been downloaded when the client ended its upload.
    left_with: AtomicU64,
}
impl Activity {
    /// A flow that is setting up, processing datagrams or being reclaimed.
    const BUSY: u64 = u64::MAX;

    const UP: u8 = 1;
    const DOWN: u8 = 2;

    pub fn new() -> Self {
        Self {
            start: Instant::now(),
            last_ms: AtomicU64::new(Self::BUSY),
            first_end: std::sync::atomic::AtomicU8::new(0),
            left_with: AtomicU64::new(0),
        }
    }
    /// A direction reached its source's end; the first one counts.
    pub fn ended(&self, upload: bool) {
        let side = if upload { Self::UP } else { Self::DOWN };
        let _ = self
            .first_end
            .compare_exchange(0, side, Ordering::Relaxed, Ordering::Relaxed);
    }
    /// Whether the client ended its side first and got nothing after that:
    /// it closed with all it came for, rather than wait for the rest.
    fn left(&self, downloaded: u64) -> bool {
        self.client_ended_first() == Some(true)
            && downloaded > 0
            && self.left_with.load(Ordering::Relaxed) == downloaded
    }
    /// Whether the client ended the relay (`Some(true)`) or the remote did
    /// (`Some(false)`), by the direction that finished first.
    pub fn client_ended_first(&self) -> Option<bool> {
        match self.first_end.load(Ordering::Relaxed) {
            Self::UP => Some(true),
            Self::DOWN => Some(false),
            _ => None,
        }
    }
    /// Records activity now and returns the time, in milliseconds on
    /// this clock wrapped to 32 bits, for [`crate::transfer::Moves`].
    #[inline]
    pub fn touch(&self) -> u32 {
        self.since(Instant::now())
    }
    pub fn since(&self, at: Instant) -> u32 {
        let ms = self.ms(at);
        self.last_ms.store(ms, Ordering::Relaxed);
        ms as u32
    }
    /// `at` in milliseconds since this clock started.
    pub fn ms(&self, at: Instant) -> u64 {
        at.duration_since(self.start).as_millis() as u64
    }
    pub fn busy(&self) {
        self.last_ms.store(Self::BUSY, Ordering::Relaxed);
    }
    pub fn last(&self) -> Option<Instant> {
        let ms = self.last_ms.load(Ordering::Relaxed);
        (ms != Self::BUSY).then(|| self.start + Duration::from_millis(ms))
    }
    /// Claims a flow only if its last activity is still the one examined.
    pub fn claim(&self, at: Instant) -> bool {
        let ms = at.duration_since(self.start).as_millis() as u64;
        self.last_ms
            .compare_exchange(ms, Self::BUSY, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
    }
    /// Resolves once nothing moved for `idle`.
    pub async fn idle(&self, idle: Duration) {
        loop {
            let Some(last) = self.last() else {
                // A concurrent admission has claimed the flow and will cancel it.
                return std::future::pending().await;
            };
            let deadline = last + idle;
            if deadline <= Instant::now() {
                return;
            }
            sleep_until(deadline).await;
        }
    }
}

/// Keep cancellation tied to the caller when a relay runs with its transport driver.
pub(crate) async fn run_in_group(
    group: rivulet_core::stream::RelayGroup,
    transfer: impl Future<Output = End> + Send + 'static,
) -> End {
    use futures_util::FutureExt;
    let (job, result) = transfer.remote_handle();
    if let Err(error) = group.send(Box::pin(job)) {
        // The driver exited during setup. Let the stream report its error.
        error.0.await;
    }
    result.await
}

/// Waited for before a direction that failed lets go of its streams: the app
/// closes its socket then, and nobody can tell any more whose it was.
pub(crate) type Settle<'a> = &'a (dyn Fn() -> BoxFuture<'static, ()> + Send + Sync);

/// Relays `client` (the inbound side) and `server` (the outbound side) until
/// both directions end, one fails, the flow is idle or it is cancelled.
/// Each direction half-closes its destination when its source ends.
///
/// With `fast_path` (the flow has no processing steps), a direction whose
/// two ends are kernel TCP sockets moves its bytes inside the kernel on
/// Linux (`splice`); everything else about the relay is the same.
///
/// `first` (upload, download) is shown the first chunk each direction
/// moves through the daemon, if it moves one: it never makes the relay
/// read, wait or copy more, and a direction spliced from the start never
/// shows it a byte. One that asks for more is shown the chunks after it,
/// each sent on at once as any other.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn relay(
    client: Duplex,
    server: Duplex,
    uploaded: Counter<'_>,
    downloaded: Counter<'_>,
    activity: &Activity,
    moves: &Moves,
    path: &PathSlot,
    idle: Duration,
    cancel: &CancellationToken,
    fast_path: bool,
    [first_upload, first_download]: [Option<FirstChunk<'_>>; 2],
    settle: Option<Settle<'_>>,
) -> End {
    activity.touch();
    let transfer = async {
        let up = async {
            pump(
                client.recv,
                server.send,
                uploaded,
                Stamp {
                    activity,
                    moves,
                    path,
                    dir: Dir::Up,
                },
                fast_path,
                first_upload,
                settle,
            )
            .await
            .map_err(|(spot, e)| {
                let peer = match spot {
                    Spot::Source => Peer::App,
                    Spot::Sink => Peer::Remote,
                };
                Failure::new(Side::Upload, peer, &e)
            })
            .inspect(|()| {
                let got = downloaded.bytes.load(Ordering::Relaxed);
                activity.left_with.store(got, Ordering::Relaxed);
                activity.ended(true);
            })
        };
        let down = async {
            pump(
                server.recv,
                client.send,
                downloaded,
                Stamp {
                    activity,
                    moves,
                    path,
                    dir: Dir::Down,
                },
                fast_path,
                first_download,
                settle,
            )
            .await
            .map_err(|(spot, e)| {
                let peer = match spot {
                    Spot::Source => Peer::Remote,
                    Spot::Sink => Peer::App,
                };
                Failure::new(Side::Download, peer, &e)
            })
            .inspect(|()| activity.ended(false))
        };
        finish(up, down).await
    };
    tokio::select! {
        biased;
        () = cancel.cancelled() => End::Cancelled,
        result = transfer => match result {
            Ok(_) => End::Completed,
            // The other end answers the close with a reset, as one does that
            // had more to read or to say: nobody misses anything.
            Err(failure)
                if failure.remote()
                    && failure.kind == io::ErrorKind::ConnectionReset
                    && activity.left(downloaded.bytes.load(Ordering::Relaxed)) =>
            {
                End::Completed
            }
            Err(failure) => End::Failed(failure),
        },
        () = activity.idle(idle) => End::Idle,
    }
}

/// Runs both directions until both end or one fails, with one exception
/// for every outbound alike: a remote that ended the flow first may refuse
/// the rest of the upload. A write toward the remote that fails waits for
/// the download; when the remote's end of stream arrives there (its FIN,
/// or the protocol's stream closing), the flow completed unless the write
/// already saw a reset. On Linux that write can consume the socket error
/// and leave only EOF for the read. If both fail, keep the first error.
/// A node that failed its deferred handshake did not end anything: that
/// fails the flow at once.
async fn finish(
    up: impl Future<Output = Result<(), Failure>>,
    down: impl Future<Output = Result<(), Failure>>,
) -> Result<(), Failure> {
    tokio::pin!(up, down);
    let (mut up_done, mut down_done) = (false, false);
    let mut refused = None;
    while !(up_done && down_done) {
        tokio::select! {
            result = &mut up, if !up_done => {
                up_done = true;
                match result {
                    Err(failure) if failure.remote() && failure.node_handshake.is_none() => {
                        if !down_done {
                            refused = Some(failure);
                        }
                    }
                    result => result?,
                }
            }
            result = &mut down, if !down_done => {
                down_done = true;
                result.map_err(|failure| refused.unwrap_or(failure))?;
            }
        }
    }
    if let Some(failure) = refused
        && failure.kind == io::ErrorKind::ConnectionReset
    {
        return Err(failure);
    }
    Ok(())
}

/// Where a direction of the relay records that payload moved: the flow's
/// activity (for its idle timeout) and the direction's movement (for its
/// transfer), on one clock reading; and, every [`READ_EVERY`], the path.
#[derive(Clone, Copy)]
struct Stamp<'a> {
    activity: &'a Activity,
    moves: &'a Moves,
    path: &'a PathSlot,
    dir: Dir,
}
impl Stamp<'_> {
    /// `n` bytes moved; `unread` counts them up to the next path reading.
    #[inline]
    fn moved(&self, n: u64, unread: &mut u64) {
        let at = self.activity.touch();
        self.moves.moved(self.dir, at);
        self.moves.turns.moved(self.dir, at, n);
        *unread += n;
        if *unread >= READ_EVERY {
            *unread = 0;
            self.path.read(self.dir);
        }
    }
}

/// Moves chunks from `recv` to `send`, flushing whenever the source has
/// nothing ready, and closes `send` after the source ends. An error says
/// which of the two it came from.
///
/// With `fast_path`, as soon as both ends offer their kernel socket (a
/// receive half does once it has returned any bytes it buffered itself),
/// the rest of the direction is spliced on Linux, once `first` waits for
/// no more. `first` is shown the first chunk moved here, before it is sent,
/// or an empty chunk when the first bytes are spliced.
async fn pump(
    mut recv: Pin<Box<dyn RecvStream>>,
    mut send: Pin<Box<dyn SendStream>>,
    counter: Counter<'_>,
    stamp: Stamp<'_>,
    fast_path: bool,
    first: Option<FirstChunk<'_>>,
    settle: Option<Settle<'_>>,
) -> Result<(), PumpError> {
    let result = move_chunks(&mut recv, &mut send, counter, stamp, fast_path, first).await;
    if result.is_err()
        && let Some(settle) = settle
    {
        settle().await;
    }
    result
}

async fn move_chunks(
    recv: &mut Pin<Box<dyn RecvStream>>,
    send: &mut Pin<Box<dyn SendStream>>,
    counter: Counter<'_>,
    stamp: Stamp<'_>,
    fast_path: bool,
    mut first: Option<FirstChunk<'_>>,
) -> Result<(), PumpError> {
    let mut kernel = fast_path && cfg!(target_os = "linux");
    let mut dirty = false;
    let mut unread = 0;
    loop {
        let raw = kernel && !first.is_some_and(|first| first.waiting());
        if raw && dirty && recv.raw_socket().is_some() && send.raw_socket().is_none() {
            poll_fn(|cx| send.as_mut().poll_prepare_raw(cx))
                .await
                .map_err(at(Spot::Sink))?;
        }
        if raw && recv.raw_socket().is_some() && send.raw_socket().is_some() {
            if dirty {
                poll_fn(|cx| send.as_mut().poll_flush(cx))
                    .await
                    .map_err(at(Spot::Sink))?;
                dirty = false;
            }
            let ended = match (recv.raw_socket(), send.raw_socket()) {
                (Some(from), Some(to)) => {
                    splice(from, to, counter, stamp, &mut first, &mut unread).await?
                }
                _ => false,
            };
            if ended {
                #[cfg(all(test, target_os = "linux"))]
                SPLICED.fetch_add(1, Ordering::Relaxed);
                poll_fn(|cx| send.as_mut().poll_close(cx))
                    .await
                    .map_err(at(Spot::Sink))?;
                return Ok(());
            }
            kernel = false;
            continue;
        }
        let next = poll_fn(|cx| {
            let ready = if raw && send.raw_socket().is_some() {
                recv.as_mut().poll_recv_or_raw(cx)
            } else {
                recv.as_mut()
                    .poll_recv(cx)
                    .map_ok(|buf| buf.map_or(Receive::End, Receive::Chunk))
            };
            if ready.is_pending() && dirty {
                match send.as_mut().poll_flush(cx) {
                    Poll::Ready(Ok(())) => dirty = false,
                    Poll::Ready(Err(e)) => return Poll::Ready(Err((Spot::Sink, e))),
                    Poll::Pending => {}
                }
            }
            ready.map_err(at(Spot::Source))
        })
        .await?;
        let buf = match next {
            Receive::Chunk(buf) => buf,
            Receive::Raw => continue,
            Receive::End => {
                poll_fn(|cx| send.as_mut().poll_close(cx))
                    .await
                    .map_err(at(Spot::Sink))?;
                return Ok(());
            }
        };
        if let Some(watch) = first
            && !watch.chunk(buf.as_slice())
        {
            first = None;
        }
        let n = buf.as_slice().len() as u64;
        poll_fn(|cx| send.as_mut().poll_ready(cx))
            .await
            .map_err(at(Spot::Sink))?;
        send.as_mut().start_send(buf).map_err(at(Spot::Sink))?;
        dirty = true;
        counter.add(n);
        stamp.moved(n, &mut unread);
    }
}

/// Splices the rest of a direction. Returns whether it ran to the source's
/// end; `false` means it could not start and nothing was consumed.
#[cfg(target_os = "linux")]
async fn splice(
    from: &dyn RawSocket,
    to: &dyn RawSocket,
    counter: Counter<'_>,
    stamp: Stamp<'_>,
    first: &mut Option<FirstChunk<'_>>,
    unread: &mut u64,
) -> Result<bool, PumpError> {
    use rivulet_transport::splice::{SpliceEnd, Spliced, splice};
    #[cfg(test)]
    SPLICED_STARTED.with(|started| started.set(started.get() + 1));
    let mut moved = |n| {
        #[cfg(test)]
        SPLICED_BYTES.with(|bytes| bytes.set(bytes.get() + n));
        if n > 0
            && let Some(first) = first.take()
        {
            first.chunk(&[]);
        }
        counter.add(n);
        stamp.moved(n, unread);
    };
    match splice(from, to, &mut moved).await {
        Ok(spliced) => Ok(spliced == Spliced::Ended),
        Err(e) => Err((
            match e.end {
                SpliceEnd::Source => Spot::Source,
                SpliceEnd::Destination => Spot::Sink,
            },
            e.error,
        )),
    }
}
#[cfg(not(target_os = "linux"))]
async fn splice(
    _: &dyn RawSocket,
    _: &dyn RawSocket,
    _: Counter<'_>,
    _: Stamp<'_>,
    _: &mut Option<FirstChunk<'_>>,
    _: &mut u64,
) -> Result<bool, PumpError> {
    Ok(false)
}

/// Directions that were spliced to the end, for tests to check the path taken.
#[cfg(all(test, target_os = "linux"))]
pub(crate) static SPLICED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(all(test, target_os = "linux"))]
std::thread_local! {
    static SPLICED_STARTED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static SPLICED_BYTES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    //! Both paths over real loopback sockets: with `fast_path` (spliced on
    //! Linux) and without (always the userspace relay).
    use super::*;
    #[cfg(target_os = "linux")]
    mod vision;
    use rivulet_core::buf::{AllocHint, BufPool};
    use rivulet_transport::handshake;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
    };

    #[tokio::test]
    async fn aborting_the_caller_cancels_a_grouped_relay() {
        let (group, mut jobs) = tokio::sync::mpsc::unbounded_channel();
        let caller = tokio::spawn(run_in_group(group, std::future::pending()));
        let job = tokio::spawn(jobs.recv().await.unwrap());
        caller.abort();
        assert!(caller.await.unwrap_err().is_cancelled());
        tokio::time::timeout(Duration::from_secs(2), job)
            .await
            .expect("a cancelled flow must leave the transport driver")
            .unwrap();
    }

    /// A connected pair: the application's end and the relay's end.
    async fn pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let app = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (relayed, _) = listener.accept().await.unwrap();
        app.set_nodelay(true).unwrap();
        relayed.set_nodelay(true).unwrap();
        (app, relayed)
    }

    struct Setup {
        client: TcpStream,
        server: TcpStream,
        inner: (Duplex, Duplex),
    }
    async fn setup(early: &[u8]) -> Setup {
        let pool = BufPool::new(16 << 20);
        let (client, client_side) = pair().await;
        let (server, server_side) = pair().await;
        let inner = (
            handshake::duplex(
                client_side,
                early.to_vec(),
                pool.clone(),
                AllocHint::default(),
            ),
            handshake::duplex(server_side, Vec::new(), pool, AllocHint::default()),
        );
        Setup {
            client,
            server,
            inner,
        }
    }

    fn pattern(len: usize, seed: u8) -> Vec<u8> {
        (0..len)
            .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed))
            .collect()
    }

    async fn run(
        inner: (Duplex, Duplex),
        idle: Duration,
        cancel: &CancellationToken,
        fast: bool,
    ) -> (End, u64, u64) {
        run_with(
            inner,
            idle,
            cancel,
            fast,
            &Moves::default(),
            &PathSlot::default(),
        )
        .await
    }

    async fn run_with(
        inner: (Duplex, Duplex),
        idle: Duration,
        cancel: &CancellationToken,
        fast: bool,
        moves: &Moves,
        path: &PathSlot,
    ) -> (End, u64, u64) {
        let (up, down) = (AtomicU64::new(0), AtomicU64::new(0));
        let pulse = crate::telemetry::Pulse::default();
        let end = relay(
            inner.0,
            inner.1,
            Counter {
                bytes: &up,
                pulse: &pulse,
            },
            Counter {
                bytes: &down,
                pulse: &pulse,
            },
            &Activity::new(),
            moves,
            path,
            idle,
            cancel,
            fast,
            [None, None],
            None,
        )
        .await;
        (end, up.into_inner(), down.into_inner())
    }

    const LONG: Duration = Duration::from_secs(30);

    async fn assert_reset(stream: &mut TcpStream) {
        let mut rest = Vec::new();
        let err = tokio::time::timeout(LONG, stream.read_to_end(&mut rest))
            .await
            .unwrap()
            .expect_err("an aborted relay resets the connection");
        assert_eq!(err.kind(), io::ErrorKind::ConnectionReset);
    }

    async fn bulk(fast: bool) {
        #[cfg(target_os = "linux")]
        let before = SPLICED.load(Ordering::Relaxed);
        let Setup {
            client,
            server,
            inner,
        } = setup(b"early").await;
        let (up, down) = (pattern(8 << 20, 1), pattern(3 << 20, 9));
        let cancel = CancellationToken::new();
        let apps = async {
            let (mut cr, mut cw) = client.into_split();
            let (mut sr, mut sw) = server.into_split();
            let (mut got_up, mut got_down) = (Vec::new(), Vec::new());
            tokio::join!(
                async {
                    cw.write_all(&up).await.unwrap();
                    cw.shutdown().await.unwrap();
                },
                async {
                    sw.write_all(&down).await.unwrap();
                    sw.shutdown().await.unwrap();
                },
                async { sr.read_to_end(&mut got_up).await.unwrap() },
                async { cr.read_to_end(&mut got_down).await.unwrap() },
            );
            (got_up, got_down)
        };
        let ((end, uploaded, downloaded), (got_up, got_down)) =
            tokio::join!(run(inner, LONG, &cancel, fast), apps);
        assert_eq!(end, End::Completed);
        assert!(got_up[..5] == *b"early" && got_up[5..] == up[..], "upload");
        assert!(got_down == down, "download");
        assert_eq!(
            (uploaded, downloaded),
            (up.len() as u64 + 5, down.len() as u64)
        );
        #[cfg(target_os = "linux")]
        if fast {
            assert!(
                SPLICED.load(Ordering::Relaxed) >= before + 2,
                "both directions spliced"
            );
        }
    }

    async fn half_close(fast: bool) {
        let Setup {
            mut client,
            mut server,
            inner,
        } = setup(b"").await;
        let cancel = CancellationToken::new();
        let apps = async {
            client.write_all(b"request").await.unwrap();
            client.shutdown().await.unwrap();
            let mut got = Vec::new();
            server.read_to_end(&mut got).await.unwrap();
            assert_eq!(got, b"request");
            // The other direction still works after the half-close.
            server.write_all(b"response").await.unwrap();
            server.shutdown().await.unwrap();
            let mut got = Vec::new();
            client.read_to_end(&mut got).await.unwrap();
            assert_eq!(got, b"response");
        };
        let ((end, up, down), ()) = tokio::join!(run(inner, LONG, &cancel, fast), apps);
        assert_eq!((end, up, down), (End::Completed, 7, 8));
    }

    /// Linux delivers ECONNRESET to just one system call. Let the upload
    /// consume it before the first read, which then sees an apparent FIN.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_reset_seen_by_the_upload_does_not_become_a_clean_end() {
        let (server, socket) = pair().await;
        #[allow(deprecated)]
        server.set_linger(Some(Duration::ZERO)).unwrap();
        drop(server);
        socket.readable().await.unwrap();
        let (mut read, mut write) = socket.into_split();
        let (sent, wait) = tokio::sync::oneshot::channel();
        let up = async {
            let err = write.write_all(b"upload").await.unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::ConnectionReset);
            sent.send(()).unwrap();
            Err(Failure::new(Side::Upload, Peer::Remote, &err))
        };
        let down = async {
            wait.await.unwrap();
            assert_eq!(read.read(&mut [0]).await.unwrap(), 0);
            Ok(())
        };
        let failure = finish(up, down).await.unwrap_err();
        assert_eq!(failure.kind, io::ErrorKind::ConnectionReset);
        assert!(failure.remote());
    }

    async fn peer_reset(fast: bool) {
        let Setup {
            mut client,
            mut server,
            inner,
        } = setup(b"").await;
        let cancel = CancellationToken::new();
        let apps = async {
            client.write_all(b"ping").await.unwrap();
            let mut got = [0; 4];
            server.read_exact(&mut got).await.unwrap();
            // A zero linger resets without blocking, unlike the case the
            // deprecation warns about.
            #[allow(deprecated)]
            server.set_linger(Some(Duration::ZERO)).unwrap();
            drop(server);
            assert_reset(&mut client).await;
        };
        let ((end, ..), ()) = tokio::join!(run(inner, LONG, &cancel, fast), apps);
        let End::Failed(failure) = end else {
            panic!("{end:?}")
        };
        assert_eq!(failure.kind, io::ErrorKind::ConnectionReset);
    }

    /// The app hears of a failure only when its owner had time to be found:
    /// it closes its socket at once then.
    #[tokio::test]
    async fn a_failure_waits_for_the_owner() {
        let Setup {
            mut client,
            mut server,
            inner,
        } = setup(b"").await;
        let (release, held) = tokio::sync::oneshot::channel::<()>();
        let held = std::sync::Mutex::new(Some(held));
        let (asked, mut settling) = tokio::sync::mpsc::unbounded_channel();
        let settle = || -> BoxFuture<'static, ()> {
            let held = held.lock().unwrap().take();
            let _ = asked.send(());
            Box::pin(async move {
                if let Some(held) = held {
                    let _ = held.await;
                }
            })
        };
        let (up, down) = (AtomicU64::new(0), AtomicU64::new(0));
        let pulse = crate::telemetry::Pulse::default();
        let counter = |bytes| Counter {
            bytes,
            pulse: &pulse,
        };
        let (activity, cancel) = (Activity::new(), CancellationToken::new());
        let (moves, path) = (Moves::default(), PathSlot::default());
        let relayed = relay(
            inner.0,
            inner.1,
            counter(&up),
            counter(&down),
            &activity,
            &moves,
            &path,
            LONG,
            &cancel,
            false,
            [None, None],
            Some(&settle),
        );
        let apps = async {
            client.write_all(b"ping").await.unwrap();
            let mut got = [0; 4];
            server.read_exact(&mut got).await.unwrap();
            #[allow(deprecated)]
            server.set_linger(Some(Duration::ZERO)).unwrap();
            drop(server);
            settling.recv().await.unwrap();
            let mut rest = [0; 1];
            tokio::time::timeout(Duration::from_millis(20), client.read(&mut rest))
                .await
                .expect_err("its socket is still open");
            release.send(()).unwrap();
            assert_reset(&mut client).await;
        };
        let (end, ()) = tokio::join!(relayed, apps);
        assert!(matches!(end, End::Failed(_)), "{end:?}");
    }

    /// A pause in a direction is recorded as its gap, with when the other
    /// direction last moved, whichever path moves the bytes.
    async fn pause(fast: bool) {
        let Setup {
            mut client,
            mut server,
            inner,
        } = setup(b"").await;
        let cancel = CancellationToken::new();
        let moves = Moves::default();
        let apps = async {
            let mut got = vec![0; 4096];
            client.write_all(b"q").await.unwrap();
            server.read_exact(&mut got[..1]).await.unwrap();
            server.write_all(&[1; 4096]).await.unwrap();
            client.read_exact(&mut got).await.unwrap();
            tokio::time::sleep(Duration::from_millis(700)).await;
            server.write_all(&[2; 4096]).await.unwrap();
            client.read_exact(&mut got).await.unwrap();
            client.shutdown().await.unwrap();
            server.shutdown().await.unwrap();
            let mut rest = Vec::new();
            client.read_to_end(&mut rest).await.unwrap();
            server.read_to_end(&mut rest).await.unwrap();
        };
        let path = PathSlot::default();
        let ((end, ..), ()) =
            tokio::join!(run_with(inner, LONG, &cancel, fast, &moves, &path), apps);
        assert_eq!(end, End::Completed);
        let gap = moves.latest_gap(Dir::Down).expect("a gap downward");
        assert!((690..1000).contains(&gap.len), "{gap:?}");
        assert!(gap.since_other >= gap.len, "nothing went up meanwhile");
        assert_eq!(moves.latest_gap(Dir::Up), None);
    }

    async fn idle(fast: bool) {
        let Setup {
            mut client,
            mut server,
            inner,
        } = setup(b"").await;
        let cancel = CancellationToken::new();
        let apps = async {
            for _ in 0..3 {
                tokio::time::sleep(Duration::from_millis(80)).await;
                client.write_all(b"k").await.unwrap();
                let mut got = [0; 1];
                server.read_exact(&mut got).await.unwrap();
            }
            assert_reset(&mut client).await;
            assert_reset(&mut server).await;
        };
        let ((end, up, _), ()) =
            tokio::join!(run(inner, Duration::from_millis(200), &cancel, fast), apps);
        assert_eq!((end, up), (End::Idle, 3), "activity resets the timer");
    }

    async fn cancelled(fast: bool) {
        let Setup {
            mut client,
            mut server,
            inner,
        } = setup(b"").await;
        let cancel = CancellationToken::new();
        let apps = async {
            client.write_all(b"data").await.unwrap();
            let mut got = [0; 4];
            server.read_exact(&mut got).await.unwrap();
            cancel.cancel();
            assert_reset(&mut client).await;
            assert_reset(&mut server).await;
        };
        let ((end, up, _), ()) = tokio::join!(run(inner, LONG, &cancel, fast), apps);
        assert_eq!((end, up), (End::Cancelled, 4));
    }

    /// The first chunk moved through the daemon (bytes the inbound
    /// buffered) is shown to `first_upload`, once, and the rest of the
    /// direction still takes the fast path.
    async fn first_upload(fast: bool) {
        #[cfg(target_os = "linux")]
        let before = SPLICED.load(Ordering::Relaxed);
        let Setup {
            client,
            server,
            inner,
        } = setup(b"early").await;
        let (up, down) = (pattern(1 << 20, 3), pattern(1 << 20, 5));
        let seen = std::sync::Mutex::new(Vec::<Vec<u8>>::new());
        let first = |chunk: &[u8]| seen.lock().unwrap().push(chunk.to_vec());
        let cancel = CancellationToken::new();
        let (uploaded, downloaded) = (AtomicU64::new(0), AtomicU64::new(0));
        let pulse = crate::telemetry::Pulse::default();
        let activity = Activity::new();
        let moves = Moves::default();
        let path = PathSlot::default();
        let relayed = relay(
            inner.0,
            inner.1,
            Counter {
                bytes: &uploaded,
                pulse: &pulse,
            },
            Counter {
                bytes: &downloaded,
                pulse: &pulse,
            },
            &activity,
            &moves,
            &path,
            LONG,
            &cancel,
            fast,
            [Some(&first), None],
            None,
        );
        let apps = async {
            let (mut cr, mut cw) = client.into_split();
            let (mut sr, mut sw) = server.into_split();
            let (mut got_up, mut got_down) = (Vec::new(), Vec::new());
            tokio::join!(
                async {
                    cw.write_all(&up).await.unwrap();
                    cw.shutdown().await.unwrap();
                },
                async {
                    sw.write_all(&down).await.unwrap();
                    sw.shutdown().await.unwrap();
                },
                async { sr.read_to_end(&mut got_up).await.unwrap() },
                async { cr.read_to_end(&mut got_down).await.unwrap() },
            );
            (got_up, got_down)
        };
        let (end, (got_up, got_down)) = tokio::join!(relayed, apps);
        assert_eq!(end, End::Completed);
        assert!(got_up[..5] == *b"early" && got_up[5..] == up[..], "upload");
        assert!(got_down == down, "download");
        assert_eq!(*seen.lock().unwrap(), vec![b"early".to_vec()]);
        #[cfg(target_os = "linux")]
        if fast {
            assert!(
                SPLICED.load(Ordering::Relaxed) >= before + 2,
                "both directions still spliced"
            );
        }
    }

    /// Asks for more until a head ends, as an HTTP answer's does.
    struct Head(std::sync::Mutex<Vec<u8>>);
    impl Watch for Head {
        fn chunk(&self, chunk: &[u8]) -> bool {
            self.0.lock().unwrap().extend_from_slice(chunk);
            self.waiting()
        }
        fn waiting(&self) -> bool {
            let head = self.0.lock().unwrap();
            !head.is_empty() && !head.ends_with(b"\r\n\r\n")
        }
    }

    /// A watch that waits for more, here from before the relay, is shown
    /// each chunk while the client gets it at once; then the direction
    /// takes the fast path and nothing more is shown.
    async fn head_in_pieces(fast: bool) {
        #[cfg(target_os = "linux")]
        let before = SPLICED.load(Ordering::Relaxed);
        let Setup {
            mut client,
            mut server,
            inner,
        } = setup(b"").await;
        let head = Head(std::sync::Mutex::new(b"HTTP/1.1 ".to_vec()));
        let cancel = CancellationToken::new();
        let (uploaded, downloaded) = (AtomicU64::new(0), AtomicU64::new(0));
        let pulse = crate::telemetry::Pulse::default();
        let activity = Activity::new();
        let moves = Moves::default();
        let path = PathSlot::default();
        let relayed = relay(
            inner.0,
            inner.1,
            Counter {
                bytes: &uploaded,
                pulse: &pulse,
            },
            Counter {
                bytes: &downloaded,
                pulse: &pulse,
            },
            &activity,
            &moves,
            &path,
            LONG,
            &cancel,
            fast,
            [None, Some(&head)],
            None,
        );
        let apps = async {
            for piece in ["200 OK\r\n", "X: 1\r\n", "\r", "\n"] {
                server.write_all(piece.as_bytes()).await.unwrap();
                // The next piece is written only once this one arrived.
                let mut got = vec![0; piece.len()];
                client.read_exact(&mut got).await.unwrap();
                assert_eq!(got, piece.as_bytes());
            }
            let body = pattern(1 << 20, 7);
            let mut got = Vec::new();
            tokio::join!(
                async {
                    server.write_all(&body).await.unwrap();
                    server.shutdown().await.unwrap();
                },
                async { client.read_to_end(&mut got).await.unwrap() },
            );
            assert!(got == body, "download");
            client.shutdown().await.unwrap();
        };
        let (end, ()) = tokio::join!(relayed, apps);
        assert_eq!(end, End::Completed);
        assert_eq!(
            *head.0.lock().unwrap(),
            b"HTTP/1.1 200 OK\r\nX: 1\r\n\r\n",
            "nothing after the head"
        );
        #[cfg(target_os = "linux")]
        if fast {
            assert!(
                SPLICED.load(Ordering::Relaxed) >= before + 2,
                "both directions still spliced"
            );
        }
    }

    /// Counts its readings, one outgoing segment each.
    #[derive(Debug)]
    struct Counting;

    impl rivulet_core::path::PathSource for Counting {
        fn read(&self) -> Option<rivulet_core::path::PathReading> {
            Some(rivulet_core::path::PathReading {
                kind: rivulet_core::path::PathKind::Tcp,
                rtt: None,
                min_rtt: None,
                recv_rtt: None,
                inbound: None,
                outbound: Some(rivulet_core::path::Segments {
                    segments: 1,
                    marked: 0,
                }),
            })
        }
    }

    /// The path is read each time a direction has moved 16 MiB, spliced or
    /// not.
    async fn path_reads(fast: bool) {
        let Setup {
            client,
            server,
            inner,
        } = setup(b"").await;
        let (up, down) = (pattern(40 << 20, 3), pattern(3 << 20, 4));
        let cancel = CancellationToken::new();
        let (path, moves) = (PathSlot::default(), Moves::default());
        path.set(std::sync::Arc::new(Counting), false, None);
        let apps = async {
            let (mut cr, mut cw) = client.into_split();
            let (mut sr, mut sw) = server.into_split();
            let (mut got_up, mut got_down) = (Vec::new(), Vec::new());
            tokio::join!(
                async {
                    cw.write_all(&up).await.unwrap();
                    cw.shutdown().await.unwrap();
                },
                async {
                    sw.write_all(&down).await.unwrap();
                    sw.shutdown().await.unwrap();
                },
                async { sr.read_to_end(&mut got_up).await.unwrap() },
                async { cr.read_to_end(&mut got_down).await.unwrap() },
            );
        };
        let ((end, uploaded, _), ()) =
            tokio::join!(run_with(inner, LONG, &cancel, fast, &moves, &path), apps);
        assert_eq!(end, End::Completed);
        assert_eq!(uploaded, 40 << 20);
        let reads = path.counts().outbound.map_or(0, |s| s.segments);
        assert_eq!(reads, 2, "at 16 and 32 MiB of upload");
    }

    /// The remote side of a protocol stream, like an HTTP/2 tunnel: its
    /// download comes from `recv`, and every write toward it fails with
    /// `refuse`.
    struct Remote {
        recv: tokio::sync::mpsc::UnboundedReceiver<io::Result<Option<&'static [u8]>>>,
        pool: BufPool,
    }
    impl RecvStream for Remote {
        fn poll_recv(
            mut self: Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> Poll<io::Result<Option<rivulet_core::buf::Buf>>> {
            let next = std::task::ready!(self.recv.poll_recv(cx));
            Poll::Ready(match next.unwrap_or(Ok(None)) {
                Ok(Some(bytes)) => {
                    let mut buf = self.pool.allocate(0, bytes.len(), 0);
                    buf.spare_mut()[..bytes.len()].copy_from_slice(bytes);
                    buf.commit(bytes.len());
                    Ok(Some(buf))
                }
                other => other.map(|_| None),
            })
        }
    }
    struct Refuse(fn() -> io::Error);
    impl SendStream for Refuse {
        fn headroom(&self) -> usize {
            0
        }
        fn tailroom(&self) -> usize {
            0
        }
        fn poll_ready(
            self: Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> Poll<io::Result<()>> {
            Poll::Ready(Err(self.0()))
        }
        fn start_send(self: Pin<&mut Self>, _: rivulet_core::buf::Buf) -> io::Result<()> {
            Err(self.0())
        }
        fn poll_flush(
            self: Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> Poll<io::Result<()>> {
            Poll::Ready(Err(self.0()))
        }
        fn poll_close(
            self: Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> Poll<io::Result<()>> {
            Poll::Ready(Err(self.0()))
        }
    }
    type Down = tokio::sync::mpsc::UnboundedSender<io::Result<Option<&'static [u8]>>>;
    /// The app's socket and the relay's two sides, toward a [`Remote`]
    /// that refuses writes with `refuse`.
    async fn refusing(refuse: fn() -> io::Error) -> (TcpStream, Down, (Duplex, Duplex)) {
        let pool = BufPool::new(1 << 20);
        let (app, relayed) = pair().await;
        let (down, recv) = tokio::sync::mpsc::unbounded_channel();
        let client = handshake::duplex(relayed, Vec::new(), pool.clone(), AllocHint::default());
        let server = Duplex {
            recv: Box::pin(Remote { recv, pool }),
            send: Box::pin(Refuse(refuse)),
        };
        (app, down, (client, server))
    }
    fn broken_pipe() -> io::Error {
        io::ErrorKind::BrokenPipe.into()
    }

    /// The remote ended its stream while the app was still sending: the
    /// rest of the response still reaches the app and the flow completed.
    #[tokio::test]
    async fn a_remote_that_ended_may_refuse_the_upload() {
        let (mut app, down, inner) = refusing(broken_pipe).await;
        let cancel = CancellationToken::new();
        let apps = async {
            // The write fails before the response arrives.
            app.write_all(b"request").await.unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
            down.send(Ok(Some(b"response"))).unwrap();
            down.send(Ok(None)).unwrap();
            let mut got = Vec::new();
            app.read_to_end(&mut got).await.unwrap();
            assert_eq!(got, b"response");
        };
        let ((end, _, downloaded), ()) = tokio::join!(run(inner, LONG, &cancel, false), apps);
        assert_eq!((end, downloaded), (End::Completed, 8));
    }

    /// The same once the remote's end of stream came first.
    #[tokio::test]
    async fn a_write_after_the_remote_ended_completes() {
        let (mut app, down, inner) = refusing(broken_pipe).await;
        let cancel = CancellationToken::new();
        let apps = async {
            down.send(Ok(Some(b"response"))).unwrap();
            down.send(Ok(None)).unwrap();
            let mut got = Vec::new();
            app.read_to_end(&mut got).await.unwrap();
            app.write_all(b"late").await.unwrap();
        };
        let ((end, ..), ()) = tokio::join!(run(inner, LONG, &cancel, false), apps);
        assert_eq!(end, End::Completed);
    }

    /// A remote that fails the download too did not end the flow: the
    /// upload's error, the first, fails it.
    #[tokio::test]
    async fn a_refused_upload_fails_when_the_download_fails() {
        let (mut app, down, inner) = refusing(broken_pipe).await;
        let cancel = CancellationToken::new();
        let apps = async {
            app.write_all(b"request").await.unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
            down.send(Err(io::ErrorKind::ConnectionReset.into()))
                .unwrap();
        };
        let ((end, ..), ()) = tokio::join!(run(inner, LONG, &cancel, false), apps);
        let End::Failed(failure) = end else {
            panic!("{end:?}")
        };
        assert_eq!(
            (failure.side, failure.peer, failure.kind),
            (Side::Upload, Peer::Remote, io::ErrorKind::BrokenPipe)
        );
    }

    /// A download that never ends after the upload was refused does not
    /// hold the flow: the idle timeout of both directions ends it, as it
    /// ends any flow where nothing moves.
    #[tokio::test]
    async fn a_refused_upload_waits_for_the_download_no_longer_than_the_idle_timeout() {
        let (mut app, down, inner) = refusing(broken_pipe).await;
        let cancel = CancellationToken::new();
        app.write_all(b"request").await.unwrap();
        let (end, ..) =
            tokio::time::timeout(LONG, run(inner, Duration::from_millis(200), &cancel, false))
                .await
                .expect("ended by the idle timeout");
        drop(down);
        assert_eq!(end, End::Idle);
    }

    /// A node's late answer that it could not reach the destination is
    /// found under the errors that carry it, and is not a failed handshake
    /// of the node's own.
    #[test]
    fn a_late_destination_answer_is_found_under_wrappers() {
        #[derive(Debug)]
        struct Wrapper(io::Error);
        impl std::fmt::Display for Wrapper {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "wrapped: {}", self.0)
            }
        }
        impl std::error::Error for Wrapper {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                Some(&self.0)
            }
        }
        let reply = FlowError::new(FlowErrorKind::Refused, "no such host").with_destination_reply();
        let error = io::Error::new(
            io::ErrorKind::ConnectionRefused,
            Wrapper(io::Error::new(io::ErrorKind::ConnectionRefused, reply)),
        );
        let failure = Failure::new(Side::Download, Peer::Remote, &error);
        assert!(failure.destination_reply);
        assert_eq!(failure.node_handshake, None);
        // What the app's side reports is never the node's answer.
        assert!(!Failure::new(Side::Download, Peer::App, &error).destination_reply);
        let plain = io::Error::from(io::ErrorKind::ConnectionReset);
        assert!(!Failure::new(Side::Download, Peer::Remote, &plain).destination_reply);
    }

    /// A node that failed its deferred handshake on the first write fails
    /// the flow at once, without waiting for the download.
    #[tokio::test]
    async fn a_failed_deferred_handshake_does_not_wait() {
        let (mut app, down, inner) =
            refusing(|| io::Error::other(FlowError::new(FlowErrorKind::Refused, "proxy refused")))
                .await;
        let cancel = CancellationToken::new();
        app.write_all(b"request").await.unwrap();
        let (end, ..) = tokio::time::timeout(LONG, run(inner, LONG, &cancel, false))
            .await
            .expect("not waiting for the download");
        drop(down);
        let End::Failed(failure) = end else {
            panic!("{end:?}")
        };
        assert_eq!(failure.node_handshake, Some(FlowErrorKind::Refused));
    }

    macro_rules! both_paths {
        ($($name:ident),*) => {
            mod userspace {
                $(#[tokio::test] async fn $name() { super::$name(false).await })*
            }
            mod fast_path {
                $(#[tokio::test] async fn $name() { super::$name(true).await })*
            }
        };
    }
    both_paths!(
        bulk,
        path_reads,
        half_close,
        peer_reset,
        pause,
        idle,
        cancelled,
        first_upload,
        head_in_pieces
    );
}
