//! Processes.
use crate::{event::Waiter, system::succeeded};
use std::{
    ffi::OsString,
    io,
    os::windows::{
        ffi::OsStringExt,
        io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::PathBuf,
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::{ERROR_INSUFFICIENT_BUFFER, FILETIME},
    System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
        PROCESS_TERMINATE, QueryFullProcessImageNameW, TerminateProcess,
    },
};

/// A process, which keeps its number for as long as this is open. The
/// object is signalled when the process exits.
#[derive(Debug)]
pub struct Process(OwnedHandle);

impl Process {
    /// The process `pid`.
    pub fn open(pid: u32) -> io::Result<Self> {
        Self::open_for(pid, 0)
    }
    /// The process `pid`, to [`Process::end`] it.
    pub fn open_to_end(pid: u32) -> io::Result<Self> {
        Self::open_for(pid, PROCESS_TERMINATE)
    }
    pub(crate) fn open_for(pid: u32, more: u32) -> io::Result<Self> {
        let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE | more;
        // SAFETY: plain values; the result is checked.
        let handle = unsafe { OpenProcess(access, 0, pid) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: a valid handle just opened, owned by nobody else.
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(handle) }))
    }
    /// This process.
    pub fn current() -> io::Result<Self> {
        Self::open(std::process::id())
    }
    /// Ends it at once, as a crash would, and waits up to `limit` until it is
    /// gone. One that exited already is fine.
    pub fn end(&self, limit: Duration) -> io::Result<()> {
        // SAFETY: an open process.
        let ended = succeeded(unsafe { TerminateProcess(self.0.as_raw_handle(), 1) });
        // Ending one that is exiting fails, but it goes.
        self.wait(limit).map_err(|e| ended.err().unwrap_or(e))
    }
    /// Waits up to `limit` until it is gone.
    pub fn wait(&self, limit: Duration) -> io::Result<()> {
        match Waiter::new()?.wait(&[self.0.as_handle()], Some(limit))? {
            Some(_) => Ok(()),
            None => Err(io::ErrorKind::TimedOut.into()),
        }
    }
    /// Its executable.
    pub fn path(&self) -> io::Result<PathBuf> {
        let mut path = vec![0u16; 1024];
        loop {
            let mut length = path.len() as u32;
            // SAFETY: an open process and a buffer of the stated length.
            let read = succeeded(unsafe {
                QueryFullProcessImageNameW(
                    self.0.as_raw_handle(),
                    0,
                    path.as_mut_ptr(),
                    &mut length,
                )
            });
            match read {
                Ok(()) => return Ok(OsString::from_wide(&path[..length as usize]).into()),
                // Longer than any path can be.
                Err(e) if path.len() > 32 * 1024 => return Err(e),
                Err(e) if e.raw_os_error() == Some(ERROR_INSUFFICIENT_BUFFER as i32) => {
                    path.resize(path.len() * 4, 0);
                }
                Err(e) => return Err(e),
            }
        }
    }
    /// When it started, in units of 100 ns since 1601.
    pub fn started(&self) -> io::Result<u64> {
        let [created, ..] = self.times()?;
        Ok(created)
    }
    /// The processor time it has used so far.
    pub fn busy(&self) -> io::Result<Duration> {
        let [_, _, kernel, user] = self.times()?;
        Ok(Duration::from_nanos((kernel + user) * 100))
    }
    /// When it started and exited, and its time in the system and in its own
    /// code, all in units of 100 ns.
    fn times(&self) -> io::Result<[u64; 4]> {
        let mut times = [FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        }; 4];
        let [created, exited, kernel, user] = &mut times;
        // SAFETY: an open process and four places for times.
        succeeded(unsafe {
            GetProcessTimes(self.0.as_raw_handle(), created, exited, kernel, user)
        })?;
        Ok(times.map(|t| u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime)))
    }
    /// When it started, in milliseconds since 1970.
    pub fn started_ms(&self) -> io::Result<u64> {
        const FROM_1601_TO_1970: u64 = 11_644_473_600_000;
        Ok((self.started()? / 10_000).saturating_sub(FROM_1601_TO_1970))
    }
}
impl From<Process> for OwnedHandle {
    fn from(process: Process) -> Self {
        process.0
    }
}

/// A supervisor's lifetime bound on a kernel. Its own children (including
/// the independent service updater) must survive the kernel.
#[derive(Debug)]
pub struct Job(OwnedHandle);

impl Job {
    /// Puts the kernel in a private kill-on-close job.
    pub fn supervise(pid: u32) -> io::Result<Self> {
        use windows_sys::Win32::System::{
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
                JobObjectExtendedLimitInformation, SetInformationJobObject,
            },
            Threading::PROCESS_SET_QUOTA,
        };
        let child = Process::open_for(pid, PROCESS_TERMINATE | PROCESS_SET_QUOTA)?;
        // SAFETY: unnamed, non-inheritable job.
        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if job.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: a fresh handle, closed once.
        let job = Self(unsafe { OwnedHandle::from_raw_handle(job) });
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags =
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK;
        // SAFETY: both handles are open and limits matches the information class.
        unsafe {
            succeeded(SetInformationJobObject(
                job.0.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            ))?;
            succeeded(AssignProcessToJobObject(
                job.0.as_raw_handle(),
                child.0.as_raw_handle(),
            ))?;
        }
        Ok(job)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::Watch;
    use std::{process::Command, sync::mpsc};

    #[test]
    fn knows_its_executable() {
        let path = Process::current().unwrap().path().unwrap();
        assert_eq!(
            std::fs::canonicalize(path).unwrap(),
            std::fs::canonicalize(std::env::current_exe().unwrap()).unwrap()
        );
    }

    #[test]
    fn an_exit_is_noticed() {
        let mut child = Command::new("cmd")
            .args(["/c", "set /p x="])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let process = Process::open(child.id()).unwrap();
        assert!(process.started().unwrap() >= Process::current().unwrap().started().unwrap());
        let (gone, exits) = mpsc::channel();
        let _watch = Watch::once(process.into(), move || gone.send(()).unwrap()).unwrap();
        assert!(exits.recv_timeout(Duration::from_millis(100)).is_err());
        drop(child.stdin.take());
        exits.recv_timeout(Duration::from_secs(5)).unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn ends_a_process() {
        let now = || {
            let now = std::time::SystemTime::now();
            now.duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as u64
        };
        // The clock behind the start of a process may be a tick behind.
        let before = now() - 100;
        let mut child = Command::new("cmd")
            .args(["/c", "set /p x="])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let process = Process::open_to_end(child.id()).unwrap();
        assert!((before..=now()).contains(&process.started_ms().unwrap()));
        process.end(Duration::from_secs(5)).unwrap();
        assert_eq!(child.try_wait().unwrap().unwrap().code(), Some(1));
        // It is gone, which is what was asked for.
        process.end(Duration::from_secs(5)).unwrap();
    }
}
