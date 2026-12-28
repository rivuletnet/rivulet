//! A pooled session can stop admitting requests long before it ends.
//! Only typed observations cross the protocol boundary, never peer text.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{
    sync::{Mutex, Weak},
    time::{SystemTime, UNIX_EPOCH},
};

/// Identify the session from detail.session. Numbers may repeat after a restart.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FlowSessionKey {
    /// The session number within this kernel run.
    pub id: u64,
    /// When the session was established (Unix milliseconds).
    pub established_ms: u64,
}

/// Which session protocol supplied the observation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum SessionProtocol {
    /// HTTP/2 over a stream.
    #[serde(rename = "http2")]
    Http2,
    /// HTTP/3 over QUIC.
    #[serde(rename = "http3")]
    Http3,
}

/// A change in what the session can carry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SessionPhase {
    /// New requests are refused. Existing ones can still finish.
    Draining,
    /// The session can no longer carry streams.
    Closed,
}

/// The observed signal, not an inference about the network or an application.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SessionSignal {
    /// A GOAWAY from the peer.
    PeerGoaway,
    /// The receive stream returned end of input.
    PeerEof,
    /// The session's receive stream failed.
    ReadError,
    /// Sending or flushing session data failed.
    WriteError,
    /// The session's PING watchdog expired.
    PingTimeout,
    /// Local protocol checks rejected the connection.
    ProtocolError,
    /// The peer closed QUIC with an application close code.
    QuicApplicationClose,
    /// The peer closed QUIC with a transport close code.
    QuicConnectionClose,
    /// The QUIC stack reported a transport error.
    QuicTransportError,
    /// The QUIC stack reported a stateless reset.
    QuicReset,
    /// The QUIC stack timed out.
    QuicTimeout,
    /// Local idle cleanup.
    Idle,
    /// The local owner withdrew the session from service.
    Retired,
    /// No request stream identifiers remain.
    StreamIdsExhausted,
    /// Draining completed with no remaining streams.
    Drained,
    /// The session was closed locally.
    LocalClose,
    /// The session ended without a more specific observation.
    Unspecified,
}

/// First observation of a phase, as seen on this device.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SessionObservation {
    /// Local observation time in Unix milliseconds.
    pub at_ms: u64,
    /// The multiplexing protocol.
    pub protocol: SessionProtocol,
    /// Whether admission stopped or the session ended.
    pub phase: SessionPhase,
    /// What the protocol or transport reported.
    pub signal: SessionSignal,
    /// Open protocol streams before acting on the signal, including
    /// internal requests. Absent when the protocol cannot count them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_streams: Option<u32>,
    /// HTTP/2 or QUIC code, when the signal carries one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<u64>,
    /// Last stream the peer might have processed, from HTTP/2 GOAWAY.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_stream_id: Option<u32>,
}

/// A session may outlive all its flows. Implementations must not block on
/// I/O or call into the session.
pub trait SessionObserver: Send + Sync {
    /// Record one transition for the whole session.
    fn observed(&self, key: FlowSessionKey, event: SessionObservation);
}

#[derive(Default, Debug)]
struct State {
    owner: Option<(FlowSessionKey, Weak<dyn SessionObserver>)>,
    draining: Option<SessionObservation>,
    closed: Option<SessionObservation>,
}

/// One trace per underlying session. The driver can already be running
/// when the pool hands the session to the first tracked flow.
#[derive(Default, Debug)]
pub struct SessionTrace(Mutex<State>);

impl SessionTrace {
    /// Bind once, including any transition that raced the first lease.
    pub fn bind(&self, key: FlowSessionKey, observer: &Weak<dyn SessionObserver>) {
        let mut state = self.0.lock().unwrap();
        if state.owner.is_some() {
            return;
        }
        if let Some(sink) = observer.upgrade() {
            state.owner = Some((key, observer.clone()));
            for event in [state.draining, state.closed].into_iter().flatten() {
                sink.observed(key, event);
            }
        }
    }

    /// Keep the first signal per phase. In particular, the second task
    /// waking on cancellation cannot overwrite the first task's error.
    pub fn note(
        &self,
        protocol: SessionProtocol,
        phase: SessionPhase,
        signal: SessionSignal,
        active_streams: Option<u32>,
        code: Option<u64>,
        last_stream_id: Option<u32>,
    ) {
        let mut state = self.0.lock().unwrap();
        if state.closed.is_some() || (phase == SessionPhase::Draining && state.draining.is_some()) {
            return;
        }
        let event = SessionObservation {
            at_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
            protocol,
            phase,
            signal,
            active_streams,
            code,
            last_stream_id,
        };
        match phase {
            SessionPhase::Draining => state.draining = Some(event),
            SessionPhase::Closed => state.closed = Some(event),
        }
        if let Some((key, observer)) = &state.owner
            && let Some(sink) = observer.upgrade()
        {
            sink.observed(*key, event);
        }
    }
}
