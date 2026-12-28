//! The local time zone's offset, for local hours and days and
//! the command line's local times.
#![allow(unsafe_code)]

/// Seconds east of UTC at `unix_ms` in the system's time zone, read again
/// on every call so a change of time zone counts from the next call.
#[cfg(unix)]
pub fn local_offset_s(unix_ms: u64) -> i32 {
    unsafe extern "C" {
        fn tzset();
    }
    let t = (unix_ms / 1000) as libc::time_t;
    let mut tm = std::mem::MaybeUninit::<libc::tm>::zeroed();
    // SAFETY: `tzset` takes no arguments and only refreshes the C
    // library's time zone state. `localtime_r` writes only into `tm`, a
    // valid, writable `libc::tm`, and reads `t`; on success the zeroed
    // struct is fully initialized.
    let tm = unsafe {
        tzset();
        if libc::localtime_r(&t, tm.as_mut_ptr()).is_null() {
            return 0;
        }
        tm.assume_init()
    };
    i32::try_from(tm.tm_gmtoff).unwrap_or(0)
}

/// The local time zone's offset from UTC in seconds at `unix_ms`.
#[cfg(windows)]
pub fn local_offset_s(unix_ms: u64) -> i32 {
    rivulet_windows::system::local_offset_s(unix_ms).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_offset_is_a_whole_number_of_quarter_hours() {
        let offset = super::local_offset_s(1_795_737_600_000);
        assert_eq!(offset % 900, 0);
        assert!(offset.abs() <= 14 * 3600);
    }
}
