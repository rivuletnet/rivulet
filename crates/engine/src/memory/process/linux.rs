use rivulet_control::types::ProcessMemory;
use std::io::{self, BufRead, BufReader};

pub(crate) fn read() -> Option<ProcessMemory> {
    let memory = std::fs::File::open("/proc/self/smaps")
        .and_then(|file| pages(BufReader::new(file)))
        .unwrap_or_default();
    #[cfg(target_env = "gnu")]
    let memory = {
        let mut memory = memory;
        allocator(&mut memory);
        memory
    };
    (memory.allocator_used.is_some() || memory.anonymous_resident.is_some()).then_some(memory)
}

#[cfg(target_env = "gnu")]
fn allocator(memory: &mut ProcessMemory) {
    // Keep the daemon usable with glibc before 2.33. mallinfo's signed
    // 32-bit counters are not a reliable fallback.
    // SAFETY: the symbol name is a static C string and the function, if
    // available, is glibc's mallinfo2 with the signature declared by libc.
    let info = unsafe {
        let address = libc::dlsym(libc::RTLD_DEFAULT, c"mallinfo2".as_ptr());
        if address.is_null() {
            return;
        }
        let query: unsafe extern "C" fn() -> libc::mallinfo2 = std::mem::transmute(address);
        query()
    };
    memory.allocator_used = Some(info.uordblks.saturating_add(info.hblkhd) as u64);
    memory.allocator_free = Some(info.fordblks as u64);
}

fn pages(mut input: impl BufRead) -> io::Result<ProcessMemory> {
    let (mut rss, mut anonymous, mut stack, mut swap) = (0u64, 0, 0, 0);
    let mut on_stack = false;
    let mut line = String::new();
    // Reuse one line even with thousands of mapped regions. Do not keep
    // file names or addresses in the reply.
    while input.read_line(&mut line)? != 0 {
        if line.starts_with("Rss:") || line.starts_with("Anonymous:") || line.starts_with("Swap:") {
            let mut parts = line.split_ascii_whitespace();
            let key = parts.next();
            let n = parts
                .next()
                .and_then(|n| n.parse::<u64>().ok())
                .ok_or(io::ErrorKind::InvalidData)?
                * 1024;
            match key {
                Some("Rss:") => {
                    rss += n;
                    if on_stack {
                        stack += n;
                    }
                }
                Some("Anonymous:") => anonymous += n,
                _ => swap += n,
            }
        } else if line.as_bytes().first().is_some_and(u8::is_ascii_hexdigit)
            && line
                .split_ascii_whitespace()
                .next()
                .is_some_and(|range| range.contains('-'))
        {
            on_stack = line.trim_end().ends_with("[stack]")
                || line.contains("[anon: glibc: pthread stack:");
        }
        line.clear();
    }
    if rss == 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(ProcessMemory {
        anonymous_resident: Some(anonymous),
        mapped_resident: Some(rss.saturating_sub(anonymous)),
        stack_resident: Some(stack),
        swapped: Some(swap),
        ..Default::default()
    })
}

#[test]
fn stack_is_a_subset_and_file_mappings_can_have_private_pages() {
    let sample = b"10-20 rw-p 0 00:00 0 [stack]\nRss: 12 kB\nAnonymous: 12 kB\nSwap: 4 kB\n\
                   a0-b0 rw-p 0 08:01 1 /a file\nRss: 24 kB\nAnonymous: 8 kB\nSwap: 0 kB\n";
    let m = pages(&sample[..]).unwrap();
    assert_eq!(m.stack_resident, Some(12 * 1024));
    assert_eq!(m.anonymous_resident, Some(20 * 1024));
    assert_eq!(m.mapped_resident, Some(16 * 1024));
    assert_eq!(m.swapped, Some(4 * 1024));
    assert!(pages(&b""[..]).is_err());
}
