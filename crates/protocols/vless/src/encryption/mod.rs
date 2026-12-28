//! The optional inner encryption layer between a carrier and VLESS.
//! Spec: https://github.com/XTLS/Xray-core/pull/5067. Every outbound owns
//! a separate resumption cache, including across hot reloads.
mod cipher;
mod config;
mod handshake;
mod record;

pub(crate) use config::Config;

use rivulet_core::{
    buf::BufPool,
    cancel::CancellationToken,
    component::BoxFuture,
    error::{FlowError, FlowErrorKind},
};
use rivulet_transport::carrier::{Carrier, CarrierInfo, StreamLayer};
use std::{
    io,
    sync::{Arc, Mutex},
    time::Instant,
};
use zeroize::Zeroizing;

struct Ticket {
    id: Zeroizing<[u8; 16]>,
    secret: Zeroizing<[u8; 64]>,
    expires: Instant,
}

#[derive(Default)]
struct TicketCache {
    generation: u64,
    current: Option<Arc<Ticket>>,
}

impl TicketCache {
    fn invalidate(&mut self) {
        self.current = None;
        self.generation = self.generation.wrapping_add(1);
    }

    // Do not let a handshake from the old network repopulate this cache.
    fn install(&mut self, generation: u64, ticket: Arc<Ticket>) {
        if self.generation == generation {
            self.current = Some(ticket);
        }
    }
}

type Tickets = Arc<Mutex<TicketCache>>;

pub(crate) struct Client {
    config: Arc<Config>,
    pool: BufPool,
    cancel: CancellationToken,
    tickets: Tickets,
}

impl Client {
    pub(crate) fn new(config: Arc<Config>, pool: BufPool, cancel: CancellationToken) -> Self {
        Self {
            config,
            pool,
            cancel,
            tickets: Tickets::default(),
        }
    }

    fn resume(&self) -> (u64, Option<Arc<Ticket>>) {
        if !self.config.resume {
            return (0, None);
        }
        let mut cache = self.tickets.lock().expect("VLESS ticket cache");
        if cache
            .current
            .as_ref()
            .is_some_and(|ticket| ticket.expires <= Instant::now())
        {
            cache.current = None;
        }
        (cache.generation, cache.current.clone())
    }
}

impl StreamLayer for Client {
    fn network_changed(&self) {
        self.tickets
            .lock()
            .expect("VLESS ticket cache")
            .invalidate();
    }

    fn info(&self, below: CarrierInfo) -> CarrierInfo {
        below
    }

    fn wrap<'a>(&'a self, mut below: Carrier) -> BoxFuture<'a, Result<Carrier, FlowError>> {
        Box::pin(async move {
            below.stream = tokio::select! {
                biased;
                _ = self.cancel.cancelled() => return Err(FlowError::new(FlowErrorKind::Cancelled, "VLESS outbound closed")),
                result = self.handshake(below.stream) => result.map_err(|e| {
                    let kind = match e.kind() {
                        io::ErrorKind::InvalidData => FlowErrorKind::Protocol,
                        io::ErrorKind::TimedOut => FlowErrorKind::Timeout,
                        _ => FlowErrorKind::Io,
                    };
                    FlowError::new(kind, e)
                })?,
            };
            below.headroom = below.stream.send.headroom();
            Ok(below)
        })
    }
}
