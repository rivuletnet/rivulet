/// The task's physical footprint from `proc_pid_rusage(RUSAGE_INFO_V4)`:
/// the memory charged to this process, the number Activity Monitor shows
/// and the one macOS weighs under memory pressure. The resident size
/// (`pti_resident_size`) also counts shared pages such as mapped libraries,
/// but omits compressed memory. Either figure can be higher.
pub fn resident() -> Option<u64> {
    let mut info = std::mem::MaybeUninit::<libc::rusage_info_v4>::zeroed();
    // SAFETY: `info` is valid and writable for a `rusage_info_v4`, which is
    // what `RUSAGE_INFO_V4` asks the call to fill; it writes nothing else.
    let result = unsafe {
        libc::proc_pid_rusage(
            libc::getpid(),
            libc::RUSAGE_INFO_V4,
            info.as_mut_ptr().cast(),
        )
    };
    if result != 0 {
        return None;
    }
    // SAFETY: the struct started zeroed, which is a valid `rusage_info_v4`
    // (plain integers), and the successful call filled it.
    let info = unsafe { info.assume_init() };
    Some(info.ri_phys_footprint)
}
