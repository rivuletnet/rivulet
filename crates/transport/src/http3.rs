//! HTTP/3 over the shared QUIC transport. Hyperium h3 drives the control
//! streams. CONNECT uses a separate header and DATA path (RFC 9114 §4.4).
mod body;
mod connect;

use crate::pool::SessionState;
use bytes::Bytes;
use h3::ConnectionState;
use http::{Request, Response};
use rivulet_core::error::{FlowError, FlowErrorKind};
use rivulet_core::session::{SessionPhase, SessionProtocol, SessionSignal, SessionTrace};
use std::sync::Arc;
use std::{fmt, future::poll_fn};
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// An HTTP/3 client bound to an existing QUIC connection.
pub struct Client {
    sender: h3::client::SendRequest<h3_quinn::OpenStreams, Bytes>,
    driver: JoinHandle<()>,
    connection: crate::quic::Connection,
    state: watch::Receiver<SessionState>,
    trace: Option<Arc<SessionTrace>>,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Http3Client").finish_non_exhaustive()
    }
}

impl Client {
    /// Starts the transport's control streams and HTTP/3 driver.
    pub async fn new(connection: &crate::quic::Connection) -> Result<Self, FlowError> {
        Self::establish(connection, false, None).await
    }

    /// A pooled tunnel client that records session-level transitions.
    pub async fn traced(connection: &crate::quic::Connection) -> Result<Self, FlowError> {
        Self::start(
            connection,
            false,
            None,
            Some(Arc::new(SessionTrace::default())),
        )
        .await
    }

    /// Session observations for a client created with `traced`.
    pub fn trace(&self) -> Option<&SessionTrace> {
        self.trace.as_deref()
    }

    pub(crate) async fn establish(
        connection: &crate::quic::Connection,
        ip: bool,
        cancel: Option<rivulet_core::cancel::CancellationToken>,
    ) -> Result<Self, FlowError> {
        Self::start(connection, ip, cancel, None).await
    }

    async fn start(
        connection: &crate::quic::Connection,
        ip: bool,
        cancel: Option<rivulet_core::cancel::CancellationToken>,
        trace: Option<Arc<SessionTrace>>,
    ) -> Result<Self, FlowError> {
        let handshake = connection
            .quinn()
            .handshake_data()
            .and_then(|data| data.downcast::<crate::quic::Handshake>().ok());
        if handshake.and_then(|data| data.alpn).as_deref() != Some(b"h3") {
            return Err(protocol_error("QUIC peer did not negotiate HTTP/3"));
        }
        let (mut driver, sender) = h3::client::builder()
            .max_field_section_size(16 * 1024)
            .enable_datagram(ip)
            .build(h3_quinn::Connection::new(connection.quinn().clone()))
            .await
            .map_err(protocol_error)?;
        if ip {
            // RFC 9220 and RFC 9297 require peer support before use. The
            // driver returns default settings until it receives SETTINGS.
            poll_fn(|cx| {
                use std::{borrow::Cow, task::Poll};
                if let Poll::Ready(error) = driver.poll_close(cx) {
                    return Poll::Ready(Err(protocol_error(error)));
                }
                let Cow::Borrowed(settings) = driver.settings() else {
                    return Poll::Pending;
                };
                Poll::Ready(
                    if settings.enable_extended_connect() && settings.enable_datagram() {
                        Ok(())
                    } else {
                        Err(protocol_error(
                            "HTTP/3 peer did not enable CONNECT-IP datagrams",
                        ))
                    },
                )
            })
            .await?;
        }
        let (notify, state) = watch::channel(SessionState::Ready);
        let lifetime = cancel.map(|token| (token, connection.quinn().clone()));
        let observed = trace
            .as_ref()
            .map(|t| (t.clone(), connection.quinn().clone()));
        let driver = tokio::spawn(async move {
            let drive = poll_fn(|cx| {
                let result = driver.poll_close(cx);
                if driver.is_closing() && *notify.borrow() == SessionState::Ready {
                    if let Some((trace, _)) = &observed {
                        trace.note(
                            SessionProtocol::Http3,
                            SessionPhase::Draining,
                            SessionSignal::PeerGoaway,
                            None,
                            None,
                            None,
                        );
                    }
                    notify.send_replace(SessionState::Draining);
                }
                result
            });
            if let Some((token, quic)) = lifetime {
                tokio::select! {
                    _ = drive => (),
                    _ = token.cancelled() => quic.close(0x100u32.into(),b"cancelled"),
                }
            } else {
                drive.await;
            }
            if let Some((trace, quic)) = observed {
                record_close(&trace, quic.close_reason(), SessionSignal::Unspecified);
            }
            notify.send_replace(SessionState::Closed);
        });
        Ok(Self {
            sender,
            driver,
            connection: connection.clone(),
            state,
            trace,
        })
    }

    pub(crate) fn connection(&self) -> &crate::quic::Connection {
        &self.connection
    }

    /// GOAWAY retires the connection for new requests. Existing streams
    /// remain usable while the underlying transport is alive.
    pub fn state(&self) -> watch::Receiver<SessionState> {
        self.state.clone()
    }

    /// Sends an empty request and returns final response headers. The
    /// response body is discarded by cancelling its receive direction.
    pub async fn request_headers(
        &mut self,
        request: Request<()>,
    ) -> Result<Response<()>, FlowError> {
        let mut stream = self
            .sender
            .send_request(request)
            .await
            .map_err(protocol_error)?;
        stream.finish().await.map_err(protocol_error)?;
        loop {
            let response = stream.recv_response().await.map_err(protocol_error)?;
            if !response.status().is_informational() {
                stream.stop_sending(h3::error::Code::H3_REQUEST_CANCELLED);
                return Ok(response);
            }
        }
    }
}

// Peer-supplied reason bytes and free-form transport details never leave QUIC.
fn record_close(
    trace: &SessionTrace,
    reason: Option<quinn::ConnectionError>,
    fallback: SessionSignal,
) {
    use quinn::ConnectionError as Error;
    let (signal, code) = match reason {
        Some(Error::ConnectionClosed(c)) => (
            SessionSignal::QuicConnectionClose,
            Some(c.error_code.into()),
        ),
        Some(Error::ApplicationClosed(c)) => (
            SessionSignal::QuicApplicationClose,
            Some(c.error_code.into_inner()),
        ),
        Some(Error::TransportError(e)) => (SessionSignal::QuicTransportError, Some(e.code.into())),
        Some(Error::Reset) => (SessionSignal::QuicReset, None),
        Some(Error::TimedOut) => (SessionSignal::QuicTimeout, None),
        Some(Error::LocallyClosed) => (SessionSignal::LocalClose, None),
        Some(_) => (SessionSignal::Unspecified, None),
        None => (fallback, None),
    };
    trace.note(
        SessionProtocol::Http3,
        SessionPhase::Closed,
        signal,
        None,
        code,
        None,
    );
}

impl Drop for Client {
    fn drop(&mut self) {
        if let Some(trace) = &self.trace {
            record_close(
                trace,
                self.connection.quinn().close_reason(),
                SessionSignal::LocalClose,
            );
        }
        self.driver.abort();
    }
}

fn protocol_error(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> FlowError {
    FlowError::new(FlowErrorKind::Protocol, error)
}
