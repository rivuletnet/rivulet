//! Classic CONNECT and RFC 8441 extended CONNECT share the carrier DATA path.
use super::{
    Activity, Chunk, Incoming, Outgoing, SessionState, client_builder, h2_io, io_error,
    start_request,
};
use h2::client;
use http::{HeaderMap, Method, Request, Response, Uri, Version, uri::Authority};
use rivulet_core::{
    buf::BufPool, cancel::CancellationToken, compat, error::FlowError, stream::Duplex,
};
use std::sync::Arc;
use tokio::{sync::watch, task::JoinHandle};

pub(crate) struct Client {
    tx: client::SendRequest<Chunk>,
    state: watch::Sender<SessionState>,
    activity: Arc<Activity>,
    driver: JoinHandle<()>,
}

impl Client {
    pub(crate) async fn new(
        mut stream: Duplex,
        buffers: BufPool,
        ip: bool,
        cancel: CancellationToken,
    ) -> Result<Self, FlowError> {
        // TrustTunnel specifies 128 KiB per stream. CONNECT-IP carries all
        // inner flows in a single stream and needs a larger receive window.
        let window = if ip { 4 << 20 } else { 128 << 10 };
        if !ip {
            stream.recv = Box::pin(super::empty_data::Coalesce::new(
                stream.recv,
                buffers.clone(),
            ));
        }
        let (tx, mut connection) = client_builder(window)
            .handshake::<_, Chunk>(compat::into_tokio(stream, buffers))
            .await
            .map_err(|e| io_error(h2_io(e)))?;
        let mut ping = ip.then(|| connection.ping_pong().expect("single ping owner"));
        let (state, _) = watch::channel(SessionState::Ready);
        let end = state.clone();
        let driver = tokio::spawn(async move {
            tokio::select! {
                _ = cancel.cancelled() => (),
                _ = connection => (),
            }
            end.send_replace(SessionState::Closed);
        });
        let client = Self {
            tx,
            state,
            driver,
            activity: Arc::default(),
        };
        if let Some(ping) = ping.as_mut() {
            // h2 exposes the current setting but no SETTINGS future. A
            // PING acknowledgement necessarily follows the peer's preface.
            if !client.tx.is_extended_connect_protocol_enabled() {
                ping.ping(h2::Ping::opaque())
                    .await
                    .map_err(|e| io_error(h2_io(e)))?;
            }
            if !client.tx.is_extended_connect_protocol_enabled() {
                return Err(crate::tunnel::protocol(
                    "HTTP/2 peer did not enable extended CONNECT",
                ));
            }
        }
        Ok(client)
    }

    pub(crate) fn state(&self) -> watch::Receiver<SessionState> {
        self.state.subscribe()
    }

    pub(crate) fn close(&self) {
        self.state.send_replace(SessionState::Closed);
        self.driver.abort();
    }

    pub(crate) async fn connect(
        &self,
        authority: &Authority,
        path: Option<&str>,
        headers: &HeaderMap,
        buffers: BufPool,
    ) -> Result<(Response<()>, Duplex), FlowError> {
        let mut builder = Request::builder()
            .version(Version::HTTP_2)
            .method(Method::CONNECT);
        let mut uri = Uri::builder().authority(authority.clone());
        if let Some(path) = path {
            uri = uri.scheme("https").path_and_query(path);
            builder = builder.extension(h2::ext::Protocol::from_static("connect-ip"));
        }
        *builder.headers_mut().expect("valid request") = headers.clone();
        let builder = builder.uri(uri.build().map_err(crate::tunnel::protocol)?);
        let (response, send) = start_request(&self.tx, &self.state, builder, false)
            .await
            .map_err(io_error)?;
        let (head, body) = response.await.map_err(|e| io_error(h2_io(e)))?.into_parts();
        let tunnel = Duplex {
            recv: Box::pin(Incoming::tunnel(
                buffers.clone(),
                self.activity.clone(),
                body,
            )),
            send: Box::pin(Outgoing::with_buffers(buffers, send, false)),
        };
        Ok((Response::from_parts(head, ()), tunnel))
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.close();
    }
}
