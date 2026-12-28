//! Notifications of the machine's sleep.
use crate::net::check;
use std::{ffi::c_void, fmt, io, ptr};
use windows_sys::Win32::{
    System::Power::{
        DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, HPOWERNOTIFY, PowerRegisterSuspendResumeNotification,
        PowerUnregisterSuspendResumeNotification,
    },
    UI::WindowsAndMessaging::{DEVICE_NOTIFY_CALLBACK, PBT_APMRESUMEAUTOMATIC, PBT_APMSUSPEND},
};

/// What happens to the machine.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Power {
    /// It sleeps as soon as the callback returns, or after about two
    /// seconds.
    Sleeping,
    /// It woke up.
    Woke,
}

type Callback = dyn Fn(Power) + Send + Sync;

/// Calls back around each sleep until dropped.
pub struct PowerWatch {
    handle: HPOWERNOTIFY,
}
// SAFETY: the registration may be ended from any thread, and the callback is
// `Send` and `Sync`.
unsafe impl Send for PowerWatch {}
// SAFETY: as above; nothing changes through a shared reference.
unsafe impl Sync for PowerWatch {}

impl fmt::Debug for PowerWatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PowerWatch").finish_non_exhaustive()
    }
}

unsafe extern "system" fn notified(
    context: *const c_void,
    kind: u32,
    _setting: *const c_void,
) -> u32 {
    let power = match kind {
        PBT_APMSUSPEND => Power::Sleeping,
        // Every wake says this; a second message follows when someone is
        // at the computer.
        PBT_APMRESUMEAUTOMATIC => Power::Woke,
        _ => return 0,
    };
    // SAFETY: the callback `PowerWatch::new` passed, never freed.
    let callback = unsafe { &*context.cast::<Box<Callback>>() };
    callback(power);
    0
}

impl PowerWatch {
    /// Starts watching. `callback` runs on a thread of the system's.
    pub fn new(callback: impl Fn(Power) + Send + Sync + 'static) -> io::Result<Self> {
        let callback: Box<Callback> = Box::new(callback);
        // Never freed: nothing documented says that ending the registration
        // waits for a callback that runs. A process makes one of these.
        let context: *mut Box<Callback> = Box::into_raw(Box::new(callback));
        let parameters = DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
            Callback: Some(notified),
            Context: context.cast(),
        };
        let mut handle = ptr::null_mut();
        // SAFETY: with this flag the recipient is these parameters, which
        // the call copies; the callback is never freed.
        check(unsafe {
            PowerRegisterSuspendResumeNotification(
                DEVICE_NOTIFY_CALLBACK,
                (&raw const parameters).cast_mut().cast(),
                &mut handle,
            )
        })?;
        Ok(Self {
            handle: handle as HPOWERNOTIFY,
        })
    }
}
impl Drop for PowerWatch {
    fn drop(&mut self) {
        // SAFETY: a registration this value made, ended once.
        unsafe { PowerUnregisterSuspendResumeNotification(self.handle) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registers_and_ends() {
        drop(PowerWatch::new(|_| {}).unwrap());
    }
}
