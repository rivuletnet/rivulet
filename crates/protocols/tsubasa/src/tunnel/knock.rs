//! One extra QUIC flow per negotiated session, independent of the
//! original socket until the server has answered on the new path.
use super::*;
use std::pin::Pin;
use tokio::sync::oneshot;

pub(super) type Opening = Pin<Box<dyn Future<Output = io::Result<Option<Wire>>> + Send>>;

async fn wait_for_knock(rtt: Duration, ready: oneshot::Receiver<bool>) -> bool {
    match time::timeout(rtt * 4 + Duration::from_millis(250), ready).await {
        Ok(Ok(false) | Err(_)) => return false,
        Ok(Ok(true)) => tracing::debug!("Tsubasa knock confirmed"),
        Err(_) => tracing::debug!("Tsubasa knock timed out"),
    }
    true
}

impl Peer {
    pub(super) async fn prepare_knock(&mut self, link: &Link, key: &Psk, rtt: Duration) {
        let (Wire::Look(first, _), Carrier::Quic(name)) =
            (&self.paths[0].wire, &link.settings.carrier)
        else {
            return;
        };
        let Ok(next) = Datagram::bind(&*link.egress, first.addr).await else {
            return;
        };
        let Ok(local) = next.socket.local_addr() else {
            return;
        };
        if next.payload < self.control.mtu.local
            || first
                .socket
                .local_addr()
                .is_ok_and(|a| a.port() == local.port())
        {
            return;
        }
        let (request, ready) = crate::control::knock::Request::new(local.port(), first.addr.port());
        self.control.knock = Some(request);
        let name = name.as_str().to_owned();
        let key = Psk(key.0.clone());
        let (id, header, caps) = (
            self.session.id(),
            self.session.header_len(),
            self.session.capabilities(),
        );
        // This future is polled alongside the primary flow. Dropping the
        // session also cancels the handshake and releases the socket guard.
        self.knock = Some(Box::pin(async move {
            if !wait_for_knock(rtt, ready).await {
                return Ok(None);
            }
            let look = crate::look::further(&next.socket, &key, &name, caps, id, header).await?;
            Ok(Some(Wire::Look(next, Box::new(look))))
        }));
    }

    pub(super) async fn join_knocked(&mut self, wire: Wire) -> io::Result<()> {
        // Only the subsequent authenticated path report admits payloads.
        self.paths.push(Path {
            confirmed: false,
            ..Path::new(wire)
        });
        self.feedback = Feedback::new(2);
        if self.session.short() {
            self.probes.push(probe::Probe::new());
        }
        self.write(1, &[0x43]).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test(start_paused = true)]
    async fn silence_allows_normal_handshake_but_refusal_stops_it() {
        let start = Instant::now();
        let rtt = Duration::from_millis(180);
        let (_pending, ready) = oneshot::channel();
        assert!(wait_for_knock(rtt, ready).await);
        assert_eq!(start.elapsed(), Duration::from_millis(970));
        let (tx, ready) = oneshot::channel();
        tx.send(false).unwrap();
        assert!(!wait_for_knock(rtt, ready).await);
        assert_eq!(start.elapsed(), Duration::from_millis(970));
    }
}
