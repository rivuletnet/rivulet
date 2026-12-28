//! Windows: the power manager's suspend and resume notifications.
use super::{Monitor, SAVE_LIMIT, Signal};
use rivulet_windows::power::{Power, PowerWatch};
use tokio::sync::mpsc;

impl Monitor for PowerWatch {}

pub(super) fn start(signals: mpsc::UnboundedSender<Signal>) -> Result<Box<dyn Monitor>, String> {
    let watch = PowerWatch::new(move |power| match power {
        Power::Sleeping => {
            let (saved, wait) = std::sync::mpsc::sync_channel(1);
            if signals.send(Signal::WillSleep(saved)).is_ok() {
                // The system sleeps when this returns.
                let _ = wait.recv_timeout(SAVE_LIMIT);
            }
        }
        Power::Woke => {
            let _ = signals.send(Signal::Woke);
        }
    })
    .map_err(|e| format!("cannot register for power notifications: {e}"))?;
    Ok(Box::new(watch))
}
