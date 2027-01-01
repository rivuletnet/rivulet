//! Socket lifecycle, admission and request dispatch, in order except for
//! what waits for the network. The dispatch
//! and the per-connection loop are shared by every transport: the local
//! socket here and the WebSocket in [`crate::http`].
use crate::{
    DEFAULT_MESSAGE_LIMIT, DEFAULT_REPLY_LIMIT, ErrorCode, EventKind, EventSource,
    EventSubscription, RpcError,
    access::{Caller, LocalUsers, Requester, shown, shown_event},
    auth::Auth,
    frame::{Frame, FrameError},
    local::{Listener, WriteHalf},
    manage::{Manageable, manageable},
    methods::{OperationLevel, Reply, Request},
};
use futures_util::{StreamExt, stream::FuturesUnordered};
#[cfg(windows)]
use rivulet_windows::pipe::PipeClient;
use serde::Serialize;
use serde_json::{
    Value, json,
    value::{RawValue, to_raw_value},
};
use std::{
    future::Future,
    io::{self, Write},
    num::NonZeroUsize,
    path::Path,
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::{mpsc, watch},
    task::JoinSet,
    time::timeout,
};

/// Business logic for a parsed control request. Subscription setup uses the event source.
pub trait Handler: Send + Sync + 'static {
    /// Reports a control listener that requires a replacement socket.
    fn socket_failed(&self, _role: &'static str) {}

    /// Performs one operation and returns its matching reply or a structured error.
    fn handle(&self, request: Request) -> impl Future<Output = Result<Reply, RpcError>> + Send;

    /// [`Handler::handle`] for a caller from `origin`. The server calls this
    /// one; the default ignores the origin. Handlers that restrict what
    /// accounts may change override it.
    fn handle_from(
        &self,
        request: Request,
        origin: Origin,
    ) -> impl Future<Output = Result<Reply, RpcError>> + Send {
        let _ = origin;
        self.handle(request)
    }

    /// Starts receiving what happens on the paired device `device`, of
    /// `kinds`: [`crate::watchable`] ones.
    fn watch(&self, device: &str, kinds: Vec<EventKind>) -> Result<EventSubscription, RpcError> {
        let _ = (device, kinds);
        Err(RpcError::new(
            ErrorCode::Unsupported,
            "no other device can be asked now",
        ))
    }
}

/// Whether another device that may look at this one can ask this: it only
/// reads what there is here, of configurations the one in use. It neither
/// subscribes, nor goes on to other devices, nor has this one work on a
/// document it brings, which could name files here.
pub fn viewable(request: &Request) -> bool {
    let named = match request {
        Request::ConfigGet(query) => query.profile.is_some(),
        Request::ConfigHistory(query)
        | Request::ManagedStatusMethod(query)
        | Request::SubscriptionList(query) => query.profile.is_some(),
        _ => false,
    };
    request.level() == crate::methods::OperationLevel::ReadOnly
        && !named
        && !matches!(
            request,
            Request::EventsSubscribe(_)
                | Request::UpdateStatus(_)
                | Request::LinkStatusMethod(_)
                | Request::LinkQueryMethod(_)
                | Request::ConfigPlan(_)
                | Request::ConfigConvert(_)
                | Request::ConfigImport(_)
                | Request::RoutePreviewMethod(_)
                | Request::SubscriptionParseMethod(_)
                | Request::SubscriptionPreviewMethod(_)
        )
}

/// What is not for another device to ask or do here.
pub fn not_from_a_device(method: &str) -> RpcError {
    RpcError::new(
        ErrorCode::Forbidden,
        format!("'{method}' cannot be asked of another device"),
    )
    .with_reason(crate::Reason::link_read_only(method.into()))
}

/// Answers another device that may look at this one, as an account that may
/// only read is answered, with every credential hidden. One that `manages`
/// this one also hears what there is to choose from.
pub async fn view(
    handler: &impl Handler,
    viewer: &str,
    manages: bool,
    method: &str,
    params: Value,
) -> Result<Value, RpcError> {
    let mut request = Request::parse(method, params)?;
    let reads = || matches!(manageable(method, &request), Ok(Manageable::Reads));
    if !viewable(&request) && !(manages && reads()) {
        return Err(not_from_a_device(method));
    }
    let caller = Caller {
        actor: Some(viewer.to_owned()),
        max_level: request.level(),
    };
    let requester = caller.authorize(&mut request, None, None)?;
    let reply = requester.scope(handler.handle_from(request, Origin::Account));
    let outcome = reply.await.map(|mut reply| {
        match &mut reply {
            Reply::LogsRead(list) => {
                for entry in &mut list.entries {
                    crate::watch::only_line(entry, manages);
                }
            }
            // Often a credential as a whole, and nothing to choose by.
            Reply::ProfileList(list) => {
                for profile in list {
                    (profile.source, profile.provider) = (None, None);
                }
            }
            _ => {}
        }
        reply
    });
    shown(outcome, method, OperationLevel::ReadOnly)
}

/// Where a request comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// A client on the local control socket.
    Local,
    /// An account logged in over HTTP.
    Account,
}

/// Socket admission limits and shutdown settings.
#[derive(Clone, Debug)]
pub struct ServerOptions {
    /// Maximum JSON bytes per line a client sends.
    pub message_limit: NonZeroUsize,
    /// Maximum JSON bytes per line sent to it. Must fit a terminal error with a null ID.
    pub reply_limit: NonZeroUsize,
    /// Maximum concurrent connections.
    pub connection_limit: NonZeroUsize,
    /// Users accepted by peer credential checks. Defaults to the effective
    /// user; can be changed while serving.
    pub local_users: LocalUsers,
    /// Told the process ID of each local client let in, where the system
    /// knows it (not on Windows).
    pub clients: Option<mpsc::UnboundedSender<i32>>,
    /// Grace period for requests in progress.
    pub shutdown_timeout: Duration,
}
impl Default for ServerOptions {
    fn default() -> Self {
        Self {
            message_limit: DEFAULT_MESSAGE_LIMIT.try_into().unwrap(),
            reply_limit: DEFAULT_REPLY_LIMIT.try_into().unwrap(),
            connection_limit: 64.try_into().unwrap(),
            local_users: LocalUsers::current(),
            clients: None,
            shutdown_timeout: Duration::from_secs(5),
        }
    }
}

/// Bound local control socket.
#[derive(Debug)]
pub struct Server {
    listener: Listener,
    options: ServerOptions,
}
impl Server {
    /// Creates the socket and missing parent directories, or reclaims a stale
    /// socket. On Windows `path` is a named pipe (`\\.\pipe\...`).
    pub async fn bind(path: impl AsRef<Path>, options: ServerOptions) -> io::Result<Self> {
        if Frame::new(options.reply_limit.get())
            .json(&failure(Value::Null, RpcError::too_large()))
            .is_err()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Message limit cannot fit a terminal error",
            ));
        }
        let listener = Listener::bind(path.as_ref(), &options.local_users).await?;
        Ok(Self { listener, options })
    }

    /// Opens the successor instance while the previous service still owns the pipe.
    #[cfg(windows)]
    pub fn adopt_pipe(path: &std::path::Path, options: ServerOptions) -> io::Result<Self> {
        let listener = Listener::adopt(path, &options.local_users)?;
        Ok(Self { listener, options })
    }

    /// Accepts connections until shutdown resolves, then drains in-flight work up to the deadline.
    pub async fn serve<H: Handler, E: EventSource>(
        self,
        handler: Arc<H>,
        events: Arc<E>,
        shutdown: impl Future<Output = ()>,
    ) -> io::Result<()> {
        let Self {
            mut listener,
            options,
        } = self;
        let (stop, signal) = watch::channel(());
        let mut tasks = JoinSet::new();
        let mut users_changed = options.local_users.watch();
        // The allowed users may have changed between `bind` and here (the
        // daemon applies the configuration in between); a fresh receiver
        // takes that as already seen, so apply the current list once.
        users_changed.mark_changed();
        tokio::pin!(shutdown);
        let result = 'serving: loop {
            tokio::select! {
                biased;
                () = &mut shutdown => break Ok(()),
                _ = tasks.join_next(), if !tasks.is_empty() => (),
                Ok(()) = users_changed.changed() => {
                    if let Err(e) = listener.allow(&options.local_users) {
                        break Err(e);
                    }
                }
                accepted = listener.accept(&options.local_users, options.clients.as_ref()) => {
                    let halves = match accepted {
                        Ok(s) => s,
                        Err(e) if listener.is_dead(&e) => {
                            handler.socket_failed("control.unix");
                            loop {
                                // A successor may own this pathname after an upgrade.
                                if listener.handed_over() {
                                    break 'serving Ok(());
                                }
                                match listener.rebind(&options.local_users) {
                                    Ok(()) => break,
                                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => break 'serving Err(e),
                                    Err(_) => tokio::select! {
                                        () = &mut shutdown => break 'serving Ok(()),
                                        () = tokio::time::sleep(Duration::from_secs(1)) => {}
                                    },
                                }
                            }
                            continue;
                        }
                        Err(e) => break Err(e),
                    };
                    // None: a user who may not connect.
                    let Some((read, write)) = halves else { continue };
                    if tasks.len() >= options.connection_limit.get() { continue; }
                    let handler = handler.clone();
                    let events = events.clone();
                    let stop = signal.clone();
                    let (limit, replies) = (options.message_limit.get(), options.reply_limit.get());
                    tasks.spawn(async move {
                        #[cfg(windows)]
                        let (read, client) = read;
                        let transport = LineTransport {
                            input: crate::frame::SocketReader::new(read, limit),
                            output: write,
                            #[cfg(windows)]
                            client,
                        };
                        connection(transport, handler.as_ref(), events.as_ref(), replies, stop, Gate::Local).await
                    });
                }
            }
        };
        drop(listener);
        drop(stop);
        if timeout(options.shutdown_timeout, async {
            while tasks.join_next().await.is_some() {}
        })
        .await
        .is_err()
        {
            tasks.shutdown().await;
        }
        result
    }
}

/// Handing the socket to another process, for an upgrade.
#[cfg(unix)]
impl Server {
    /// Serves a listening socket bound at `path` by another process that
    /// handed it over: the path is not touched.
    pub fn from_listener(
        path: impl AsRef<Path>,
        listener: std::os::unix::net::UnixListener,
        options: ServerOptions,
    ) -> io::Result<Self> {
        let listener = Listener::adopt(path.as_ref(), listener, &options.local_users)?;
        Ok(Self { listener, options })
    }

    /// A duplicate of the listening socket, for another process to take
    /// over ([`Server::from_listener`]).
    pub fn duplicate(&self) -> io::Result<std::os::fd::OwnedFd> {
        self.listener.duplicate()
    }

    /// The live descriptor for an upgrade, updated after a listener is rebound.
    pub fn handover(&self) -> Arc<std::sync::Mutex<std::os::fd::OwnedFd>> {
        self.listener.handover()
    }

    /// Once set, the socket's path is left in place when the server ends,
    /// because another process serves it now.
    pub fn keep_path(&self) -> Arc<std::sync::atomic::AtomicBool> {
        self.listener.keep_path()
    }
}

/// What a request is answered with.
#[derive(Serialize)]
struct Response {
    jsonrpc: &'static str,
    id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Box<RawValue>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<RpcError>,
}
impl Response {
    fn new(id: Value, outcome: Result<Box<RawValue>, RpcError>) -> Self {
        let (result, error) = match outcome {
            Ok(result) => (Some(result), None),
            Err(error) => (None, Some(error)),
        };
        Self {
            jsonrpc: "2.0",
            id,
            result,
            error,
        }
    }
}

fn failure(id: Value, error: RpcError) -> Response {
    Response::new(id, Err(error))
}
fn invalid() -> Response {
    failure(
        Value::Null,
        RpcError::new(ErrorCode::InvalidRequest, "Invalid Request"),
    )
}

/// The most requests of one connection that wait for the network at a time;
/// the next message is read once one of them is answered.
const MOST_ASIDE: usize = 16;

/// A checked request, not yet carried out.
struct Work {
    id: Option<Value>,
    name: String,
    request: Request,
    requester: Requester,
    caller: Caller,
}
impl Work {
    /// Whether it waits for the network, and changes nothing that a later
    /// request could read.
    fn waits(&self) -> bool {
        self.request.level() == OperationLevel::TestTraffic
    }

    async fn run<H: Handler>(self, handler: &H) -> Option<Response> {
        let outcome = self
            .requester
            .scope(handler.handle_from(self.request, self.caller.origin()))
            .await;
        let outcome = match self.caller.origin() {
            Origin::Local => outcome.and_then(|reply| reply.text(&self.name)),
            Origin::Account => shown(outcome, &self.name, self.caller.max_level).and_then(text),
        };
        answer(self.id, outcome)
    }
}

fn text(value: Value) -> Result<Box<RawValue>, RpcError> {
    to_raw_value(&value).map_err(|e| RpcError::new(ErrorCode::Internal, e.to_string()))
}

fn answer(id: Option<Value>, outcome: Result<Box<RawValue>, RpcError>) -> Option<Response> {
    id.map(|id| Response::new(id, outcome))
}

/// What a checked request comes to.
enum Accepted {
    Work(Box<Work>),
    /// Its answer, if it wants one: it needs no handler.
    Answered(Option<Response>),
}

#[cfg(unix)]
type Files<'a> = dyn FnMut() -> Option<std::fs::File> + Send + 'a;
#[cfg(windows)]
type Files<'a> = Option<&'a PipeClient>;

/// Checks a request.
fn accept<H: Handler, E: EventSource>(
    handler: &H,
    source: &E,
    subscription: &mut Option<EventSubscription>,
    caller: &Caller,
    files: &mut Files<'_>,
    mut request: Value,
) -> Accepted {
    let Some(obj) = request.as_object_mut() else {
        return Accepted::Answered(Some(invalid()));
    };
    let id = obj.remove("id");
    let method = obj.remove("method");
    let Some(name) = method.as_ref().and_then(Value::as_str) else {
        return Accepted::Answered(Some(invalid()));
    };
    if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
        || id
            .as_ref()
            .is_some_and(|v| !matches!(v, Value::String(_) | Value::Number(_) | Value::Null))
    {
        return Accepted::Answered(Some(invalid()));
    }
    let actor = obj.remove("actor");
    let agent = obj.remove("agent");
    let mut requester = Requester::default();
    let params = obj.remove("params").unwrap_or_else(|| json!({}));
    match Request::parse(name, params)
        .and_then(|mut req| {
            requester = caller.authorize(&mut req, actor.as_ref(), agent.as_ref())?;
            Ok(req)
        })
        .and_then(|mut req| {
            #[cfg(windows)]
            if obj.contains_key("file_handle") && crate::local::file_access(name).is_none() {
                return Err(RpcError::new(
                    ErrorCode::InvalidParams,
                    "unexpected file_handle",
                ));
            }
            if let Some(slot) = req.file_slot() {
                // Descriptors come in the order their requests do.
                #[cfg(unix)]
                let file = files().ok_or_else(|| {
                    RpcError::new(
                        ErrorCode::InvalidParams,
                        "this method needs a file passed with the request (a descriptor sent \
                         with SCM_RIGHTS on the local control socket)",
                    )
                })?;
                #[cfg(windows)]
                let file = (|| {
                    if caller.origin() != Origin::Local {
                        return None;
                    }
                    let access = crate::local::file_access(name)?;
                    let handle = obj.get("file_handle")?.as_u64()?;
                    files.as_ref()?.file(handle, access).ok()
                })()
                .ok_or_else(|| {
                    RpcError::new(
                        ErrorCode::InvalidParams,
                        "this method needs a valid file_handle on the local control pipe",
                    )
                })?;
                *slot = crate::types::PassedFile::new(file);
            }
            Ok(req)
        }) {
        Ok(Request::EventsSubscribe(params)) => {
            let begun = crate::watch::check(&params, caller.origin()).and_then(|()| {
                Ok(match &params.device {
                    None => source.subscribe(&params.kinds),
                    Some(device) => {
                        let kinds = crate::watchable(&params.kinds);
                        requester.scope_sync(|| handler.watch(device, kinds))?
                    }
                })
            });
            let reply = begun.and_then(|begun| {
                *subscription = Some(begun);
                text(json!({}))
            });
            Accepted::Answered(answer(id, reply))
        }
        Ok(request) => Accepted::Work(Box::new(Work {
            id,
            name: name.to_owned(),
            request,
            requester,
            caller: caller.clone(),
        })),
        Err(e) => Accepted::Answered(answer(id, Err(e))),
    }
}

/// What a message comes to.
enum Processed {
    Reply(Frame),
    Nothing,
    /// Answered when it is done, while the connection goes on.
    Aside(Box<Work>),
}

async fn process<H: Handler, E: EventSource>(
    handler: &H,
    source: &E,
    subscription: &mut Option<EventSubscription>,
    caller: &Caller,
    files: &mut Files<'_>,
    bytes: &[u8],
    limit: usize,
) -> Result<Processed, FrameError> {
    let mut frame = Frame::new(limit);
    match serde_json::from_slice(bytes) {
        Err(_) => frame.json(&failure(
            Value::Null,
            RpcError::new(ErrorCode::Parse, "Parse error"),
        ))?,
        Ok(Value::Array(batch)) if !batch.is_empty() => {
            let mut any = false;
            for request in batch {
                let reply = match accept(handler, source, subscription, caller, files, request) {
                    Accepted::Work(work) => work.run(handler).await,
                    Accepted::Answered(reply) => reply,
                };
                if let Some(reply) = reply {
                    frame
                        .write_all(if any { b"," } else { b"[" })
                        .map_err(|_| FrameError::Limit)?;
                    any = true;
                    frame.json(&reply)?;
                }
            }
            if !any {
                return Ok(Processed::Nothing);
            }
            frame.write_all(b"]").map_err(|_| FrameError::Limit)?;
        }
        Ok(request) => {
            let reply = match accept(handler, source, subscription, caller, files, request) {
                Accepted::Work(work) if work.waits() => return Ok(Processed::Aside(work)),
                Accepted::Work(work) => work.run(handler).await,
                Accepted::Answered(reply) => reply,
            };
            let Some(reply) = reply else {
                return Ok(Processed::Nothing);
            };
            frame.json(&reply)?;
        }
    }
    Ok(Processed::Reply(frame))
}

fn limit_error(limit: usize, id: Value) -> Frame {
    let mut frame = Frame::new(limit);
    if frame.json(&failure(id, RpcError::too_large())).is_err() {
        // Even an otherwise valid ID may be too long for an error response.
        frame = Frame::new(limit);
        frame
            .json(&failure(Value::Null, RpcError::too_large()))
            .expect("limit checked at bind");
    }
    frame
}

/// A connection carrying one JSON-RPC message (or batch) per unit: a line
/// on the local socket, a text message on a WebSocket.
pub(crate) trait Transport: Send {
    /// The next message without its delimiter, or `None` at a clean end.
    /// Must be cancel-safe: a message partly read stays buffered.
    fn recv(&mut self) -> impl Future<Output = Result<Option<Vec<u8>>, FrameError>> + Send;
    /// Sends one message.
    fn send(&mut self, frame: Frame) -> impl Future<Output = io::Result<()>> + Send;
    #[cfg(windows)]
    fn pipe_client(&self) -> Option<&PipeClient> {
        None
    }
    /// The oldest descriptor the client passed and no request took yet.
    #[cfg(unix)]
    fn take_file(&mut self) -> Option<std::fs::File> {
        None
    }
}

struct LineTransport {
    input: crate::frame::SocketReader,
    output: WriteHalf,
    #[cfg(windows)]
    client: Option<PipeClient>,
}
impl Transport for LineTransport {
    async fn recv(&mut self) -> Result<Option<Vec<u8>>, FrameError> {
        self.input.next().await
    }
    async fn send(&mut self, frame: Frame) -> io::Result<()> {
        frame.send(&mut self.output).await
    }
    #[cfg(unix)]
    fn take_file(&mut self) -> Option<std::fs::File> {
        self.input.take_file()
    }
    #[cfg(windows)]
    fn pipe_client(&self) -> Option<&PipeClient> {
        self.client.as_ref()
    }
}

/// Who a connection acts for, checked before every request.
pub(crate) enum Gate<'a> {
    /// A local socket client admitted by its system user.
    Local,
    /// A logged-in HTTP session, valid until it ends.
    Session {
        /// Shared accounts and sessions.
        auth: &'a Auth,
        /// The session cookie.
        token: String,
    },
}
impl Gate<'_> {
    fn caller(&self) -> Option<Caller> {
        match self {
            Self::Local => Some(Caller::local()),
            Self::Session { auth, token } => auth.caller(token),
        }
    }
    async fn ended(&self) {
        match self {
            Self::Local => std::future::pending().await,
            Self::Session { auth, token } => auth.ended(token).await,
        }
    }
}

/// Serves one connection until the peer leaves, `stop` fires or the gate
/// closes, answering requests in order and forwarding subscribed events.
/// One that waits for the network is answered when it is done: what comes
/// after it, and the events, do not wait with it.
pub(crate) async fn connection<H: Handler, E: EventSource>(
    mut transport: impl Transport,
    handler: &H,
    source: &E,
    limit: usize,
    mut stop: watch::Receiver<()>,
    gate: Gate<'_>,
) -> io::Result<()> {
    let mut subscription: Option<EventSubscription> = None;
    let mut aside = FuturesUnordered::new();
    let mut leaving = false;
    let ended = gate.ended();
    tokio::pin!(ended);
    loop {
        // A client may close its side and still read its answers.
        if leaving && aside.is_empty() {
            return Ok(());
        }
        // Give shutdown priority, but arbitrate fairly between events and requests.
        let next = async {
            tokio::select! {
                bytes = transport.recv(), if !leaving && aside.len() < MOST_ASIDE => bytes.map(Incoming::Frame),
                update = async { subscription.as_mut().unwrap().recv().await }, if subscription.is_some() && !leaving => Ok(Incoming::Event(update)),
                Some(reply) = aside.next(), if !aside.is_empty() => Ok(Incoming::Answer(reply)),
            }
        };
        let incoming = tokio::select! {
            biased;
            _ = stop.changed() => return Ok(()),
            () = &mut ended => return Ok(()),
            result = next => result,
        };
        let response = match incoming {
            Ok(Incoming::Frame(None)) => {
                leaving = true;
                continue;
            }
            Ok(Incoming::Answer(reply)) => {
                let Some(reply) = reply else { continue };
                let mut frame = Frame::new(limit);
                if frame.json(&reply).is_err() {
                    frame = limit_error(limit, reply.id);
                }
                Ok(Some(frame))
            }
            Ok(Incoming::Frame(Some(bytes))) => {
                // Re-checked for every message: levels and sessions can change.
                let Some(caller) = gate.caller() else {
                    return Ok(());
                };
                #[cfg(unix)]
                let mut files = || transport.take_file();
                #[cfg(windows)]
                let mut files = transport.pipe_client();
                let result = process(
                    handler,
                    source,
                    &mut subscription,
                    &caller,
                    &mut files,
                    &bytes,
                    limit,
                )
                .await;
                if matches!(result, Err(FrameError::Limit)) {
                    // A reply that does not fit fails only its request; the
                    // stream stays framed. Recover a known ID only here.
                    let id = serde_json::from_slice::<Value>(&bytes)
                        .ok()
                        .and_then(|mut v| v.as_object_mut()?.remove("id"))
                        .filter(|id| id.is_number() || id.is_string())
                        .unwrap_or(Value::Null);
                    Ok(Some(limit_error(limit, id)))
                } else {
                    match result {
                        Ok(Processed::Reply(frame)) => Ok(Some(frame)),
                        Ok(Processed::Nothing) => Ok(None),
                        Ok(Processed::Aside(work)) => {
                            aside.push(work.run(handler));
                            continue;
                        }
                        Err(e) => Err(e),
                    }
                }
            }
            Ok(Incoming::Event(update)) => {
                // Re-checked for every event too, like requests.
                let Some(caller) = gate.caller() else {
                    return Ok(());
                };
                match caller.origin() {
                    Origin::Local => event_frame(&update, limit),
                    Origin::Account => shown_event(update, caller.max_level)
                        .map_err(|e| FrameError::Io(e.into()))
                        .and_then(|update| event_frame(&update, limit)),
                }
            }
            Err(e) => Err(e),
        };
        let (frame, last) = match response {
            Ok(Some(frame)) => (frame, false),
            Ok(None) => continue,
            Err(FrameError::Io(e)) => return Err(e),
            // Only an incoming message can overflow here. The rest of it is
            // still unread, so the stream cannot be resynchronized.
            Err(FrameError::Limit) => (limit_error(limit, Value::Null), true),
        };
        // Finish an admitted change and deliver its answer if writable.
        // A suspended client may never read again. A partial frame is safe
        // to abandon only because we close the connection here.
        tokio::select! {
            biased;
            result = transport.send(frame) => result?,
            _ = stop.changed() => return Ok(()),
            () = &mut ended => return Ok(()),
        }
        if last {
            return Ok(());
        }
    }
}
/// Frames one event notification. An event too large for a message is
/// reported as lost, like one evicted before delivery.
fn event_frame(update: &impl Serialize, limit: usize) -> Result<Option<Frame>, FrameError> {
    #[derive(Serialize)]
    struct Notification<'a, T> {
        jsonrpc: &'static str,
        method: &'static str,
        params: &'a T,
    }
    fn write(params: &impl Serialize, limit: usize) -> Result<Option<Frame>, FrameError> {
        let mut frame = Frame::new(limit);
        frame.json(&Notification {
            jsonrpc: "2.0",
            method: "events.notification",
            params,
        })?;
        Ok(Some(frame))
    }
    match write(update, limit) {
        Err(FrameError::Limit) => write(&crate::Update::Lost(1), limit),
        result => result,
    }
}

// Short-lived, one per message or event.
#[allow(clippy::large_enum_variant)]
enum Incoming {
    Frame(Option<Vec<u8>>),
    Event(crate::Update),
    /// The answer of a request that waited for the network.
    Answer(Option<Response>),
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Stalled;

    impl Transport for Stalled {
        async fn recv(&mut self) -> Result<Option<Vec<u8>>, FrameError> {
            Ok(Some(
                br#"{"jsonrpc":"2.0","id":1,"method":"events.subscribe","params":{"kinds":[]}}"#
                    .to_vec(),
            ))
        }

        async fn send(&mut self, _: Frame) -> io::Result<()> {
            std::future::pending().await
        }
    }

    impl Handler for Stalled {
        async fn handle(&self, _: Request) -> Result<Reply, RpcError> {
            unreachable!()
        }
    }

    #[tokio::test]
    async fn shutdown_does_not_wait_for_a_subscriber_to_read() {
        let (stop, signal) = watch::channel(());
        let events = crate::EventHub::new(8.try_into().unwrap());
        let serving = connection(Stalled, &Stalled, &events, 4096, signal, Gate::Local);
        tokio::pin!(serving);
        // Receiving and subscribing are immediate. Only the write is pending.
        assert!(futures_util::poll!(&mut serving).is_pending());
        drop(stop);
        timeout(Duration::from_millis(250), serving)
            .await
            .unwrap()
            .unwrap();
    }
}
