//! The process's limit on open files. Every flow holds at least one socket
//! (two for a relayed TCP flow, plus the TUN stack's state), and launchd
//! starts daemons with a soft limit of 256: a busy TUN exhausts it within
//! minutes, and every new connection then fails with "too many open files".
//! The soft limit is raised to what the hard limit allows, as Go programs
//! (sing-box among them) do at start.

/// The highest soft limit asked for on Apple systems: a process may not go
/// above `kern.maxfilesperproc` whatever its hard limit says, and `OPEN_MAX`
/// (10240) is the ceiling Apple documents for `setrlimit`.
#[cfg(unix)]
const APPLE_CEILING: u64 = 10_240;
/// The highest soft limit asked for elsewhere, when the hard limit is
/// unlimited.
#[cfg(unix)]
const CEILING: u64 = 1 << 20;

/// Windows has no such limit.
#[cfg(windows)]
pub fn raise_open_file_limit() -> Option<(u64, u64)> {
    None
}

/// Raises the soft limit on open files towards the hard limit. Returns the
/// limits before and after when it changed anything; leaves the limit as it
/// is when it is already high enough or cannot be raised.
#[cfg(unix)]
pub fn raise_open_file_limit() -> Option<(u64, u64)> {
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
    let limit = getrlimit(Resource::Nofile);
    // Unlimited already.
    let before = limit.current?;
    let ceiling = if cfg!(target_vendor = "apple") {
        APPLE_CEILING
    } else {
        CEILING
    };
    let target = limit.maximum.map_or(ceiling, |hard| hard.min(ceiling));
    // A lower kernel ceiling (`kern.maxfilesperproc`) refuses the first
    // try; the next ones are smaller.
    for want in [target, target.min(4096), target.min(1024)] {
        if want <= before {
            return None;
        }
        let raised = Rlimit {
            current: Some(want),
            maximum: limit.maximum,
        };
        if setrlimit(Resource::Nofile, raised).is_ok() {
            return Some((before, want));
        }
    }
    None
}

/// Makes the process's descriptor table large enough for ordinary use. Call
/// it before starting any thread.
///
/// Linux doubles the table when it is full, and in a process with threads
/// the call that needed the descriptor waits for every CPU to pass through
/// the scheduler first (an RCU grace period, 20 to 30 ms). Flows opening
/// pipes in the middle of a transfer hit that at 64 descriptors.
#[cfg(target_os = "linux")]
pub fn reserve_open_files() {
    // The table grows to hold the highest descriptor and never shrinks. The
    // usual soft limit is 1024; with a lower one this only fails.
    if let Ok(file) = std::fs::File::open("/dev/null") {
        let _ = rustix::io::fcntl_dupfd_cloexec(&file, 1023);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn the_descriptor_table_is_grown_ahead_of_use() {
        reserve_open_files();
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let size = status
            .lines()
            .find_map(|l| l.strip_prefix("FDSize:"))
            .unwrap();
        assert!(size.trim().parse::<u32>().unwrap() >= 1024);
    }

    #[test]
    fn the_soft_limit_ends_up_at_least_where_it_was() {
        use rustix::process::{Resource, getrlimit};
        let before = getrlimit(Resource::Nofile).current;
        let changed = raise_open_file_limit();
        let after = getrlimit(Resource::Nofile).current;
        match (before, after) {
            (Some(b), Some(a)) => assert!(a >= b),
            (_, None) => {}
            (None, Some(_)) => panic!("an unlimited soft limit was lowered"),
        }
        if let Some((from, to)) = changed {
            assert!(to > from);
            assert_eq!(after, Some(to));
        }
    }
}
