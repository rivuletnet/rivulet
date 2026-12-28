//! Bonjour, by way of the system's own service (`dns_sd.h`): an iOS app may
//! not send multicast itself, and the system asks the user before it does
//! either for an app.
#![allow(unsafe_code)]

use super::{PLACES, Report, Reports, SERVICE, SIGHTS, Sight, Trouble};
use std::{
    cell::RefCell,
    collections::HashMap,
    ffi::{CStr, CString, c_char, c_int, c_uchar, c_void},
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6},
    os::fd::{AsRawFd, RawFd},
    ptr,
    rc::Rc,
};
use tokio::{io::unix::AsyncFd, task::AbortHandle};

/// `DNSServiceRef`: one operation of the service.
type ServiceRef = *mut c_void;
type RegisterReply =
    extern "C" fn(ServiceRef, u32, i32, *const c_char, *const c_char, *const c_char, *mut c_void);
type BrowseReply = extern "C" fn(
    ServiceRef,
    u32,
    u32,
    i32,
    *const c_char,
    *const c_char,
    *const c_char,
    *mut c_void,
);
type ResolveReply = extern "C" fn(
    ServiceRef,
    u32,
    u32,
    i32,
    *const c_char,
    *const c_char,
    u16,
    u16,
    *const c_uchar,
    *mut c_void,
);
type AddressReply = extern "C" fn(
    ServiceRef,
    u32,
    u32,
    i32,
    *const c_char,
    *const libc::sockaddr,
    u32,
    *mut c_void,
);

unsafe extern "C" {
    fn DNSServiceRegister(
        service: *mut ServiceRef,
        flags: u32,
        interface: u32,
        name: *const c_char,
        kind: *const c_char,
        domain: *const c_char,
        host: *const c_char,
        port: u16,
        txt_len: u16,
        txt: *const c_void,
        reply: RegisterReply,
        context: *mut c_void,
    ) -> i32;
    fn DNSServiceBrowse(
        service: *mut ServiceRef,
        flags: u32,
        interface: u32,
        kind: *const c_char,
        domain: *const c_char,
        reply: BrowseReply,
        context: *mut c_void,
    ) -> i32;
    fn DNSServiceResolve(
        service: *mut ServiceRef,
        flags: u32,
        interface: u32,
        name: *const c_char,
        kind: *const c_char,
        domain: *const c_char,
        reply: ResolveReply,
        context: *mut c_void,
    ) -> i32;
    fn DNSServiceGetAddrInfo(
        service: *mut ServiceRef,
        flags: u32,
        interface: u32,
        protocol: u32,
        host: *const c_char,
        reply: AddressReply,
        context: *mut c_void,
    ) -> i32;
    fn DNSServiceRefSockFD(service: ServiceRef) -> c_int;
    fn DNSServiceProcessResult(service: ServiceRef) -> i32;
    fn DNSServiceRefDeallocate(service: ServiceRef);
}

const ADD: u32 = 0x2;
const POLICY_DENIED: i32 = -65570;
const UNKNOWN: i32 = -65537;

fn trouble(error: i32) -> Report {
    Report::Trouble(match error {
        0 => None,
        POLICY_DENIED => Some(Trouble::Denied),
        _ => Some(Trouble::Failed),
    })
}

/// What the replies of one operation write to. They come on the thread that
/// asks for them, in [`Operation::turn`].
struct Context {
    reports: Reports,
    /// Of a browse: what it sees is followed further.
    sights: Rc<RefCell<HashMap<String, Sighting>>>,
    /// Of a resolve and of the addresses: whose.
    instance: String,
}

/// An instance on one interface.
struct Sighting {
    sight: Sight,
    port: u16,
    /// The resolve, and then the addresses.
    operation: Option<Running>,
}

struct Operation {
    service: ServiceRef,
    context: *mut Context,
}

impl AsRawFd for Operation {
    fn as_raw_fd(&self) -> RawFd {
        // SAFETY: the operation is alive until dropped.
        unsafe { DNSServiceRefSockFD(self.service) }
    }
}

impl Drop for Operation {
    fn drop(&mut self) {
        // SAFETY: both were made in `start` and nothing else frees them. No
        // reply comes once the operation is gone, so the context is not used
        // after it.
        unsafe {
            DNSServiceRefDeallocate(self.service);
            drop(Box::from_raw(self.context));
        }
    }
}

/// An operation whose replies are taken as they come, until dropped.
struct Running(AbortHandle);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Starts an operation with `begin`, which gets where to put it and its
/// context.
fn start(
    context: Context,
    begin: impl FnOnce(*mut ServiceRef, *mut c_void) -> i32,
) -> Result<Running, i32> {
    let context = Box::into_raw(Box::new(context));
    let mut service = ptr::null_mut();
    let error = begin(&mut service, context.cast());
    if error != 0 || service.is_null() {
        // SAFETY: made above; an operation that failed to start has no replies.
        drop(unsafe { Box::from_raw(context) });
        return Err(if error == 0 { UNKNOWN } else { error });
    }
    let operation = Operation { service, context };
    // SAFETY: the context lives as long as the operation.
    let reports = unsafe { &*context }.reports.clone();
    // SAFETY: the operation has one socket, open until it is dropped.
    let socket =
        unsafe { AsyncFd::register_with_interest(operation, tokio::io::Interest::READABLE) }
            .map_err(|_| UNKNOWN)?;
    let task = tokio::task::spawn_local(async move {
        while let Ok(mut ready) = socket.readable().await {
            // SAFETY: the operation is alive, and only this thread uses it.
            // There is something to read, so this does not wait for long.
            let error = unsafe { DNSServiceProcessResult(socket.get_ref().service) };
            ready.clear_ready();
            if error != 0 {
                let _ = reports.send(trouble(error));
                break;
            }
        }
    });
    Ok(Running(task.abort_handle()))
}

/// The context of a reply.
///
/// # Safety
///
/// `context` comes from [`start`] by way of a reply.
unsafe fn of<'a>(context: *mut c_void) -> &'a Context {
    // SAFETY: the caller's; replies only come while the operation lives.
    unsafe { &*context.cast() }
}

/// A string of a reply, empty when it has none.
///
/// # Safety
///
/// `text` is null or a C string.
unsafe fn string(text: *const c_char) -> CString {
    if text.is_null() {
        CString::default()
    } else {
        // SAFETY: the caller's.
        unsafe { CStr::from_ptr(text) }.to_owned()
    }
}

extern "C" fn registered(
    _: ServiceRef,
    _: u32,
    error: i32,
    _: *const c_char,
    _: *const c_char,
    _: *const c_char,
    context: *mut c_void,
) {
    // SAFETY: a reply of an operation of `start`.
    let _ = unsafe { of(context) }.reports.send(trouble(error));
}

extern "C" fn browsed(
    _: ServiceRef,
    flags: u32,
    interface: u32,
    error: i32,
    name: *const c_char,
    kind: *const c_char,
    domain: *const c_char,
    context: *mut c_void,
) {
    // SAFETY: a reply of an operation of `start`, with C strings.
    let (context, name, kind, domain) =
        unsafe { (of(context), string(name), string(kind), string(domain)) };
    if error != 0 {
        let _ = context.reports.send(trouble(error));
        return;
    }
    let instance = format!("{interface}/{}", name.to_string_lossy());
    if flags & ADD == 0 {
        // Not while it is borrowed: dropping an operation runs its end.
        let gone = context.sights.borrow_mut().remove(&instance);
        drop(gone);
        let _ = context.reports.send(Report::Lost(instance));
        return;
    }
    // Each is an operation of its own.
    let sights = context.sights.borrow();
    if sights.len() >= SIGHTS && !sights.contains_key(&instance) {
        return;
    }
    drop(sights);
    let next = Context {
        reports: context.reports.clone(),
        sights: context.sights.clone(),
        instance: instance.clone(),
    };
    let operation = start(next, |service, context| {
        // SAFETY: C strings, and a context for `resolved`.
        unsafe {
            DNSServiceResolve(
                service,
                0,
                interface,
                name.as_ptr(),
                kind.as_ptr(),
                domain.as_ptr(),
                resolved,
                context,
            )
        }
    });
    let sighting = Sighting {
        sight: Sight {
            instance: instance.clone(),
            addresses: Vec::new(),
            txt: HashMap::new(),
        },
        port: 0,
        operation: operation.ok(),
    };
    let before = context.sights.borrow_mut().insert(instance, sighting);
    drop(before);
}

extern "C" fn resolved(
    _: ServiceRef,
    _: u32,
    interface: u32,
    error: i32,
    _: *const c_char,
    host: *const c_char,
    port: u16,
    txt_len: u16,
    txt: *const c_uchar,
    context: *mut c_void,
) {
    // SAFETY: a reply of an operation of `start`, with a C string.
    let (context, host) = unsafe { (of(context), string(host)) };
    if error != 0 {
        return;
    }
    let txt = if txt.is_null() {
        &[]
    } else {
        // SAFETY: the reply says how long the record is.
        unsafe { std::slice::from_raw_parts(txt, txt_len.into()) }
    };
    let next = Context {
        reports: context.reports.clone(),
        sights: context.sights.clone(),
        instance: context.instance.clone(),
    };
    let operation = start(next, |service, context| {
        // SAFETY: a C string, and a context for `located`. Without a
        // protocol the system asks for those this network has.
        unsafe { DNSServiceGetAddrInfo(service, 0, interface, 0, host.as_ptr(), located, context) }
    });
    let before = match context.sights.borrow_mut().get_mut(&context.instance) {
        Some(sighting) => {
            sighting.sight.txt = entries(txt);
            sighting.sight.addresses.clear();
            sighting.port = u16::from_be(port);
            std::mem::replace(&mut sighting.operation, operation.ok())
        }
        None => None,
    };
    // Aborted, not dropped here: it is the one that is replying.
    drop(before);
}

extern "C" fn located(
    _: ServiceRef,
    flags: u32,
    _: u32,
    error: i32,
    _: *const c_char,
    address: *const libc::sockaddr,
    _: u32,
    context: *mut c_void,
) {
    // SAFETY: a reply of an operation of `start`.
    let context = unsafe { of(context) };
    if error != 0 || address.is_null() {
        return;
    }
    let mut sights = context.sights.borrow_mut();
    let Some(sighting) = sights.get_mut(&context.instance) else {
        return;
    };
    // SAFETY: the reply has an address of the family it says.
    let place: SocketAddr = unsafe {
        match i32::from((*address).sa_family) {
            libc::AF_INET => {
                let address = &*address.cast::<libc::sockaddr_in>();
                (
                    Ipv4Addr::from(u32::from_be(address.sin_addr.s_addr)),
                    sighting.port,
                )
                    .into()
            }
            libc::AF_INET6 => {
                let address = &*address.cast::<libc::sockaddr_in6>();
                SocketAddrV6::new(
                    Ipv6Addr::from(address.sin6_addr.s6_addr),
                    sighting.port,
                    0,
                    address.sin6_scope_id,
                )
                .into()
            }
            _ => return,
        }
    };
    let places = &mut sighting.sight.addresses;
    places.retain(|other| *other != place);
    if flags & ADD != 0 && places.len() < PLACES {
        places.push(place);
    }
    let _ = context.reports.send(Report::Saw(sighting.sight.clone()));
}

/// The entries of a TXT record: each behind its length.
fn entries(mut record: &[u8]) -> HashMap<String, String> {
    let mut entries = HashMap::new();
    while let Some((&len, rest)) = record.split_first() {
        let Some((entry, next)) = rest.split_at_checked(len.into()) else {
            break;
        };
        if let Some((key, value)) = std::str::from_utf8(entry)
            .ok()
            .and_then(|entry| entry.split_once('='))
        {
            entries.insert(key.to_owned(), value.to_owned());
        }
        record = next;
    }
    entries
}

fn record(entries: &HashMap<String, String>) -> Vec<u8> {
    let mut record = Vec::new();
    for (key, value) in entries {
        let entry = format!("{key}={value}");
        // A name of 64 characters fits; what would not has no place here.
        if let Ok(len) = u8::try_from(entry.len()) {
            record.push(len);
            record.extend(entry.bytes());
        }
    }
    record
}

pub(super) struct System {
    reports: Reports,
    kind: CString,
    shown: Option<Running>,
    looking: Option<Running>,
    sights: Rc<RefCell<HashMap<String, Sighting>>>,
}

impl System {
    pub fn new(reports: Reports) -> Self {
        Self {
            reports,
            kind: CString::new(SERVICE).expect("without a zero"),
            shown: None,
            looking: None,
            sights: Rc::default(),
        }
    }

    fn context(&self) -> Context {
        Context {
            reports: self.reports.clone(),
            sights: self.sights.clone(),
            instance: String::new(),
        }
    }

    fn started(&self, operation: Result<Running, i32>) -> Option<Running> {
        operation
            .map_err(|error| self.reports.send(trouble(error)))
            .ok()
    }

    pub fn show(&mut self, port: u16, txt: &HashMap<String, String>) {
        // It does not say who this is: that is in the TXT entries.
        let name = super::wire::text(&super::wire::nonce());
        let name = CString::new(name).expect("without a zero");
        let txt = record(txt);
        let operation = start(self.context(), |service, context| {
            // SAFETY: C strings, a record with its length, and a context for
            // `registered`.
            unsafe {
                DNSServiceRegister(
                    service,
                    0,
                    0,
                    name.as_ptr(),
                    self.kind.as_ptr(),
                    ptr::null(),
                    ptr::null(),
                    port.to_be(),
                    u16::try_from(txt.len()).unwrap_or(0),
                    txt.as_ptr().cast(),
                    registered,
                    context,
                )
            }
        });
        self.shown = self.started(operation);
    }

    pub fn hide(&mut self) {
        self.shown = None;
    }

    pub fn look(&mut self) {
        let operation = start(self.context(), |service, context| {
            // SAFETY: a C string, and a context for `browsed`.
            unsafe {
                DNSServiceBrowse(
                    service,
                    0,
                    0,
                    self.kind.as_ptr(),
                    ptr::null(),
                    browsed,
                    context,
                )
            }
        });
        self.looking = self.started(operation);
    }

    pub fn rest(&mut self) {
        self.looking = None;
        let sights = std::mem::take(&mut *self.sights.borrow_mut());
        drop(sights);
    }

    /// The system says goodbye for what is dropped, once the tasks that hold
    /// it have ended.
    pub async fn leave(&mut self) {
        self.hide();
        self.rest();
        tokio::task::yield_now().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_reads_back_as_written() {
        let txt = HashMap::from([
            ("n".to_owned(), "书房 = Mac".to_owned()),
            ("v".to_owned(), "1".to_owned()),
        ]);
        assert_eq!(entries(&record(&txt)), txt);
        assert!(entries(&[9, b'a']).is_empty());
    }
}
