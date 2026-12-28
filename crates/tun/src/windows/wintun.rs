//! `wintun.dll`, called through the functions its header declares. It is
//! loaded from the executable's directory and nowhere else.
use rivulet_windows::{devices, service::Manager};
use std::{
    fmt, io,
    os::windows::io::{BorrowedHandle, RawHandle},
    ptr::{self, NonNull},
    slice,
    sync::{Arc, OnceLock},
    thread::sleep,
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_NO_MORE_ITEMS, FreeLibrary, HMODULE},
        System::LibraryLoader::{
            GetProcAddress, LOAD_LIBRARY_SEARCH_APPLICATION_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
            LoadLibraryExW,
        },
    },
    core::{GUID, PCSTR, PCWSTR},
};

type Handle = *mut std::ffi::c_void;

/// Declares the functions with their types and loads them by name.
macro_rules! functions {
    ($($field:ident = $name:literal: fn($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        struct Library { $($field: unsafe extern "system" fn($($arg),*) $(-> $ret)?,)* }
        impl Library {
            /// # Safety
            ///
            /// `module` is `wintun.dll`.
            unsafe fn bind(module: HMODULE) -> io::Result<Self> {
                Ok(Self { $($field: {
                    let name: PCSTR = concat!($name, "\0").as_ptr();
                    // SAFETY: a loaded library and a NUL-terminated name.
                    let function = unsafe { GetProcAddress(module, name) }
                        .ok_or_else(io::Error::last_os_error)?;
                    // SAFETY: the header declares the function of this name
                    // with this type.
                    unsafe {
                        std::mem::transmute::<
                            unsafe extern "system" fn() -> isize,
                            unsafe extern "system" fn($($arg),*) $(-> $ret)?,
                        >(function)
                    }
                },)* })
            }
        }
    };
}
functions! {
    create_adapter = "WintunCreateAdapter": fn(PCWSTR, PCWSTR, *const GUID) -> Handle;
    open_adapter = "WintunOpenAdapter": fn(PCWSTR) -> Handle;
    close_adapter = "WintunCloseAdapter": fn(Handle);
    adapter_luid = "WintunGetAdapterLUID": fn(Handle, *mut u64);
    start_session = "WintunStartSession": fn(Handle, u32) -> Handle;
    end_session = "WintunEndSession": fn(Handle);
    read_wait_event = "WintunGetReadWaitEvent": fn(Handle) -> RawHandle;
    receive_packet = "WintunReceivePacket": fn(Handle, *mut u32) -> *mut u8;
    release_receive_packet = "WintunReleaseReceivePacket": fn(Handle, *const u8);
    allocate_send_packet = "WintunAllocateSendPacket": fn(Handle, u32) -> *mut u8;
    send_packet = "WintunSendPacket": fn(Handle, *const u8);
}

/// Loads `wintun.dll`.
fn load() -> io::Result<HMODULE> {
    let name: Vec<u16> = "wintun.dll\0".encode_utf16().collect();
    // Its own imports are the system's.
    let from = LOAD_LIBRARY_SEARCH_APPLICATION_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32;
    // SAFETY: a NUL-terminated name.
    let module = unsafe { LoadLibraryExW(name.as_ptr(), ptr::null_mut(), from) };
    if module.is_null() {
        let error = io::Error::last_os_error();
        return Err(io::Error::new(
            error.kind(),
            format!("wintun.dll must be in the directory of rivulet.exe: {error}"),
        ));
    }
    Ok(module)
}

fn library() -> io::Result<&'static Library> {
    static LIBRARY: OnceLock<Library> = OnceLock::new();
    if let Some(library) = LIBRARY.get() {
        return Ok(library);
    }
    // SAFETY: the library just loaded, which stays.
    let library = unsafe { Library::bind(load()?) }?;
    Ok(LIBRARY.get_or_init(|| library))
}

/// The driver's name among the services.
const DRIVER: &str = "wintun";
/// Longest wait for the adapter of a kernel that just ended to go away.
const PATIENCE: Duration = Duration::from_secs(2);

/// Takes the driver, which the first adapter installed, out of Windows
/// again, unless an adapter needs it, be it another program's. Says whether
/// it did. A program that creates an adapter later brings the driver back.
pub fn remove_driver() -> io::Result<bool> {
    if Manager::new(DRIVER).query()?.is_none() {
        return Ok(false);
    }
    let start = Instant::now();
    while devices::drives_an_adapter(DRIVER)? {
        if start.elapsed() > PATIENCE {
            return Ok(false);
        }
        sleep(Duration::from_millis(50));
    }
    let module = load()?;
    // SAFETY: a loaded library and a NUL-terminated name.
    let delete = unsafe { GetProcAddress(module, c"WintunDeleteDriver".as_ptr().cast()) };
    let deleted = match delete {
        Some(delete) => {
            // SAFETY: the header declares the function of this name with
            // this type.
            let delete = unsafe {
                std::mem::transmute::<
                    unsafe extern "system" fn() -> isize,
                    unsafe extern "system" fn() -> i32,
                >(delete)
            };
            // SAFETY: it takes nothing, and refuses while an adapter is in use.
            match unsafe { delete() } {
                0 => Err(io::Error::last_os_error()),
                _ => Ok(true),
            }
        }
        None => Err(io::Error::last_os_error()),
    };
    // Its file is about to be removed.
    // SAFETY: loaded above, and nothing of it is used any more.
    unsafe { FreeLibrary(module) };
    deleted
}

/// A network adapter this process created. It goes away when this is
/// dropped, or with the process.
pub(super) struct Adapter {
    library: &'static Library,
    handle: Handle,
}
// SAFETY: the library supports concurrent access. The final Arc ends
// only after every session has been dropped.
unsafe impl Send for Adapter {}
// SAFETY: as above.
unsafe impl Sync for Adapter {}
impl fmt::Debug for Adapter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Adapter").finish_non_exhaustive()
    }
}
impl Drop for Adapter {
    fn drop(&mut self) {
        // SAFETY: an adapter this value owns, closed once; its session has
        // ended, because the session owns this value.
        unsafe { (self.library.close_adapter)(self.handle) };
    }
}

/// An adapter and its rings of packets.
pub(super) struct Session {
    handle: Handle,
    /// After the session, which `drop` ends first.
    adapter: Arc<Adapter>,
}
// SAFETY: the library's functions are safe to call from several threads.
unsafe impl Send for Session {}
// SAFETY: as above.
unsafe impl Sync for Session {}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session").finish_non_exhaustive()
    }
}

/// Bytes each ring holds: a power of two from 128 KiB to 64 MiB.
const RING: u32 = 4 << 20;

impl Adapter {
    /// Creates an adapter called `name`. The same `guid` makes Windows see
    /// the same network each time.
    pub(super) fn create(name: &str, guid: u128) -> io::Result<Self> {
        let library = library()?;
        let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
        let kind: Vec<u16> = "Rivulet\0".encode_utf16().collect();
        // SAFETY: NUL-terminated names and an identifier.
        let handle = unsafe {
            (library.create_adapter)(name.as_ptr(), kind.as_ptr(), &GUID::from_u128(guid))
        };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { library, handle })
    }
    pub(super) fn open(name: &str) -> io::Result<Self> {
        let library = library()?;
        let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
        // SAFETY: a NUL-terminated alias. This handle owns no adapter lifetime.
        let handle = unsafe { (library.open_adapter)(name.as_ptr()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { library, handle })
    }
    pub(super) fn start(self: &Arc<Self>) -> io::Result<Session> {
        // SAFETY: a live adapter and a valid ring size.
        let handle = unsafe { (self.library.start_session)(self.handle, RING) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Session {
            handle,
            adapter: self.clone(),
        })
    }

    /// The adapter's locally unique identifier.
    pub(super) fn luid(&self) -> u64 {
        let mut luid = 0;
        // SAFETY: an open adapter and a place for the result, a union of
        // eight bytes.
        unsafe { (self.library.adapter_luid)(self.handle, &mut luid) };
        luid
    }
}
impl Session {
    /// Signalled when packets arrive after there were none.
    pub(super) fn arrived(&self) -> BorrowedHandle<'_> {
        // SAFETY: an open session, whose event lives as long as it does.
        unsafe { BorrowedHandle::borrow_raw((self.adapter.library.read_wait_event)(self.handle)) }
    }

    /// The next packet that arrived, or `WouldBlock`.
    pub(super) fn receive(&self) -> io::Result<Received<'_>> {
        let mut length = 0;
        // SAFETY: an open session and a place for the length.
        let packet = unsafe { (self.adapter.library.receive_packet)(self.handle, &mut length) };
        match NonNull::new(packet) {
            Some(packet) => Ok(Received {
                session: self,
                packet,
                length: length as usize,
            }),
            None => Err(would_block(ERROR_NO_MORE_ITEMS)),
        }
    }

    /// Sends a packet of `length` bytes that `fill` writes, or says
    /// `WouldBlock` while the ring is full.
    pub(super) fn send(&self, length: usize, fill: impl FnOnce(&mut [u8])) -> io::Result<()> {
        debug_assert!(length <= usize::from(u16::MAX));
        let library = self.adapter.library;
        // SAFETY: an open session.
        let packet = unsafe { (library.allocate_send_packet)(self.handle, length as u32) };
        if packet.is_null() {
            return Err(would_block(ERROR_BUFFER_OVERFLOW));
        }
        // SAFETY: `length` bytes that are ours until the packet is sent, in
        // memory both sides share, so always initialized.
        fill(unsafe { slice::from_raw_parts_mut(packet, length) });
        // SAFETY: the packet just allocated, sent once.
        unsafe { (library.send_packet)(self.handle, packet) };
        Ok(())
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: an open session, ended once; nothing borrows from it.
        unsafe { (self.adapter.library.end_session)(self.handle) };
    }
}

fn would_block(code: u32) -> io::Error {
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(code as i32) {
        io::ErrorKind::WouldBlock.into()
    } else {
        error
    }
}

/// A packet that arrived, given back to the ring when dropped.
pub(super) struct Received<'a> {
    session: &'a Session,
    packet: NonNull<u8>,
    length: usize,
}
impl Received<'_> {
    pub(super) fn bytes(&self) -> &[u8] {
        // SAFETY: the packet's bytes, ours until it is given back.
        unsafe { slice::from_raw_parts(self.packet.as_ptr(), self.length) }
    }
}
impl Drop for Received<'_> {
    fn drop(&mut self) {
        // SAFETY: a packet of this session, given back once.
        unsafe {
            (self.session.adapter.library.release_receive_packet)(
                self.session.handle,
                self.packet.as_ptr(),
            );
        }
    }
}
