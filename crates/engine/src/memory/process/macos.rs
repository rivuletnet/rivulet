use rivulet_control::types::ProcessMemory;
use std::mem::MaybeUninit;

unsafe extern "C" {
    fn mach_vm_region_recurse(
        task: libc::mach_port_t,
        address: *mut u64,
        size: *mut u64,
        depth: *mut u32,
        info: *mut u32,
        count: *mut u32,
    ) -> libc::kern_return_t;
}

pub(crate) fn read() -> Option<ProcessMemory> {
    let mut stats = MaybeUninit::<libc::malloc_statistics_t>::zeroed();
    // SAFETY: a null zone requests the combined statistics for all zones.
    // The output points to one writable, zero-initialized statistics record.
    let stats = unsafe {
        libc::malloc_zone_statistics(std::ptr::null_mut(), stats.as_mut_ptr());
        stats.assume_init()
    };
    let mut memory = ProcessMemory {
        allocator_used: Some(stats.size_in_use as u64),
        allocator_free: Some(stats.size_allocated.saturating_sub(stats.size_in_use) as u64),
        ..Default::default()
    };
    pages(&mut memory);
    Some(memory)
}

fn pages(memory: &mut ProcessMemory) {
    // SAFETY: reads the task's own port, which is borrowed.
    #[allow(deprecated)]
    let task = unsafe { libc::mach_task_self() };
    let mut address = 0u64;
    let (mut heap, mut stacks, mut other, mut swapped) = (0u64, 0u64, 0u64, 0u64);
    // The V0 prefix of vm_region_submap_info_64 in mach/vm_region.h is
    // 16 natural_t words, packed to 4 bytes, on both Darwin architectures.
    const WORDS: u32 = 16;
    loop {
        // Stay at depth zero. Walking the shared dyld submaps dominates
        // query time and counts pages shared with unrelated processes.
        let mut depth = 0;
        let mut size = 0;
        let mut info = [0u32; WORDS as usize];
        let mut count = WORDS;
        // SAFETY: all in/out parameters and exactly count words are writable.
        // The call walks metadata only, without touching any mapped pages.
        let result = unsafe {
            mach_vm_region_recurse(
                task,
                &mut address,
                &mut size,
                &mut depth,
                info.as_mut_ptr(),
                &mut count,
            )
        };
        if result == libc::KERN_INVALID_ADDRESS {
            break;
        }
        if result != libc::KERN_SUCCESS || count < WORDS {
            return;
        }
        if info[12] == 0 {
            // Page counts are only valid for leaf objects, not submaps.
            let resident = u64::from(info[6]);
            let dirty = u64::from(info[9]).min(resident);
            swapped += u64::from(info[8]);
            match info[5] {
                // user_tag
                1..=4 | 6..=9 | 11..=13 => heap += dirty,
                30 => stacks += resident,
                _ => other += dirty,
            }
        }
        let Some(next) = address.checked_add(size).filter(|next| *next > address) else {
            return;
        };
        address = next;
    }
    let page = super::super::mmap::page_size() as u64;
    memory.allocator_dirty = Some(heap * page);
    memory.stack_resident = Some(stacks * page);
    memory.other_dirty = Some(other * page);
    memory.swapped = Some(swapped * page);
}
