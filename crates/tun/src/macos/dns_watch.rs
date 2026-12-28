//! Dynamic-store notifications for DNS and system proxy settings.
use super::dynamic_store::sc_error;
use crate::Error;
use core_foundation::{
    array::{CFArray, CFArrayRef},
    base::{CFType, TCFType},
    string::CFString,
};
use std::{
    ffi::c_void,
    io, ptr,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use system_configuration_sys::dynamic_store::{
    SCDynamicStoreContext, SCDynamicStoreCreate, SCDynamicStoreRef, SCDynamicStoreSetDispatchQueue,
    SCDynamicStoreSetNotificationKeys,
};

unsafe extern "C" {
    fn dispatch_queue_create(label: *const std::ffi::c_char, attr: *const c_void) -> *mut c_void;
    fn dispatch_release(object: *mut c_void);
}

pub(crate) struct StoreNotifications(CFType);

// SAFETY: the store is accessed only by SystemConfiguration on a serial
// dispatch queue. The Rust owner only unschedules and releases it on drop.
unsafe impl Send for StoreNotifications {}
// SAFETY: shared access never invokes a store operation. SystemConfiguration
// serializes the callback and retains its Arc context independently.
unsafe impl Sync for StoreNotifications {}

impl std::fmt::Debug for StoreNotifications {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("StoreNotifications")
    }
}

enum Signal {
    Dns(Arc<AtomicU64>),
    Proxy(Box<dyn Fn() + Send + Sync>),
}

impl StoreNotifications {
    pub(crate) fn subscribe(version: Arc<AtomicU64>) -> Result<Self, Error> {
        Self::watch(Signal::Dns(version), "DNS")
    }

    pub(crate) fn proxy(notify: impl Fn() + Send + Sync + 'static) -> Result<Self, Error> {
        Self::watch(Signal::Proxy(Box::new(notify)), "Proxies")
    }

    fn watch(signal: Signal, entity: &str) -> Result<Self, Error> {
        let signal = Arc::new(signal);
        let mut context = SCDynamicStoreContext {
            version: 0,
            info: Arc::as_ptr(&signal).cast_mut().cast(),
            retain: Some(retain),
            release: Some(release),
            copyDescription: None,
        };
        let name = CFString::new("rivulet network settings monitor");
        // SAFETY: the name and context are valid. SystemConfiguration retains
        // the Arc in the context through the supplied callbacks.
        let store = unsafe {
            SCDynamicStoreCreate(
                ptr::null(),
                name.as_concrete_TypeRef(),
                Some(changed),
                &mut context,
            )
        };
        if store.is_null() {
            return Err(sc_error("open the network settings notification store"));
        }
        // SAFETY: Create returned one owned CoreFoundation reference.
        let session = Self(unsafe { CFType::wrap_under_create_rule(store.cast()) });
        let keys = [
            CFString::new(&format!("State:/Network/Global/{entity}")),
            CFString::new("State:/Network/Global/IPv4"),
            CFString::new("State:/Network/Global/IPv6"),
        ];
        let patterns = [CFString::new(&format!(
            "^(Setup|State):/Network/Service/[^/]+/{entity}$"
        ))];
        let keys = CFArray::from_CFTypes(&keys);
        let patterns = CFArray::from_CFTypes(&patterns);
        // SAFETY: all three are live CoreFoundation objects of the right type.
        if unsafe {
            SCDynamicStoreSetNotificationKeys(
                store,
                keys.as_concrete_TypeRef(),
                patterns.as_concrete_TypeRef(),
            )
        } == 0
        {
            return Err(sc_error("subscribe to network settings changes"));
        }
        // SAFETY: a literal C string and null queue attributes request a
        // serial queue, whose create reference we release below.
        let queue =
            unsafe { dispatch_queue_create(c"dev.rivulet.network-settings".as_ptr(), ptr::null()) };
        if queue.is_null() {
            return Err(Error::sys(
                "create the network settings notification queue",
                io::Error::other("dispatch returned NULL"),
            ));
        }
        // SAFETY: the queue and store are valid. The store retains the
        // queue while scheduled.
        let scheduled = unsafe { SCDynamicStoreSetDispatchQueue(store, queue.cast()) };
        // SAFETY: this balances the create reference.
        unsafe { dispatch_release(queue) };
        if scheduled == 0 {
            return Err(sc_error("schedule system network settings notifications"));
        }
        Ok(session)
    }
}

impl Drop for StoreNotifications {
    fn drop(&mut self) {
        // SAFETY: this store is live. A null queue unschedules its callback.
        unsafe { SCDynamicStoreSetDispatchQueue(self.0.as_CFTypeRef().cast(), ptr::null_mut()) };
    }
}

unsafe extern "C" fn retain(info: *const c_void) -> *const c_void {
    // SAFETY: every context is created from an Arc<Signal>.
    unsafe { Arc::increment_strong_count(info.cast::<Signal>()) };
    info
}

unsafe extern "C" fn release(info: *const c_void) {
    // SAFETY: each release balances a retain of that Arc.
    unsafe { Arc::decrement_strong_count(info.cast::<Signal>()) };
}

unsafe extern "C" fn changed(_: SCDynamicStoreRef, _: CFArrayRef, info: *mut c_void) {
    // SAFETY: the store retains the signal throughout the callback.
    match unsafe { &*info.cast::<Signal>() } {
        Signal::Dns(version) => {
            version.fetch_add(1, Ordering::Release);
        }
        Signal::Proxy(notify) => {
            // A caller cannot unwind across the SystemConfiguration callback.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(notify));
        }
    }
}
