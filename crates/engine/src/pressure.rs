//! The system's word that memory is short: then the buffer pool gives back
//! every idle block, its floor included ([`crate::memory::PoolKeeper::relieve`]).
//!
//! macOS and iOS: a dispatch source of type `MEMORYPRESSURE` (warning and
//! critical) on a private serial queue. Linux: a PSI trigger on
//! `/proc/pressure/memory` (some task stalled on memory for 150 ms within
//! 2 s), polled for `POLLPRI`. Android apps cannot read PSI; the app
//! passes on `onTrimMemory` instead ([`crate::Engine::memory_pressure`]).
//! None of them wakes the process while memory is plentiful.
use crate::engine::Inner;
use rivulet_control::types::{MemoryPressureSource, MemoryReclaim};
use std::sync::Weak;
use tokio::sync::mpsc;

/// Starts following the system's memory pressure for `engine`, where the
/// platform reports it; logs why not otherwise.
pub(crate) fn start(engine: Weak<Inner>) {
    let (tx, mut rx) = mpsc::unbounded_channel::<()>();
    match sys::start(tx) {
        Ok(watch) => {
            tokio::spawn(async move {
                // Unregisters when the engine is gone.
                let _watch = watch;
                while rx.recv().await.is_some() {
                    let Some(inner) = engine.upgrade() else {
                        return;
                    };
                    inner.memory_pressure(MemoryPressureSource::System);
                }
            });
        }
        Err(reason) => {
            if let Some(inner) = engine.upgrade() {
                inner.log(rivulet_control::types::LogLevel::Debug, || {
                    format!("memory pressure is not followed: {reason}")
                });
            }
        }
    }
}

impl Inner {
    /// Memory is short, as `source` says: the buffer pool gives back every
    /// idle block, its floor included, and a `memory_reclaimed` event says
    /// how much.
    pub(crate) fn memory_pressure(&self, source: MemoryPressureSource) {
        let freed = self.pool_keeper.relieve();
        // Reports repeat while the pressure lasts; most find nothing left.
        if freed > 0 {
            self.publish(rivulet_control::Event::MemoryReclaimed(MemoryReclaim {
                source,
                freed_bytes: freed as u64,
            }));
        } else {
            self.log(rivulet_control::types::LogLevel::Debug, || {
                format!(
                    "{} is short of memory; no idle buffers to give back",
                    match source {
                        MemoryPressureSource::System => "the system",
                        MemoryPressureSource::Platform => "the platform",
                    }
                )
            });
        }
    }
}

/// Keeps a platform registration alive; dropping it unregisters.
pub(crate) trait Watch: Send + 'static {}

#[cfg(any(target_os = "macos", target_os = "ios"))]
#[allow(unsafe_code)]
mod sys {
    use super::Watch;
    use std::{
        ffi::{c_char, c_void},
        sync::Mutex,
    };
    use tokio::sync::mpsc;

    type DispatchQueue = *mut c_void;
    type DispatchSource = *mut c_void;

    // dispatch/source.h
    const MEMORYPRESSURE_WARN: usize = 0x02;
    const MEMORYPRESSURE_CRITICAL: usize = 0x04;

    // libdispatch, part of libSystem.
    unsafe extern "C" {
        static _dispatch_source_type_memorypressure: c_void;
        fn dispatch_queue_create(label: *const c_char, attr: *const c_void) -> DispatchQueue;
        fn dispatch_source_create(
            kind: *const c_void,
            handle: usize,
            mask: usize,
            queue: DispatchQueue,
        ) -> DispatchSource;
        fn dispatch_set_context(object: *mut c_void, context: *mut c_void);
        fn dispatch_source_set_event_handler_f(
            source: DispatchSource,
            handler: extern "C" fn(*mut c_void),
        );
        fn dispatch_resume(object: *mut c_void);
        fn dispatch_source_cancel(source: DispatchSource);
        fn dispatch_release(object: *mut c_void);
        fn dispatch_sync_f(
            queue: DispatchQueue,
            context: *mut c_void,
            work: extern "C" fn(*mut c_void),
        );
    }

    struct Context {
        signals: Mutex<Option<mpsc::UnboundedSender<()>>>,
    }

    struct Registration {
        context: *mut Context,
        source: DispatchSource,
        queue: DispatchQueue,
    }
    // SAFETY: the handles are only used in `Drop`, which libdispatch
    // allows on any thread; the context is shared through a mutex.
    unsafe impl Send for Registration {}
    impl Watch for Registration {}

    pub(super) fn start(signals: mpsc::UnboundedSender<()>) -> Result<Box<dyn Watch>, String> {
        // SAFETY: the label is NUL-terminated; a null attribute makes a
        // serial queue.
        let queue =
            unsafe { dispatch_queue_create(c"rivulet.memory-pressure".as_ptr(), std::ptr::null()) };
        if queue.is_null() {
            return Err("dispatch_queue_create failed".into());
        }
        // SAFETY: the type is libdispatch's own constant; `queue` is valid.
        let source = unsafe {
            dispatch_source_create(
                (&raw const _dispatch_source_type_memorypressure).cast(),
                0,
                MEMORYPRESSURE_WARN | MEMORYPRESSURE_CRITICAL,
                queue,
            )
        };
        if source.is_null() {
            // SAFETY: the queue above, released once.
            unsafe { dispatch_release(queue) };
            return Err("dispatch_source_create failed".into());
        }
        let context = Box::into_raw(Box::new(Context {
            signals: Mutex::new(Some(signals)),
        }));
        // SAFETY: `source` is valid and not resumed yet; `context` lives
        // until `Registration::drop` has cancelled the source and drained
        // its queue.
        unsafe {
            dispatch_set_context(source, context.cast());
            dispatch_source_set_event_handler_f(source, handler);
            dispatch_resume(source);
        }
        Ok(Box::new(Registration {
            context,
            source,
            queue,
        }))
    }

    extern "C" fn handler(context: *mut c_void) {
        // SAFETY: the context set at registration, alive until the
        // registration is dropped, which drains this queue first.
        let context = unsafe { &*context.cast::<Context>() };
        if let Some(signals) = context.signals.lock().unwrap().as_ref() {
            let _ = signals.send(());
        }
    }

    extern "C" fn nothing(_: *mut c_void) {}

    impl Drop for Registration {
        fn drop(&mut self) {
            // SAFETY: the handles came from `start` and are released once.
            // A handler already queued may still run after the cancel; the
            // empty synchronous block waits for it, so the context outlives
            // every call.
            unsafe {
                dispatch_source_cancel(self.source);
                dispatch_sync_f(self.queue, std::ptr::null_mut(), nothing);
                dispatch_release(self.source);
                dispatch_release(self.queue);
                drop(Box::from_raw(self.context));
            }
        }
    }
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
mod sys {
    use super::Watch;
    use rustix::fs::{Mode, OFlags};
    use std::os::fd::OwnedFd;
    use tokio::{
        io::{Interest, unix::AsyncFd},
        sync::mpsc,
    };

    /// Some task stalled on memory for 150 ms within a 2 s window; a
    /// multiple of 2 s is what unprivileged processes may ask for.
    const TRIGGER: &[u8] = b"some 150000 2000000\0";

    struct Task(tokio::task::JoinHandle<()>);
    impl Drop for Task {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
    impl Watch for Task {}

    pub(super) fn start(signals: mpsc::UnboundedSender<()>) -> Result<Box<dyn Watch>, String> {
        let fd = rustix::fs::open(
            "/proc/pressure/memory",
            OFlags::RDWR | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|e| format!("/proc/pressure/memory: {e}"))?;
        rustix::io::write(&fd, TRIGGER).map_err(|e| format!("PSI trigger: {e}"))?;
        // SAFETY: an `OwnedFd` stays open, and the same descriptor, until
        // the `AsyncFd` drops it.
        let fd: AsyncFd<OwnedFd> =
            unsafe { AsyncFd::register_with_interest(fd, Interest::PRIORITY) }
                .map_err(|e| format!("PSI trigger: {}", std::io::Error::from(e)))?;
        Ok(Box::new(Task(tokio::spawn(async move {
            loop {
                let Ok(mut guard) = fd.ready(Interest::PRIORITY).await else {
                    return;
                };
                guard.clear_ready();
                if signals.send(()).is_err() {
                    return;
                }
            }
        }))))
    }
}

#[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "linux")))]
mod sys {
    use super::Watch;
    use tokio::sync::mpsc;

    pub(super) fn start(_: mpsc::UnboundedSender<()>) -> Result<Box<dyn Watch>, String> {
        Err("the platform passes it on, if at all".into())
    }
}
