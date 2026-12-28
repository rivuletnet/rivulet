//! Programs in the session of someone who is logged in, started by the
//! system: what belongs to a user, only the user's own process can change.
use crate::{
    event::Waiter,
    fs::path_text,
    net::wide,
    service::command_line,
    system::succeeded,
    user::{self, Token},
};
use std::{
    fs::File,
    io::{self, Read, Write},
    os::windows::io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle},
    path::Path,
    ptr, thread,
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::{HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation},
    Security::SECURITY_ATTRIBUTES,
    System::{
        Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock},
        Pipes::CreatePipe,
        RemoteDesktop::{
            WTS_CURRENT_SERVER_HANDLE, WTS_EVENT_CONNECT, WTS_EVENT_DISCONNECT, WTS_EVENT_LOGOFF,
            WTS_EVENT_LOGON, WTSQueryUserToken, WTSWaitSystemEvent,
        },
        Threading::{
            CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW,
            EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, InitializeProcThreadAttributeList,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION, STARTF_USESTDHANDLES,
            STARTUPINFOEXW, STARTUPINFOW, TerminateProcess, UpdateProcThreadAttribute,
        },
    },
};

/// Longest a program may take.
const LIMIT: Duration = Duration::from_secs(10);

/// The user of `session`, for this process to act as; only the system may
/// ask.
fn session_token(session: u32) -> io::Result<Token> {
    let mut token = ptr::null_mut();
    // SAFETY: a place for the result.
    succeeded(unsafe { WTSQueryUserToken(session, &mut token) })?;
    // SAFETY: just opened, owned by nobody else.
    Ok(unsafe { OwnedHandle::from_raw_handle(token) }.into())
}

/// A pipe whose end for the program is inherited: `(ours, theirs)`.
fn pipe(program_reads: bool) -> io::Result<(File, OwnedHandle)> {
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: ptr::null_mut(),
        bInheritHandle: 1,
    };
    let (mut read, mut write) = (ptr::null_mut(), ptr::null_mut());
    // SAFETY: places for the results.
    succeeded(unsafe { CreatePipe(&mut read, &mut write, &attributes, 0) })?;
    // SAFETY: both just opened, owned by nobody else.
    let (read, write) = unsafe {
        (
            OwnedHandle::from_raw_handle(read),
            OwnedHandle::from_raw_handle(write),
        )
    };
    let (ours, theirs) = if program_reads {
        (write, read)
    } else {
        (read, write)
    };
    // SAFETY: an open handle.
    succeeded(unsafe { SetHandleInformation(ours.as_raw_handle(), HANDLE_FLAG_INHERIT, 0) })?;
    Ok((ours.into(), theirs))
}

/// Runs `program` as `user`, who must be logged in, with `input` on its
/// standard input, and returns what it writes to its standard output. Fails
/// with `NotFound` when the user is not logged in.
pub fn run_as(user: &str, program: &Path, args: &[&str], input: &[u8]) -> io::Result<Vec<u8>> {
    let token = user::sessions()
        .into_iter()
        .filter_map(|session| session_token(session).ok())
        .find(|token| token.user().is_ok_and(|u| u == user))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "the user is not logged in"))?;
    let path = path_text(program)?;
    let text = program
        .to_str()
        .ok_or_else(|| io::Error::other("the program's path is not Unicode"))?;
    let mut command = wide(&command_line(
        std::iter::once(text).chain(args.iter().copied()),
    ))?;
    let mut desktop = wide("winsta0\\default")?;
    let (mut to, stdin) = pipe(true)?;
    let (mut from, stdout) = pipe(false)?;

    // Only these two handles are inherited, not every inheritable one.
    let handles = [stdin.as_raw_handle(), stdout.as_raw_handle()];
    let mut size = 0;
    // SAFETY: asks for the size only.
    unsafe { InitializeProcThreadAttributeList(ptr::null_mut(), 1, 0, &mut size) };
    let mut list = vec![0u64; size.div_ceil(8)];
    let attributes = list.as_mut_ptr().cast();
    // SAFETY: a buffer of the size asked for, which outlives the call that
    // starts the process, as `handles` does. The list needs no other cleanup
    // than its memory's.
    unsafe {
        succeeded(InitializeProcThreadAttributeList(
            attributes, 1, 0, &mut size,
        ))?;
        succeeded(UpdateProcThreadAttribute(
            attributes,
            0,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
            handles.as_ptr().cast(),
            size_of_val(&handles),
            ptr::null_mut(),
            ptr::null(),
        ))?;
    }
    let startup = STARTUPINFOEXW {
        StartupInfo: STARTUPINFOW {
            cb: size_of::<STARTUPINFOEXW>() as u32,
            lpDesktop: desktop.as_mut_ptr(),
            dwFlags: STARTF_USESTDHANDLES,
            hStdInput: handles[0],
            hStdOutput: handles[1],
            hStdError: INVALID_HANDLE_VALUE,
            ..Default::default()
        },
        lpAttributeList: attributes,
    };
    let mut environment = ptr::null_mut();
    // SAFETY: a place for the result and an open token.
    succeeded(unsafe {
        CreateEnvironmentBlock(&mut environment, token.as_handle().as_raw_handle(), 0)
    })?;
    let mut process = PROCESS_INFORMATION::default();
    // SAFETY: NUL-terminated strings, the user's environment and the
    // structures above, all alive through the call.
    let started = succeeded(unsafe {
        CreateProcessAsUserW(
            token.as_handle().as_raw_handle(),
            path.as_ptr(),
            command.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            1,
            CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT,
            environment,
            ptr::null(),
            &startup.StartupInfo,
            &mut process,
        )
    });
    // SAFETY: made by the call above, not used after this.
    unsafe { DestroyEnvironmentBlock(environment) };
    started?;
    // SAFETY: both just opened, owned by nobody else.
    let (process, _thread) = unsafe {
        (
            OwnedHandle::from_raw_handle(process.hProcess),
            OwnedHandle::from_raw_handle(process.hThread),
        )
    };
    // The program's ends: reading ends when it exits.
    drop((stdin, stdout));

    let input = input.to_vec();
    let writer = thread::spawn(move || to.write_all(&input));
    let reader = thread::spawn(move || {
        let mut output = Vec::new();
        from.read_to_end(&mut output).map(|_| output)
    });
    if Waiter::new()?
        .wait(&[process.as_handle()], Some(LIMIT))?
        .is_none()
    {
        // SAFETY: a process this function started.
        unsafe { TerminateProcess(process.as_raw_handle(), 1) };
        return Err(io::ErrorKind::TimedOut.into());
    }
    let _ = writer.join();
    let output = reader
        .join()
        .unwrap_or_else(|_| Err(io::Error::other("reading the output failed")))?;
    let mut code = 0;
    // SAFETY: a process that exited and a place for the result.
    succeeded(unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut code) })?;
    if code != 0 {
        let said = String::from_utf8_lossy(&output);
        return Err(io::Error::other(format!(
            "the user's helper failed ({code}): {}",
            said.trim()
        )));
    }
    Ok(output)
}

/// Waits until someone logs in or out, or a session is connected to a
/// screen or leaves it.
pub fn wait_for_change() -> io::Result<()> {
    let mut what = 0;
    let events = WTS_EVENT_LOGON | WTS_EVENT_LOGOFF | WTS_EVENT_CONNECT | WTS_EVENT_DISCONNECT;
    // SAFETY: a place for the result.
    succeeded(unsafe { WTSWaitSystemEvent(WTS_CURRENT_SERVER_HANDLE, events, &mut what) })
}

/// Whether this process may act for users who are logged in: it is the
/// system's.
pub fn is_system() -> bool {
    user::current().is_ok_and(|user| user == user::SYSTEM)
}

/// Start a worker that can outlive the service. In particular it must not
/// retain the write end of the supervised kernel's log pipe.
pub fn start_worker(exe: &Path, flag: &str, dir: &Path) -> io::Result<()> {
    use windows_sys::Win32::System::Threading::CreateProcessW;
    let program = path_text(exe)?;
    let cwd = path_text(dir)?;
    let mut command = wide(&command_line([
        exe.to_str().ok_or(io::ErrorKind::InvalidInput)?,
        flag,
    ]))?;
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut process = PROCESS_INFORMATION::default();
    // SAFETY: all strings are terminated, the command line is mutable,
    // and the child inherits no handles.
    succeeded(unsafe {
        CreateProcessW(
            program.as_ptr(),
            command.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            0,
            CREATE_NO_WINDOW,
            ptr::null(),
            cwd.as_ptr(),
            &startup,
            &mut process,
        )
    })?;
    // SAFETY: these handles were returned by CreateProcessW.
    unsafe {
        drop(OwnedHandle::from_raw_handle(process.hProcess));
        drop(OwnedHandle::from_raw_handle(process.hThread));
    }
    Ok(())
}

/// The login session in which a particular installed application was running.
/// Keep the token, since the session number could be reused after logout.
#[derive(Debug)]
pub struct Application {
    token: Token,
    path: std::path::PathBuf,
}

/// Stop only processes running the specified installed image. Reopen each
/// session once, including after a rollback.
pub fn close_application(path: &Path) -> io::Result<Vec<Application>> {
    use windows_sys::Win32::System::RemoteDesktop::{
        WTS_PROCESS_INFOW, WTSEnumerateProcessesW, WTSFreeMemory,
    };
    let mut entries: *mut WTS_PROCESS_INFOW = ptr::null_mut();
    let mut count = 0;
    // SAFETY: valid output pointers, version 1 returns WTS_PROCESS_INFOW.
    succeeded(unsafe {
        WTSEnumerateProcessesW(WTS_CURRENT_SERVER_HANDLE, 0, 1, &mut entries, &mut count)
    })?;
    if entries.is_null() {
        return Ok(vec![]);
    }
    // SAFETY: the array is valid for count entries until WTSFreeMemory.
    let ids: Vec<_> = unsafe { std::slice::from_raw_parts(entries, count as usize) }
        .iter()
        .filter(|p| {
            p.SessionId != 0 && !p.pProcessName.is_null() &&
            // SAFETY: the name is a NUL-terminated string in the WTS allocation.
            unsafe {crate::net::wide_string(p.pProcessName)}.eq_ignore_ascii_case("RivuletApp.exe")
        })
        .map(|p| (p.ProcessId, p.SessionId))
        .collect();
    // SAFETY: released once after copying all IDs.
    unsafe { WTSFreeMemory(entries.cast()) };
    let image = crate::fs::path_id(path)?;
    let mut sessions = std::collections::BTreeMap::new();
    for (pid, session) in ids {
        let Ok(process) = crate::process::Process::open_to_end(pid) else {
            continue;
        };
        if process
            .path()
            .and_then(|p| crate::fs::path_id(&p))
            .is_ok_and(|id| id == image)
        {
            let token = session_token(session)?;
            process.end(LIMIT)?;
            sessions.insert(
                session,
                Application {
                    token,
                    path: path.to_owned(),
                },
            );
        }
    }
    Ok(sessions.into_values().collect())
}

impl Application {
    /// Start the same program as the same interactive user, never as SYSTEM.
    pub fn reopen(self) -> io::Result<()> {
        let program = path_text(&self.path)?;
        let mut command = wide(&command_line([self
            .path
            .to_str()
            .ok_or_else(|| io::Error::other("invalid app path"))?]))?;
        let mut desktop = wide("winsta0\\default")?;
        let cwd = path_text(self.path.parent().unwrap())?;
        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            lpDesktop: desktop.as_mut_ptr(),
            ..Default::default()
        };
        let mut env = ptr::null_mut();
        let mut process = PROCESS_INFORMATION::default();
        let token = self.token.as_handle().as_raw_handle();
        // SAFETY: the logged-in user's token is open and the output is writable.
        succeeded(unsafe { CreateEnvironmentBlock(&mut env, token, 0) })?;
        // SAFETY: strings and environment stay valid through CreateProcessAsUserW.
        let result = succeeded(unsafe {
            CreateProcessAsUserW(
                token,
                program.as_ptr(),
                command.as_mut_ptr(),
                ptr::null(),
                ptr::null(),
                0,
                CREATE_UNICODE_ENVIRONMENT,
                env,
                cwd.as_ptr(),
                &startup,
                &mut process,
            )
        });
        // SAFETY: environment created once above.
        unsafe { DestroyEnvironmentBlock(env) };
        result?;
        // SAFETY: returned handles belong to this call.
        unsafe {
            drop(OwnedHandle::from_raw_handle(process.hProcess));
            drop(OwnedHandle::from_raw_handle(process.hThread));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_user_is_told_apart() {
        let result = run_as("S-1-5-7", Path::new(r"C:\x.exe"), &[], &[]);
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::NotFound);
    }
}
