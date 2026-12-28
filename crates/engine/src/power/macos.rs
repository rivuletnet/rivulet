//! macOS: IOKit's system power notifications.
//!
//! `IORegisterForSystemPower` delivers the root power domain's messages on
//! a private serial dispatch queue, so no run loop thread is needed. The
//! messages that need an answer are answered on that queue:
//! `kIOMessageCanSystemSleep` at once, `kIOMessageSystemWillSleep` once the
//! engine saved its state or after [`SAVE_LIMIT`]. macOS otherwise waits up
//! to 30 seconds for the answer.
use super::{Monitor, SAVE_LIMIT, Signal};
use std::{
    ffi::{c_char, c_void},
    sync::{
        Mutex,
        atomic::{AtomicU32, Ordering},
    },
};
use tokio::sync::mpsc;

type IoObject = u32;
type IoConnect = u32;
type IoReturn = i32;
type NotificationPort = *mut c_void;
type DispatchQueue = *mut c_void;
type InterestCallback = extern "C" fn(*mut c_void, IoObject, u32, *mut c_void);

// IOKit/IOMessage.h: iokit_common_msg(n) is 0xe0000000 | n.
const CAN_SYSTEM_SLEEP: u32 = 0xe000_0270;
const SYSTEM_WILL_SLEEP: u32 = 0xe000_0280;
const SYSTEM_WILL_NOT_SLEEP: u32 = 0xe000_0290;
const SYSTEM_HAS_POWERED_ON: u32 = 0xe000_0300;

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IORegisterForSystemPower(
        refcon: *mut c_void,
        port: *mut NotificationPort,
        callback: InterestCallback,
        notifier: *mut IoObject,
    ) -> IoConnect;
    fn IODeregisterForSystemPower(notifier: *mut IoObject) -> IoReturn;
    fn IOAllowPowerChange(kernel_port: IoConnect, notification_id: isize) -> IoReturn;
    fn IONotificationPortSetDispatchQueue(port: NotificationPort, queue: DispatchQueue);
    fn IONotificationPortDestroy(port: NotificationPort);
    fn IOServiceClose(connect: IoConnect) -> i32;
}

// libdispatch, part of libSystem.
unsafe extern "C" {
    fn dispatch_queue_create(label: *const c_char, attr: *const c_void) -> DispatchQueue;
    fn dispatch_release(object: *mut c_void);
    fn dispatch_sync_f(
        queue: DispatchQueue,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
}

/// What the callback needs. Lives until the registration is gone.
struct Context {
    /// The root power domain connection, to answer on.
    root: AtomicU32,
    signals: Mutex<Option<mpsc::UnboundedSender<Signal>>>,
}

/// A registration for the system power notifications.
struct Registration {
    context: *mut Context,
    root: IoConnect,
    port: NotificationPort,
    notifier: IoObject,
    queue: DispatchQueue,
}
// SAFETY: the raw handles are only used in `Drop`, which IOKit and
// libdispatch allow on any thread; the context is shared through atomics
// and a mutex.
unsafe impl Send for Registration {}
// SAFETY: as above; `&Registration` gives no access to the handles.
unsafe impl Sync for Registration {}
impl Monitor for Registration {}

pub(super) fn start(signals: mpsc::UnboundedSender<Signal>) -> Result<Box<dyn Monitor>, String> {
    let context = Box::into_raw(Box::new(Context {
        root: AtomicU32::new(0),
        signals: Mutex::new(Some(signals)),
    }));
    let mut port: NotificationPort = std::ptr::null_mut();
    let mut notifier: IoObject = 0;
    // SAFETY: the out-pointers are valid for writes; `context` stays valid
    // until `Registration::drop` has unregistered and drained the queue.
    let root =
        unsafe { IORegisterForSystemPower(context.cast(), &mut port, callback, &mut notifier) };
    if root == 0 || port.is_null() {
        // SAFETY: nothing else refers to the context.
        drop(unsafe { Box::from_raw(context) });
        return Err("IORegisterForSystemPower failed".into());
    }
    // SAFETY: `context` is valid (see above).
    unsafe { &*context }.root.store(root, Ordering::Release);
    // SAFETY: the label is a NUL-terminated string; a null attribute
    // makes a serial queue.
    let queue = unsafe { dispatch_queue_create(c"rivulet.power".as_ptr(), std::ptr::null()) };
    // SAFETY: `port` came from the registration above, `queue` is a
    // valid queue; IOKit retains it.
    unsafe { IONotificationPortSetDispatchQueue(port, queue) };
    Ok(Box::new(Registration {
        context,
        root,
        port,
        notifier,
        queue,
    }))
}

impl Drop for Registration {
    fn drop(&mut self) {
        // SAFETY: the handles came from `start` and are released once.
        // After unregistering, a block already queued may still run; the
        // empty synchronous block waits for it, so the context outlives
        // every callback.
        unsafe {
            IODeregisterForSystemPower(&mut self.notifier);
            IOServiceClose(self.root);
            IONotificationPortDestroy(self.port);
            dispatch_sync_f(self.queue, std::ptr::null_mut(), nothing);
            dispatch_release(self.queue);
            drop(Box::from_raw(self.context));
        }
    }
}

extern "C" fn nothing(_: *mut c_void) {}

extern "C" fn callback(refcon: *mut c_void, _: IoObject, message: u32, argument: *mut c_void) {
    // SAFETY: `refcon` is the context passed at registration, alive until
    // the registration is dropped (which drains this queue first).
    let context = unsafe { &*refcon.cast::<Context>() };
    let root = context.root.load(Ordering::Acquire);
    let send = |signal| {
        context
            .signals
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .is_some_and(|s| s.send(signal).is_ok())
    };
    match message {
        CAN_SYSTEM_SLEEP => {
            // SAFETY: `root` is the registration's connection and the
            // argument is the notification's ID, as the API requires.
            unsafe { IOAllowPowerChange(root, argument as isize) };
        }
        SYSTEM_WILL_SLEEP => {
            let (done, saved) = std::sync::mpsc::sync_channel(1);
            if send(Signal::WillSleep(done)) {
                let _ = saved.recv_timeout(SAVE_LIMIT);
            }
            // SAFETY: as above.
            unsafe { IOAllowPowerChange(root, argument as isize) };
        }
        SYSTEM_WILL_NOT_SLEEP => {
            send(Signal::SleepCancelled);
        }
        SYSTEM_HAS_POWERED_ON => {
            send(Signal::Woke);
        }
        _ => {}
    }
}
