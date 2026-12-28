/// The task's physical footprint from `task_info(TASK_VM_INFO)`: what the
/// system holds against an app extension's memory limit. `libc` has no
/// `proc_pid_rusage` for iOS, and only the head of the structure up to
/// `phys_footprint` (revision 1) is asked for.
pub fn resident() -> Option<u64> {
    /// `task_vm_info_data_t` up to `phys_footprint` (`<mach/task_info.h>`);
    /// every field is a multiple of 8 bytes in, so `#pragma pack(4)` there
    /// lays it out as `repr(C)` does.
    #[repr(C)]
    #[derive(Default)]
    struct TaskVmInfo {
        virtual_size: u64,
        region_count: i32,
        page_size: i32,
        sizes: [u64; 16],
        phys_footprint: u64,
    }
    const TASK_VM_INFO: libc::task_flavor_t = 22;
    unsafe extern "C" {
        /// This task's port, what `mach_task_self()` reads (`libc`
        /// deprecated its own declaration for the `mach2` crate).
        static mach_task_self_: libc::mach_port_t;
    }
    let mut info = TaskVmInfo::default();
    let mut count = (std::mem::size_of::<TaskVmInfo>() / std::mem::size_of::<libc::natural_t>())
        as libc::mach_msg_type_number_t;
    // SAFETY: `info` is writable for `count` naturals, which is what the
    // call may fill; `mach_task_self_` is set before any code runs and
    // never changes, and it is this task's own port.
    let result = unsafe {
        libc::task_info(
            mach_task_self_,
            TASK_VM_INFO,
            (&raw mut info).cast(),
            &mut count,
        )
    };
    (result == libc::KERN_SUCCESS).then_some(info.phys_footprint)
}
