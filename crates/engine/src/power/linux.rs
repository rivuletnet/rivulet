//! Linux: logind's `PrepareForSleep` signal and a delay lock, over the
//! system D-Bus.
//!
//! logind only waits for programs holding a *delay* inhibitor lock, and
//! at most `InhibitDelayMaxSec` (5 seconds by default). The engine takes
//! one at start and after every wake, and closes it as soon as its state
//! is saved, or after [`SAVE_LIMIT`]. A delay lock never stops the system
//! from sleeping; a *block* lock would, and is never taken.
//!
//! The D-Bus connection runs on a thread of its own, so the answer comes
//! in time even when the engine's runtime does not respond.
use super::{Monitor, SAVE_LIMIT, Signal};
use std::{future::poll_fn, pin::Pin, sync::Arc};
use tokio::sync::{Notify, mpsc};
use zbus::{Connection, OwnedFd, Proxy};

const DESTINATION: &str = "org.freedesktop.login1";
const PATH: &str = "/org/freedesktop/login1";
const INTERFACE: &str = "org.freedesktop.login1.Manager";

/// The thread running the D-Bus connection; dropping it stops the thread.
struct Logind {
    stop: Arc<Notify>,
}
impl Monitor for Logind {}
impl Drop for Logind {
    fn drop(&mut self) {
        self.stop.notify_one();
    }
}

pub(super) fn start(signals: mpsc::UnboundedSender<Signal>) -> Result<Box<dyn Monitor>, String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("cannot start the D-Bus thread: {e}"))?;
    let stop = Arc::new(Notify::new());
    let stopped = stop.clone();
    std::thread::Builder::new()
        .name("rivulet-logind".into())
        .spawn(move || {
            runtime.block_on(async move {
                let connected = async {
                    let connection = Connection::system().await?;
                    let proxy = Proxy::new_owned(connection, DESTINATION, PATH, INTERFACE).await?;
                    let stream = proxy.receive_signal("PrepareForSleep").await?;
                    Ok::<_, zbus::Error>((proxy, stream))
                };
                let (proxy, stream) = tokio::select! {
                    connected = connected => match connected {
                        Ok(connected) => connected,
                        Err(e) => {
                            let _ = signals.send(Signal::Unavailable(format!(
                                "logind over the system D-Bus: {e}"
                            )));
                            return;
                        }
                    },
                    () = stopped.notified() => return,
                };
                tokio::select! {
                    () = follow(&proxy, stream, &signals) => {}
                    () = stopped.notified() => {}
                }
            });
        })
        .map_err(|e| format!("cannot start the D-Bus thread: {e}"))?;
    Ok(Box::new(Logind { stop }))
}

/// Takes a delay lock.
async fn inhibit(proxy: &Proxy<'_>) -> Option<OwnedFd> {
    proxy
        .call(
            "Inhibit",
            &("sleep", "rivulet", "saving state before sleep", "delay"),
        )
        .await
        .ok()
}

async fn follow(
    proxy: &Proxy<'static>,
    mut stream: zbus::proxy::SignalStream<'static>,
    signals: &mpsc::UnboundedSender<Signal>,
) {
    use futures_core::Stream;
    let mut lock = inhibit(proxy).await;
    while let Some(message) = poll_fn(|cx| Pin::new(&mut stream).poll_next(cx)).await {
        let Ok(start) = message.body().deserialize::<bool>() else {
            continue;
        };
        if start {
            let (done, saved) = std::sync::mpsc::sync_channel(1);
            if signals.send(Signal::WillSleep(done)).is_ok() {
                let _ = tokio::task::spawn_blocking(move || saved.recv_timeout(SAVE_LIMIT)).await;
            }
            // Closing the lock lets the sleep go ahead.
            lock = None;
        } else {
            let _ = signals.send(Signal::Woke);
            if lock.is_none() {
                lock = inhibit(proxy).await;
            }
        }
    }
    drop(lock);
}
