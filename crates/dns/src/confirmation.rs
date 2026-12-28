//! Short-lived evidence for negative answers obtained through an application outbound.
use crate::{Question, iterative, message};
use hickory_proto::op::{Message, ResponseCode};
use rivulet_core::{
    addr::DomainName, buf::BufPool, cancel::CancellationToken, component::Dialer, reason::Reason,
    tag::Tag,
};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{sync::Semaphore, time::Instant};

/// Inference used by the DNS response and the kernel's confirmation connections.
pub const CONFIRMATION_KEY: &str = "dns.negative_confirmation";

#[derive(Debug)]
enum Entry {
    Pending,
    Finished {
        until: Instant,
        proof: Option<(Tag, iterative::Negative)>,
    },
}

/// Shared by flows and hijacked DNS within one routing policy lifetime.
#[derive(Debug)]
pub struct Confirmations {
    entries: Mutex<HashMap<DomainName, Entry>>,
    has_proof: AtomicBool,
    slots: Arc<Semaphore>,
    cancelled: CancellationToken,
}

impl Default for Confirmations {
    fn default() -> Self {
        Self {
            entries: Mutex::default(),
            has_proof: AtomicBool::new(false),
            slots: Arc::new(Semaphore::new(16)),
            cancelled: CancellationToken::new(),
        }
    }
}

impl Confirmations {
    pub(super) fn cancel(&self) {
        self.cancelled.cancel();
    }

    /// Schedule a bounded check without waiting on it or reselecting the outbound.
    pub fn start(
        self: &Arc<Self>,
        name: DomainName,
        outbound: Tag,
        dialer: Arc<dyn Dialer>,
        pool: BufPool,
        stop: CancellationToken,
    ) {
        if self.cancelled.is_cancelled() {
            return;
        }
        let Ok(slot) = self.slots.clone().try_acquire_owned() else {
            return;
        };
        {
            let mut entries = self.entries.lock().unwrap();
            let now = Instant::now();
            if matches!(entries.get(&name), Some(Entry::Pending))
                || matches!(entries.get(&name), Some(Entry::Finished {until,..}) if *until > now)
            {
                return;
            }
            if entries.len() >= 4096 {
                entries.retain(|_, e| !matches!(e, Entry::Finished {until,..} if *until <= now));
                if entries.len() >= 4096 {
                    return;
                }
            }
            entries.insert(name.clone(), Entry::Pending);
        }
        let state = self.clone();
        tokio::spawn(async move {
            let _slot = slot;
            let work = iterative::confirm(dialer.as_ref(), &outbound, &pool, &name);
            let (ttl, result) = tokio::select! {
                biased;
                () = state.cancelled.cancelled() => return,
                () = stop.cancelled() => return,
                r = tokio::time::timeout(Duration::from_secs(12), work) => r.unwrap_or((300, None)),
            };
            let verified = result.is_some();
            state.entries.lock().unwrap().insert(
                name,
                Entry::Finished {
                    until: Instant::now() + Duration::from_secs(ttl.into()),
                    proof: result.map(|p| (outbound, p)),
                },
            );
            if verified {
                state.has_proof.store(true, Ordering::Release);
            }
        });
    }

    pub(super) fn answer(
        &self,
        name: &DomainName,
        question: &Question,
    ) -> Option<(Message, Reason)> {
        if !self.has_proof.load(Ordering::Acquire) {
            return None;
        }
        let state = self.entries.lock().unwrap();
        let Entry::Finished {
            until,
            proof: Some((outbound, proof)),
        } = state.get(name)?
        else {
            return None;
        };
        let remaining = until.checked_duration_since(Instant::now())?;
        let mut soa = (*proof.soa).clone();
        soa.ttl = remaining.as_secs().try_into().unwrap_or(300);
        let mut msg = message::empty_answer(question);
        msg.metadata.response_code = ResponseCode::NXDomain;
        for cname in proof.aliases.iter().rev() {
            let mut alias = cname.clone();
            alias.ttl = alias.ttl.min(soa.ttl);
            msg.add_answer(alias);
        }
        msg.add_authority(soa);
        Some((
            msg,
            Reason::dns_authoritative_nxdomain(outbound.to_string(), proof.authority.to_string()),
        ))
    }
}
