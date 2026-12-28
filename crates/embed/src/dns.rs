//! Cancellable platform DNS requests. The foreign callback only schedules work.
use rivulet_core::{
    component::BoxFuture,
    error::{FlowError, FlowErrorKind},
};
use rivulet_dns::{PlatformAnswer, PlatformRecord, PlatformResolver, Question};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use tokio::sync::oneshot;

/// A DNS resource record, in the form returned by DNSServiceQueryRecord.
#[derive(Debug, uniffi::Record)]
pub struct DnsRecord {
    /// Fully qualified owner.
    pub name: String,
    /// Class-IN record type.
    pub kind: u16,
    /// Remaining TTL in seconds.
    pub ttl: u32,
    /// Uncompressed RDATA bytes.
    pub data: Vec<u8>,
}

/// Result of a physical-interface DNS lookup.
#[derive(Debug, uniffi::Enum)]
pub enum DnsResult {
    /// An empty vector denotes NODATA.
    Records {
        /// Returned class-IN records.
        records: Vec<DnsRecord>,
    },
    /// The name does not exist.
    NameError,
    /// Platform resolver error, for diagnostics.
    Failed {
        /// Diagnostic from the platform.
        message: String,
    },
    /// The embedder gave the query up itself, as when the network changed:
    /// it says nothing of the network's DNS servers.
    Cancelled,
}

/// Single-use completion for a platform lookup.
#[derive(Debug, uniffi::Object)]
pub struct DnsCompletion(Mutex<Option<oneshot::Sender<DnsResult>>>);
#[uniffi::export]
impl DnsCompletion {
    /// Delivers the final answer. Late or duplicate callbacks are harmless.
    pub fn finish(&self, result: DnsResult) {
        if let Some(reply) = self.0.lock().unwrap().take() {
            let _ = reply.send(result);
        }
    }
}

/// A resolver scoped to the given physical interface.
#[uniffi::export(with_foreign)]
pub trait NetworkDns: Send + Sync {
    /// Schedule a query without blocking the caller.
    fn query(
        &self,
        id: u64,
        interface: u32,
        name: String,
        kind: u16,
        completion: Arc<DnsCompletion>,
    );
    /// Stop and release this operation. May race its completion.
    fn cancel(&self, id: u64);
}

pub(super) struct Resolver(pub Arc<dyn NetworkDns>);
struct Pending<'a>(&'a dyn NetworkDns, u64);
impl Drop for Pending<'_> {
    fn drop(&mut self) {
        self.0.cancel(self.1);
    }
}

impl PlatformResolver for Resolver {
    fn lookup<'a>(
        &'a self,
        interface: u32,
        question: &'a Question,
    ) -> BoxFuture<'a, Result<PlatformAnswer, FlowError>> {
        Box::pin(async move {
            static NEXT: AtomicU64 = AtomicU64::new(1);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let (sender, receiver) = oneshot::channel();
            let _pending = Pending(self.0.as_ref(), id);
            self.0.query(
                id,
                interface,
                question.name().to_ascii(),
                question.query_type().into(),
                Arc::new(DnsCompletion(Mutex::new(Some(sender)))),
            );
            match receiver.await {
                Ok(DnsResult::Records { records }) => Ok(PlatformAnswer::Records(
                    records
                        .into_iter()
                        .map(|r| PlatformRecord {
                            name: r.name,
                            kind: r.kind,
                            ttl: r.ttl,
                            data: r.data,
                        })
                        .collect(),
                )),
                Ok(DnsResult::NameError) => Ok(PlatformAnswer::NameError),
                Ok(DnsResult::Failed { message }) => {
                    Err(FlowError::new(FlowErrorKind::Dns, message))
                }
                Ok(DnsResult::Cancelled) => Err(FlowError::new(
                    FlowErrorKind::Cancelled,
                    "the network changed during the DNS lookup",
                )),
                Err(e) => Err(FlowError::new(FlowErrorKind::Cancelled, e)),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Ends(fn() -> DnsResult);
    impl NetworkDns for Ends {
        fn query(&self, _: u64, _: u32, _: String, _: u16, completion: Arc<DnsCompletion>) {
            completion.finish((self.0)());
        }
        fn cancel(&self, _: u64) {}
    }

    /// What the app gave up is told from what the servers did not answer.
    #[tokio::test]
    async fn a_query_the_app_gave_up_did_not_fail() {
        let name = "name.test.".parse().unwrap();
        let question = Question::new(&name, 1.into());
        let kind = async |ends| {
            let resolver = Resolver(Arc::new(Ends(ends)));
            resolver.lookup(1, &question).await.unwrap_err().kind
        };
        let failed = || DnsResult::Failed {
            message: "no answer".into(),
        };
        assert_eq!(
            kind(|| DnsResult::Cancelled).await,
            FlowErrorKind::Cancelled
        );
        assert_eq!(kind(failed).await, FlowErrorKind::Dns);
    }
}
