//! Event objects, a thread's wait on several of them with a precise
//! timeout, and callbacks for when an object is signalled.
use crate::{fs::Descriptor, net::wide};
use std::{
    ffi::c_void,
    fmt, io,
    os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle},
    ptr,
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_ALREADY_EXISTS, GetLastError, HANDLE, INVALID_HANDLE_VALUE, WAIT_FAILED,
        WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    System::Threading::{
        CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateEventW, CreateWaitableTimerExW,
        EVENT_MODIFY_STATE, INFINITE, OpenEventW, RegisterWaitForSingleObject, ResetEvent,
        SetEvent, SetWaitableTimer, TIMER_ALL_ACCESS, UnregisterWaitEx, WT_EXECUTEINWAITTHREAD,
        WT_EXECUTEONLYONCE, WaitForMultipleObjects,
    },
};

/// An event object.
#[derive(Debug)]
pub struct Event(OwnedHandle);

impl Event {
    /// An event one wait consumes.
    pub fn auto_reset() -> io::Result<Self> {
        Self::new(false)
    }
    /// An event that stays signalled until [`Event::reset`].
    pub fn manual_reset() -> io::Result<Self> {
        Self::new(true)
    }
    fn new(manual: bool) -> io::Result<Self> {
        // SAFETY: null attributes and name are allowed; the result is checked.
        let handle = unsafe { CreateEventW(ptr::null(), i32::from(manual), 0, ptr::null()) };
        owned(handle).map(Self)
    }
    /// A new event one wait consumes, which processes of this user, of the
    /// administrators and of the system can open by `name`.
    pub fn named(name: &str) -> io::Result<Self> {
        let descriptor = Descriptor::private()?;
        let attributes = descriptor.attributes();
        // Freed only after the last error is read.
        let name = wide(name)?;
        // SAFETY: a NUL-terminated name and attributes whose descriptor
        // outlives the call; the result is checked.
        let handle = unsafe { CreateEventW(&attributes, 0, 0, name.as_ptr()) };
        // SAFETY: reads the calling thread's last error, set by the call above.
        let existed = !handle.is_null() && unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        let event = owned(handle).map(Self)?;
        if existed {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        Ok(event)
    }
    /// The event another process made with [`Event::named`], to set it.
    pub fn open(name: &str) -> io::Result<Self> {
        // SAFETY: a NUL-terminated name; the result is checked.
        owned(unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, wide(name)?.as_ptr()) }).map(Self)
    }
    /// Signals the event.
    pub fn set(&self) {
        // SAFETY: the handle is an event this value owns.
        unsafe { SetEvent(self.0.as_raw_handle()) };
    }
    /// Clears the event.
    pub fn reset(&self) {
        // SAFETY: the handle is an event this value owns.
        unsafe { ResetEvent(self.0.as_raw_handle()) };
    }
}
impl AsHandle for Event {
    fn as_handle(&self) -> BorrowedHandle<'_> {
        self.0.as_handle()
    }
}
impl From<Event> for OwnedHandle {
    fn from(event: Event) -> Self {
        event.0
    }
}

pub(crate) type Callback = dyn Fn() + Send + Sync;

/// A wait for an object on a thread of the system's pool.
pub(crate) struct Registration {
    wait: HANDLE,
    /// Kept for the wait, which holds the inner box's address.
    _callback: Box<Box<Callback>>,
}
// SAFETY: a wait may be ended from any thread, and the callback is `Send`
// and `Sync`.
unsafe impl Send for Registration {}
// SAFETY: as above; nothing changes through a shared reference.
unsafe impl Sync for Registration {}

impl Registration {
    /// Runs `callback` when `object` is signalled, each time or only once.
    ///
    /// # Safety
    ///
    /// `object` must stay open until this value is dropped.
    pub(crate) unsafe fn new(
        object: HANDLE,
        once: bool,
        callback: Box<Callback>,
    ) -> io::Result<Self> {
        unsafe extern "system" fn fired(context: *mut c_void, _timed_out: bool) {
            // SAFETY: the callback passed below, alive until the wait is
            // unregistered, which waits for this call.
            let callback = unsafe { &*context.cast::<Box<Callback>>() };
            callback();
        }
        let callback = Box::new(callback);
        let context: *const Box<Callback> = &*callback;
        let mut wait = ptr::null_mut();
        let once = if once { WT_EXECUTEONLYONCE } else { 0 };
        // SAFETY: `object` lives until the drop by contract, and `context`
        // does because the value holds it.
        let ok = unsafe {
            RegisterWaitForSingleObject(
                &mut wait,
                object,
                Some(fired),
                context.cast(),
                INFINITE,
                WT_EXECUTEINWAITTHREAD | once,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            wait,
            _callback: callback,
        })
    }
}
impl Drop for Registration {
    /// Ends the wait, after a callback that is running.
    fn drop(&mut self) {
        // SAFETY: a wait this value registered, unregistered once.
        unsafe { UnregisterWaitEx(self.wait, INVALID_HANDLE_VALUE) };
    }
}

/// Calls back when an object is signalled, until dropped. The callback runs
/// on a thread of the system's pool and must not block.
pub struct Watch {
    /// Before `_object`, which it needs open.
    _wait: Registration,
    _object: OwnedHandle,
}
impl fmt::Debug for Watch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Watch").finish_non_exhaustive()
    }
}
impl Watch {
    /// For an object that stays signalled, such as a process: one call.
    pub fn once(
        object: OwnedHandle,
        callback: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<Self> {
        Self::new(object, true, Box::new(callback))
    }
    /// For an event a wait consumes: a call each time it is set.
    pub fn repeated(
        object: OwnedHandle,
        callback: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<Self> {
        Self::new(object, false, Box::new(callback))
    }
    fn new(object: OwnedHandle, once: bool, callback: Box<Callback>) -> io::Result<Self> {
        // SAFETY: the value owns `object`, and drops the wait first.
        let wait = unsafe { Registration::new(object.as_raw_handle(), once, callback) }?;
        Ok(Self {
            _wait: wait,
            _object: object,
        })
    }
}

fn owned(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a valid handle just created, owned by nobody else.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

/// Waits for handles with a timeout finer than the system's clock tick,
/// which by default is about 16 ms.
#[derive(Debug)]
pub struct Waiter {
    timer: OwnedHandle,
}

/// Most handles one [`Waiter::wait`] takes.
pub const MAX_HANDLES: usize = 8;

impl Waiter {
    /// A waiter with its own timer.
    pub fn new() -> io::Result<Self> {
        // SAFETY: null attributes and name are allowed; the result is checked.
        let timer = unsafe {
            CreateWaitableTimerExW(
                ptr::null(),
                ptr::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS,
            )
        };
        Ok(Self {
            timer: owned(timer)?,
        })
    }
    /// Waits until one of `handles` is signalled and returns its index, the
    /// lowest if several are, or `None` after `timeout`. Without a timeout
    /// it waits for as long as it takes.
    ///
    /// # Panics
    ///
    /// With more than [`MAX_HANDLES`] handles.
    pub fn wait(
        &self,
        handles: &[BorrowedHandle<'_>],
        timeout: Option<Duration>,
    ) -> io::Result<Option<usize>> {
        assert!(handles.len() <= MAX_HANDLES);
        let mut raw = [ptr::null_mut(); MAX_HANDLES + 1];
        for (slot, handle) in raw.iter_mut().zip(handles) {
            *slot = handle.as_raw_handle();
        }
        let mut count = handles.len();
        let wait = match timeout {
            Some(timeout) if timeout.is_zero() => 0,
            Some(timeout) => {
                // Negative: relative, in steps of 100 ns, rounded up.
                let steps = timeout.as_nanos().div_ceil(100).min(i64::MAX as u128);
                let due = -(steps as i64);
                // SAFETY: the timer is ours and `due` outlives the call.
                let set = unsafe {
                    SetWaitableTimer(self.timer.as_raw_handle(), &due, 0, None, ptr::null(), 0)
                };
                if set == 0 {
                    return Err(io::Error::last_os_error());
                }
                raw[count] = self.timer.as_raw_handle();
                count += 1;
                INFINITE
            }
            None => INFINITE,
        };
        // SAFETY: the first `count` entries are handles borrowed for the call.
        let result = unsafe { WaitForMultipleObjects(count as u32, raw.as_ptr(), 0, wait) };
        match result {
            WAIT_TIMEOUT => Ok(None),
            WAIT_FAILED => Err(io::Error::last_os_error()),
            n => {
                let index = n.wrapping_sub(WAIT_OBJECT_0) as usize;
                Ok((index < handles.len()).then_some(index))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, time::Instant};

    #[test]
    fn a_named_event_calls_back_each_time() {
        let name = format!("Local\\rivulet-event-test-{}", std::process::id());
        assert!(Event::open(&name).is_err());
        let (seen, calls) = mpsc::channel();
        let event = Event::named(&name).unwrap();
        assert!(Event::named(&name).is_err());
        let watch = Watch::repeated(event.into(), move || seen.send(()).unwrap()).unwrap();
        for _ in 0..2 {
            Event::open(&name).unwrap().set();
            calls.recv_timeout(Duration::from_secs(5)).unwrap();
        }
        drop(watch);
        assert!(calls.recv().is_err());
        assert!(Event::open(&name).is_err());
    }

    #[test]
    fn waits_for_events_and_time() {
        let (a, b) = (Event::auto_reset().unwrap(), Event::auto_reset().unwrap());
        let waiter = Waiter::new().unwrap();
        let handles = [a.as_handle(), b.as_handle()];
        assert_eq!(waiter.wait(&handles, Some(Duration::ZERO)).unwrap(), None);
        b.set();
        assert_eq!(waiter.wait(&handles, None).unwrap(), Some(1));
        let start = Instant::now();
        let short = Some(Duration::from_millis(2));
        assert_eq!(waiter.wait(&handles, short).unwrap(), None);
        assert!(start.elapsed() >= Duration::from_micros(1900));
        // A timer left running by an earlier wait does not end a later one.
        a.set();
        assert_eq!(waiter.wait(&handles, short).unwrap(), Some(0));
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(waiter.wait(&handles, Some(Duration::ZERO)).unwrap(), None);
    }
}
