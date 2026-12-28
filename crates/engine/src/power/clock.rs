//! How far a clock that keeps running during sleep is ahead of one that
//! stops, in nanoseconds: the time the system slept since it booted. Both
//! clocks of a pair run at the same rate while awake.

/// Apple platforms (macOS and iOS): `CLOCK_MONOTONIC_RAW`
/// (`mach_continuous_time`, keeps running) minus `CLOCK_UPTIME_RAW`
/// (`mach_absolute_time`, stops).
#[cfg(target_vendor = "apple")]
#[allow(unsafe_code)]
pub(super) fn offset_ns() -> i128 {
    fn read(clock: libc::clockid_t) -> i128 {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: `ts` is valid for writes and both clock IDs exist on
        // every Apple platform.
        unsafe { libc::clock_gettime(clock, &mut ts) };
        i128::from(ts.tv_sec) * 1_000_000_000 + i128::from(ts.tv_nsec)
    }
    read(libc::CLOCK_MONOTONIC_RAW) - read(libc::CLOCK_UPTIME_RAW)
}

/// Linux and Android: `CLOCK_BOOTTIME` (keeps running during suspend)
/// minus `CLOCK_MONOTONIC` (stops).
#[cfg(any(target_os = "linux", target_os = "android"))]
pub(super) fn offset_ns() -> i128 {
    use rustix::time::{ClockId, clock_gettime};
    let ns =
        |ts: rustix::time::Timespec| i128::from(ts.tv_sec) * 1_000_000_000 + i128::from(ts.tv_nsec);
    ns(clock_gettime(ClockId::Boottime)) - ns(clock_gettime(ClockId::Monotonic))
}

/// Windows: the interrupt time (keeps running) minus the unbiased one
/// (stops).
#[cfg(windows)]
pub(super) fn offset_ns() -> i128 {
    rivulet_windows::system::slept().as_nanos() as i128
}
