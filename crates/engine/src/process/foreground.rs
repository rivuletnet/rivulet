//! Routing queries share a socket table only until its read starts.
use super::{ProcessLookup, QUEUE, Result, Socket, desktop};
use rivulet_route::ProcessIdentity;
use std::sync::Mutex;
use tokio::{
    sync::{Notify, oneshot},
    time::Instant,
};

struct Request {
    socket: Socket,
    deadline: Instant,
    reply: oneshot::Sender<Result<ProcessIdentity>>,
}

#[derive(Default)]
pub(super) struct Table {
    waiting: Mutex<Vec<Request>>,
    space: Notify,
    #[cfg(test)]
    pub(super) read: Option<ReadTable>,
}

#[cfg(test)]
pub(super) type ReadTable =
    std::sync::Arc<dyn Fn(&[Socket]) -> Vec<Result<ProcessIdentity>> + Send + Sync>;

impl ProcessLookup {
    fn table(&self, protocol: u8) -> &Table {
        if protocol == 6 {
            &self.shared.tcp
        } else {
            &self.shared.udp
        }
    }

    pub(super) async fn table_owner(
        &self,
        socket: Socket,
        deadline: Instant,
    ) -> Result<ProcessIdentity> {
        let table = self.table(socket.protocol);
        let (reply, answer) = oneshot::channel();
        let first = loop {
            let space = table.space.notified();
            {
                let mut waiting = table.waiting.lock().unwrap();
                if waiting.len() < QUEUE {
                    waiting.push(Request {
                        socket,
                        deadline,
                        reply,
                    });
                    break waiting.len() == 1;
                }
            }
            space.await;
        };
        if first {
            // The first caller can time out or go away before its peers.
            let lookup = self.clone();
            tokio::spawn(async move {
                let permit = lookup
                    .slots
                    .clone()
                    .acquire_owned()
                    .await
                    .expect("lookup slots stay open");
                tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    lookup.table(socket.protocol).run();
                });
            });
        }
        let result = answer.await;
        if Instant::now() >= deadline {
            return Err("process_lookup_timeout");
        }
        result.map_err(|_| "process_lookup_failed")?
    }
}

impl Table {
    fn run(&self) {
        // A new request, even for the very same endpoints, may belong
        // to another process by the time this read finishes.
        let mut batch = std::mem::take(&mut *self.waiting.lock().unwrap());
        self.space.notify_waiters();
        let now = Instant::now();
        batch.retain(|request| request.deadline > now && !request.reply.is_closed());
        if batch.is_empty() {
            return;
        }
        let sockets: Vec<_> = batch.iter().map(|request| request.socket).collect();
        #[cfg(test)]
        let read = self.read.as_deref().unwrap_or(&desktop::owners);
        #[cfg(not(test))]
        let read = desktop::owners;
        for (request, result) in batch.into_iter().zip(read(&sockets)) {
            let _ = request.reply.send(result);
        }
    }
}
