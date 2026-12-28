//! The `multiplex` field: sing-box's multiplexing (smux, yamux, h2mux) on top
//! of a protocol.
//!
//! ```json
//! { "enabled": true, "protocol": "h2mux", "max_connections": 4, "min_streams": 4, "padding": false }
//! ```
//!
//! Connections are allocated as sing-box's documentation describes: the least
//! busy session takes a new stream until it carries `min_streams`, then
//! another session opens while there are fewer than `max_connections`; with
//! `max_streams` instead, a session takes up to `max_streams` streams and
//! sessions are unlimited.
//!
//! The documentation calls `max_streams` and the other two conflicting
//! without saying what happens; sing-mux's client (read 2026-11) accepts
//! all three, and so does this parser, with the same precedence:
//! `max_connections` wins and `max_streams` is then ignored; without it,
//! `max_streams` wins and `min_streams` is ignored. `min_streams` defaults
//! to 8 only when neither limit is set; with `max_connections` alone it is
//! 0 in sing-mux, a new session for each stream until the limit, which the
//! pool's 1 expresses. With neither limit set, sing-mux's code opens a
//! connection per concurrent stream; this follows the documentation's 8.
use super::raw;
use crate::pool::{PoolOptions, Strategy};
use rivulet_core::component::SettingsError;
use serde::Deserialize;
use std::{num::NonZeroUsize, time::Duration};

/// `min_streams` when neither `max_connections` nor `max_streams` is set.
pub const DEFAULT_MIN_STREAMS: usize = 8;

/// The multiplexing protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MultiplexProtocol {
    /// xtaci/smux v1.
    Smux,
    /// hashicorp/yamux.
    Yamux,
    /// HTTP/2 without TLS; sing-box's default.
    H2mux,
}

/// How sessions are shared out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limits {
    /// `max_connections` (0 is unlimited) and `min_streams`.
    Connections {
        /// Most sessions; `None` is unlimited.
        max_connections: Option<NonZeroUsize>,
        /// Streams on the least busy session before another opens.
        min_streams: NonZeroUsize,
    },
    /// `max_streams`: streams per session, sessions unlimited.
    Streams(NonZeroUsize),
}

/// A validated, enabled `multiplex`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Multiplex {
    /// The protocol (default h2mux, as sing-box).
    pub protocol: MultiplexProtocol,
    /// How sessions are shared out.
    pub limits: Limits,
    /// sing-box's padding of the first writes.
    pub padding: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    enabled: Option<bool>,
    protocol: Option<MultiplexProtocol>,
    max_connections: Option<usize>,
    min_streams: Option<usize>,
    max_streams: Option<usize>,
    padding: Option<bool>,
}

impl Multiplex {
    /// Parses the field's value at JSON Pointer `path`. Returns `None` when
    /// multiplexing is off (`enabled` absent or `false`) or invalid.
    pub fn parse(
        value: &serde_json::Value,
        path: &str,
        errors: &mut Vec<SettingsError>,
    ) -> Option<Self> {
        let raw: Raw = raw(value, path, errors)?;
        if raw.enabled != Some(true) {
            return None;
        }
        let max_streams = raw.max_streams.and_then(NonZeroUsize::new);
        let max_connections = raw.max_connections.and_then(NonZeroUsize::new);
        let min_streams = raw.min_streams.and_then(NonZeroUsize::new);
        let one = NonZeroUsize::MIN;
        let limits = match (max_connections, max_streams) {
            (Some(max), _) => Limits::Connections {
                max_connections: Some(max),
                min_streams: min_streams.unwrap_or(one),
            },
            (None, Some(max)) => Limits::Streams(max),
            (None, None) => Limits::Connections {
                max_connections: None,
                min_streams: min_streams
                    .unwrap_or(NonZeroUsize::new(DEFAULT_MIN_STREAMS).expect("nonzero")),
            },
        };
        Some(Self {
            protocol: raw.protocol.unwrap_or(MultiplexProtocol::H2mux),
            limits,
            padding: raw.padding.unwrap_or(false),
        })
    }

    /// The session pool's options for these limits, with `idle_timeout`
    /// for sessions left without streams.
    pub fn pool_options(&self, idle_timeout: Duration) -> PoolOptions {
        let unlimited = NonZeroUsize::MAX;
        let (max_sessions, max_streams, min_streams) = match self.limits {
            Limits::Connections {
                max_connections,
                min_streams,
            } => (max_connections.unwrap_or(unlimited), unlimited, min_streams),
            Limits::Streams(max) => (unlimited, max, max),
        };
        PoolOptions {
            max_sessions,
            max_streams,
            idle_timeout,
            strategy: Strategy::Balanced { min_streams },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parse(value: serde_json::Value) -> Result<Option<Multiplex>, Vec<String>> {
        let mut errors = Vec::new();
        let m = Multiplex::parse(&value, "/multiplex", &mut errors);
        if errors.is_empty() {
            Ok(m)
        } else {
            Err(errors.into_iter().map(|e| e.path).collect())
        }
    }

    #[test]
    fn defaults_and_limits() {
        assert_eq!(parse(json!({})).unwrap(), None);
        assert_eq!(
            parse(json!({"enabled": false, "protocol": "smux"})).unwrap(),
            None
        );
        let m = parse(json!({"enabled": true})).unwrap().unwrap();
        assert_eq!(m.protocol, MultiplexProtocol::H2mux);
        assert!(!m.padding);
        let o = m.pool_options(Duration::from_secs(30));
        assert_eq!(o.max_sessions, NonZeroUsize::MAX);
        assert_eq!(
            o.strategy,
            Strategy::Balanced {
                min_streams: NonZeroUsize::new(8).unwrap()
            }
        );
        let m = parse(json!({"enabled": true, "protocol": "yamux", "max_connections": 4, "min_streams": 2, "padding": true}))
            .unwrap()
            .unwrap();
        let o = m.pool_options(Duration::from_secs(30));
        assert_eq!(
            (o.max_sessions.get(), o.max_streams),
            (4, NonZeroUsize::MAX)
        );
        assert_eq!(
            o.strategy,
            Strategy::Balanced {
                min_streams: NonZeroUsize::new(2).unwrap()
            }
        );
        let m = parse(json!({"enabled": true, "max_streams": 16}))
            .unwrap()
            .unwrap();
        let o = m.pool_options(Duration::from_secs(30));
        assert_eq!(
            (o.max_sessions, o.max_streams.get()),
            (NonZeroUsize::MAX, 16)
        );
    }

    #[test]
    fn precedence_as_sing_mux() {
        let limits = |v| parse(v).unwrap().unwrap().limits;
        let n = |n| NonZeroUsize::new(n).unwrap();
        // max_connections wins over max_streams.
        assert_eq!(
            limits(
                json!({"enabled": true, "max_connections": 4, "min_streams": 2, "max_streams": 16})
            ),
            Limits::Connections {
                max_connections: Some(n(4)),
                min_streams: n(2)
            }
        );
        // With max_connections alone, a new session per busy stream.
        assert_eq!(
            limits(json!({"enabled": true, "max_connections": 4})),
            Limits::Connections {
                max_connections: Some(n(4)),
                min_streams: n(1)
            }
        );
        // max_streams wins over min_streams; zero means unset.
        assert_eq!(
            limits(
                json!({"enabled": true, "max_streams": 4, "min_streams": 2, "max_connections": 0})
            ),
            Limits::Streams(n(4))
        );
        assert_eq!(
            limits(json!({"enabled": true, "min_streams": 3, "max_streams": 0})),
            Limits::Connections {
                max_connections: None,
                min_streams: n(3)
            }
        );
    }

    #[test]
    fn errors() {
        assert_eq!(
            parse(json!({"enabled": true, "protocol": "mux"})).unwrap_err(),
            ["/multiplex"]
        );
        assert_eq!(
            parse(json!({"enabled": true, "brutal": {}})).unwrap_err(),
            ["/multiplex"]
        );
    }
}
