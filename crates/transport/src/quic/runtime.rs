//! Drive one client's endpoint, connection and relays from the same Tokio task.
//! Ready stream writes can then accumulate before the connection packs them,
//! without waking a competing worker for each stream.
use futures_util::{StreamExt, stream};
use quinn::{AsyncTimer, AsyncUdpSocket, Runtime, TokioRuntime};
use rivulet_core::{component::BoxFuture, stream::RelayGroup};
use std::{io, net::UdpSocket, pin::Pin, sync::Arc, time::Instant};

#[derive(Debug)]
pub(super) struct ClientRuntime {
    pub(super) group: RelayGroup,
}

impl ClientRuntime {
    pub(super) fn new() -> Self {
        let (group, mut incoming) =
            tokio::sync::mpsc::unbounded_channel::<BoxFuture<'static, ()>>();
        tokio::spawn(
            stream::poll_fn(move |cx| incoming.poll_recv(cx)).for_each_concurrent(None, |job| job),
        );
        Self { group }
    }
}

impl Runtime for ClientRuntime {
    fn new_timer(&self, deadline: Instant) -> Pin<Box<dyn AsyncTimer>> {
        TokioRuntime.new_timer(deadline)
    }

    fn spawn(&self, driver: BoxFuture<'static, ()>) {
        let _ = self.group.send(driver);
    }

    fn wrap_udp_socket(&self, socket: UdpSocket) -> io::Result<Arc<dyn AsyncUdpSocket>> {
        TokioRuntime.wrap_udp_socket(socket)
    }
}
