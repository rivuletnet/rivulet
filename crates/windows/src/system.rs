//! The machine and this process: name, clocks, time zone, memory.
use crate::net::wide_string;
use std::{io, path::PathBuf, ptr, time::Duration};
use windows_sys::Win32::{
    Foundation::{FILETIME, SYSTEMTIME},
    System::{
        Com::CoTaskMemFree,
        Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree},
        ProcessStatus::{
            K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX2,
        },
        SystemInformation::{
            ComputerNameDnsHostname, GetComputerNameExW, GetSystemDirectoryW, GetSystemInfo,
            SYSTEM_INFO,
        },
        Threading::GetCurrentProcess,
        Time::{FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTimeEx},
        WindowsProgramming::{QueryInterruptTimePrecise, QueryUnbiasedInterruptTimePrecise},
    },
    UI::Shell::{FOLDERID_ProgramData, FOLDERID_ProgramFiles, SHGetKnownFolderPath},
};
use windows_sys::core::GUID;

/// The error of a call that reports failure as zero.
pub(crate) fn succeeded(result: i32) -> io::Result<()> {
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// The machine's name, as the network knows it.
pub fn host_name() -> io::Result<String> {
    let mut buffer = [0u16; 256];
    let mut length = buffer.len() as u32;
    // SAFETY: the buffer is writable for `length` units.
    let ok =
        unsafe { GetComputerNameExW(ComputerNameDnsHostname, buffer.as_mut_ptr(), &mut length) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(String::from_utf16_lossy(&buffer[..length as usize]))
}

/// The directory of the system's own programs (`System32`).
pub fn system_dir() -> io::Result<PathBuf> {
    let mut buffer = [0u16; 512];
    // SAFETY: the buffer is writable for the length given.
    let length = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    if length == 0 || length > buffer.len() {
        return Err(io::Error::last_os_error());
    }
    Ok(String::from_utf16_lossy(&buffer[..length]).into())
}

/// Where programs for everyone are installed. Unlike the environment
/// variable, the user cannot change it.
pub fn program_files() -> io::Result<PathBuf> {
    known_folder(&FOLDERID_ProgramFiles)
}

const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Rivulet_is1";

/// The version recorded by Setup. A standalone service has no such entry.
pub fn installed_version() -> io::Result<Option<String>> {
    use crate::net::wide;
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    let mut data = [0u16; 256];
    let mut bytes = std::mem::size_of_val(&data) as u32;
    // SAFETY: the key and value are terminated, and bytes is the writable
    // buffer's capacity in bytes. RegGetValueW terminates REG_SZ values.
    let code = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            wide(UNINSTALL)?.as_ptr(),
            wide("DisplayVersion")?.as_ptr(),
            RRF_RT_REG_SZ,
            ptr::null_mut(),
            data.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if code != 0 {
        let e = io::Error::from_raw_os_error(code as i32);
        return if e.kind() == io::ErrorKind::NotFound {
            Ok(None)
        } else {
            Err(e)
        };
    }
    Ok(Some(String::from_utf16_lossy(
        &data[..(bytes as usize / 2).saturating_sub(1)],
    )))
}

/// Refresh the existing Inno Setup entry as part of installation or rollback.
pub fn set_installed_version(version: &str) -> io::Result<()> {
    use crate::net::wide;
    use windows_sys::Win32::System::Registry::{
        HKEY_LOCAL_MACHINE, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegOpenKeyExW, RegSetValueExW,
    };
    let key = wide(UNINSTALL)?;
    let name = wide("DisplayVersion")?;
    let data = wide(version)?;
    let mut handle = ptr::null_mut();
    // SAFETY: the key is NUL-terminated and handle is a valid output pointer.
    let error = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut handle,
        )
    };
    if error != 0 {
        return Err(io::Error::from_raw_os_error(error as i32));
    }
    // SAFETY: both strings include their terminators. The handle stays open
    // for the call and is closed whether the value was written or not.
    let error = unsafe {
        let result = RegSetValueExW(
            handle,
            name.as_ptr(),
            0,
            REG_SZ,
            data.as_ptr().cast(),
            (data.len() * 2) as u32,
        );
        RegCloseKey(handle);
        result
    };
    if error != 0 {
        return Err(io::Error::from_raw_os_error(error as i32));
    }
    Ok(())
}

/// Where programs keep what belongs to the whole computer; as
/// [`program_files`].
pub fn program_data() -> io::Result<PathBuf> {
    known_folder(&FOLDERID_ProgramData)
}

fn known_folder(id: &GUID) -> io::Result<PathBuf> {
    let mut path = ptr::null_mut();
    // SAFETY: an identifier and a place for the result.
    let result = unsafe { SHGetKnownFolderPath(id, 0, ptr::null_mut(), &mut path) };
    let text = (result >= 0).then(|| {
        // SAFETY: on success a NUL-terminated string.
        unsafe { wide_string(path) }
    });
    // SAFETY: to be freed also after a failure; not used after this.
    unsafe { CoTaskMemFree(path.cast()) };
    text.map(Into::into)
        .ok_or_else(|| io::Error::from_raw_os_error(result))
}

/// How long the system has slept since it started.
pub fn slept() -> Duration {
    let (mut running, mut awake) = (0, 0);
    // SAFETY: both only write the time, in steps of 100 ns.
    unsafe {
        QueryUnbiasedInterruptTimePrecise(&mut awake);
        QueryInterruptTimePrecise(&mut running);
    }
    let steps = running.saturating_sub(awake);
    Duration::new(steps / 10_000_000, (steps % 10_000_000) as u32 * 100)
}

/// Seconds local time is ahead of UTC at `unix_ms`, by the current time zone
/// and its rules for that year.
pub fn local_offset_s(unix_ms: u64) -> Option<i32> {
    /// 1970 in steps of 100 ns since 1601.
    const EPOCH: u64 = 116_444_736_000_000_000;
    // Whole seconds: a `SYSTEMTIME` keeps milliseconds only.
    let utc = EPOCH.checked_add((unix_ms / 1000).checked_mul(10_000_000)?)?;
    let time = FILETIME {
        dwLowDateTime: utc as u32,
        dwHighDateTime: (utc >> 32) as u32,
    };
    let (mut system, mut local) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    let mut shifted = FILETIME::default();
    // SAFETY: every argument is a valid structure; null is the current zone.
    let ok = unsafe {
        FileTimeToSystemTime(&time, &mut system) != 0
            && SystemTimeToTzSpecificLocalTimeEx(ptr::null(), &system, &mut local) != 0
            && SystemTimeToFileTime(&local, &mut shifted) != 0
    };
    if !ok {
        return None;
    }
    let shifted = u64::from(shifted.dwHighDateTime) << 32 | u64::from(shifted.dwLowDateTime);
    Some(((shifted as i64 - utc as i64) / 10_000_000) as i32)
}

/// Memory only this process uses that is in RAM, as Task Manager shows it;
/// the whole working set before Windows 11 22H2.
pub fn resident_bytes() -> Option<u64> {
    let mut info = PROCESS_MEMORY_COUNTERS_EX2::default();
    let counters = (&raw mut info).cast::<PROCESS_MEMORY_COUNTERS>();
    // SAFETY: the structure is writable for the size given, and starts with
    // the fields of the shorter one.
    unsafe {
        let size = size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32;
        if K32GetProcessMemoryInfo(GetCurrentProcess(), counters, size) != 0 {
            return Some(info.PrivateWorkingSetSize as u64);
        }
        let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        (K32GetProcessMemoryInfo(GetCurrentProcess(), counters, size) != 0)
            .then_some(info.WorkingSetSize as u64)
    }
}

/// Bytes in a page.
pub fn page_size() -> usize {
    let mut info = SYSTEM_INFO::default();
    // SAFETY: only writes the structure.
    unsafe { GetSystemInfo(&mut info) };
    info.dwPageSize as usize
}

/// Maps `size` bytes of zeroed pages; null when there is no memory.
pub fn map_pages(size: usize) -> *mut u8 {
    // SAFETY: a new private mapping at an address of the system's choosing
    // touches no existing memory.
    unsafe { VirtualAlloc(ptr::null(), size, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE).cast() }
}

/// Gives back what [`map_pages`] mapped.
///
/// # Safety
///
/// `ptr` must come from [`map_pages`] and not be used afterwards.
pub unsafe fn unmap_pages(ptr: *mut u8) {
    // SAFETY: the caller passes the start of a whole mapping.
    unsafe { VirtualFree(ptr.cast(), 0, MEM_RELEASE) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_the_machine_and_the_process() {
        assert!(!host_name().unwrap().is_empty());
        assert!(system_dir().unwrap().join("svchost.exe").is_file());
        assert!(program_files().unwrap().is_dir());
        assert!(program_data().unwrap().is_dir());
        let before = slept();
        std::thread::sleep(Duration::from_millis(20));
        assert!(slept().abs_diff(before) < Duration::from_millis(5));
        let offset = local_offset_s(1_795_737_600_000).unwrap();
        assert!(offset % 900 == 0 && offset.abs() <= 14 * 3600);
        assert!(resident_bytes().unwrap() > 100_000);
    }

    #[test]
    fn mapped_pages_are_zeroed_and_writable() {
        let size = page_size() * 3;
        let pages = map_pages(size);
        assert!(!pages.is_null());
        // SAFETY: `size` bytes just mapped, used by nobody else.
        unsafe {
            let bytes = std::slice::from_raw_parts_mut(pages, size);
            assert!(bytes.iter().all(|b| *b == 0));
            bytes[size - 1] = 1;
            unmap_pages(pages);
        }
    }
}
