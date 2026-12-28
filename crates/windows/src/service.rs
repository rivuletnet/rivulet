//! Services: being one, and installing, starting and stopping them.
use crate::{
    net::{wide, wide_string},
    process::Process,
    system::succeeded,
};
use std::{
    io, ptr,
    sync::{Mutex, OnceLock, PoisonError, mpsc},
    thread,
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::{
            ERROR_FAILED_SERVICE_CONTROLLER_CONNECT, ERROR_SERVICE_ALREADY_RUNNING,
            ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SERVICE_EXISTS, ERROR_SERVICE_MARKED_FOR_DELETE,
            ERROR_SERVICE_NOT_ACTIVE, ERROR_SERVICE_SPECIFIC_ERROR, NO_ERROR,
        },
        Storage::FileSystem::DELETE,
        System::Services::{
            ChangeServiceConfig2W, ChangeServiceConfigW, CloseServiceHandle, ControlService,
            CreateServiceW, DeleteService, OpenSCManagerW, OpenServiceW, QUERY_SERVICE_CONFIGW,
            QueryServiceConfigW, QueryServiceStatusEx, RegisterServiceCtrlHandlerExW, SC_ACTION,
            SC_ACTION_RESTART, SC_HANDLE, SC_MANAGER_CONNECT, SC_MANAGER_CREATE_SERVICE,
            SC_STATUS_PROCESS_INFO, SERVICE_ACCEPT_PARAMCHANGE, SERVICE_ACCEPT_PRESHUTDOWN,
            SERVICE_ACCEPT_STOP, SERVICE_AUTO_START, SERVICE_CHANGE_CONFIG,
            SERVICE_CONFIG_DESCRIPTION, SERVICE_CONFIG_FAILURE_ACTIONS,
            SERVICE_CONFIG_FAILURE_ACTIONS_FLAG, SERVICE_CONFIG_PRESHUTDOWN_INFO,
            SERVICE_CONTROL_PARAMCHANGE, SERVICE_CONTROL_PRESHUTDOWN, SERVICE_CONTROL_STOP,
            SERVICE_DESCRIPTIONW, SERVICE_ERROR_NORMAL, SERVICE_FAILURE_ACTIONS_FLAG,
            SERVICE_FAILURE_ACTIONSW, SERVICE_PRESHUTDOWN_INFO, SERVICE_QUERY_CONFIG,
            SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START, SERVICE_START_PENDING,
            SERVICE_STATUS, SERVICE_STATUS_HANDLE, SERVICE_STATUS_PROCESS, SERVICE_STOP,
            SERVICE_STOP_PENDING, SERVICE_STOPPED, SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS,
            SetServiceStatus, StartServiceCtrlDispatcherW, StartServiceW,
        },
    },
    core::PWSTR,
};

/// What the service manager asks of a running service.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Control {
    /// To stop, also because the system shuts down.
    Stop,
    /// To read its configuration again.
    Reload,
}

/// This process as a service.
struct Own {
    handle: SERVICE_STATUS_HANDLE,
    state: Mutex<u32>,
    control: fn(Control),
}
// SAFETY: the handle is a number for calls any thread may make.
unsafe impl Send for Own {}
// SAFETY: as above; the state has its own lock.
unsafe impl Sync for Own {}

static OWN: OnceLock<Own> = OnceLock::new();
type Registered = io::Result<()>;
/// For `service_main`: who gets the requests, and who waits for the result.
struct Start(fn(Control), mpsc::Sender<Registered>);
static START: Mutex<Option<Start>> = Mutex::new(None);

/// How long starting and stopping may take before the service manager
/// thinks the service hangs, in milliseconds.
const PATIENCE: u32 = 30_000;

impl Own {
    fn report(&self, state: u32, failed: bool) {
        let mut current = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        // Stopping goes one way.
        if *current == SERVICE_STOPPED
            || (*current == SERVICE_STOP_PENDING && state != SERVICE_STOPPED)
        {
            return;
        }
        *current = state;
        let status = SERVICE_STATUS {
            dwServiceType: SERVICE_WIN32_OWN_PROCESS,
            dwCurrentState: state,
            dwControlsAccepted: if state == SERVICE_RUNNING {
                SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_PRESHUTDOWN | SERVICE_ACCEPT_PARAMCHANGE
            } else {
                0
            },
            dwWin32ExitCode: if failed {
                ERROR_SERVICE_SPECIFIC_ERROR
            } else {
                NO_ERROR
            },
            dwServiceSpecificExitCode: failed.into(),
            dwCheckPoint: 0,
            dwWaitHint: if matches!(state, SERVICE_START_PENDING | SERVICE_STOP_PENDING) {
                PATIENCE
            } else {
                0
            },
        };
        // SAFETY: the handle registered for this process and a whole status.
        unsafe { SetServiceStatus(self.handle, &status) };
    }
}

unsafe extern "system" fn handler(
    control: u32,
    _: u32,
    _: *mut core::ffi::c_void,
    _: *mut core::ffi::c_void,
) -> u32 {
    let Some(own) = OWN.get() else {
        return NO_ERROR;
    };
    match control {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_PRESHUTDOWN => {
            own.report(SERVICE_STOP_PENDING, false);
            (own.control)(Control::Stop);
        }
        SERVICE_CONTROL_PARAMCHANGE => (own.control)(Control::Reload),
        _ => {}
    }
    NO_ERROR
}

unsafe extern "system" fn service_main(_: u32, _: *mut PWSTR) {
    let start = START.lock().unwrap_or_else(PoisonError::into_inner).take();
    let Some(Start(control, registered)) = start else {
        return;
    };
    // The name does not matter for a process with one service.
    // SAFETY: an empty name and a handler that stays.
    let handle =
        unsafe { RegisterServiceCtrlHandlerExW([0u16].as_ptr(), Some(handler), ptr::null()) };
    let result = if handle.is_null() {
        Err(io::Error::last_os_error())
    } else {
        let own = OWN.get_or_init(|| Own {
            handle,
            state: Mutex::new(SERVICE_START_PENDING),
            control,
        });
        own.report(SERVICE_START_PENDING, false);
        Ok(())
    };
    let _ = registered.send(result);
    // The service goes on after this function, until it reports its end.
}

/// Tells the service manager, if it started this process, that the service
/// is starting; `control` gets its requests. Says whether it did.
pub fn connect(control: fn(Control)) -> io::Result<bool> {
    let (registered, result) = mpsc::channel();
    *START.lock().unwrap_or_else(PoisonError::into_inner) =
        Some(Start(control, registered.clone()));
    thread::Builder::new()
        .name("service".into())
        .spawn(move || {
            let mut name = [0u16];
            let table = [
                SERVICE_TABLE_ENTRYW {
                    lpServiceName: name.as_mut_ptr(),
                    lpServiceProc: Some(service_main),
                },
                SERVICE_TABLE_ENTRYW {
                    lpServiceName: ptr::null_mut(),
                    lpServiceProc: None,
                },
            ];
            // Returns once the service stopped.
            // SAFETY: a table that ends with an empty entry and lives
            // through the call.
            if let Err(e) = succeeded(unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) }) {
                let _ = registered.send(Err(e));
            }
        })?;
    match result.recv() {
        Ok(Ok(())) => Ok(true),
        Ok(Err(e)) if e.raw_os_error() == Some(ERROR_FAILED_SERVICE_CONTROLLER_CONNECT as i32) => {
            Ok(false)
        }
        Ok(Err(e)) => Err(e),
        Err(_) => Err(io::Error::other("the service manager went away")),
    }
}

/// Tells the service manager, if this process is a service, that it runs
/// and takes requests.
pub fn ready() {
    if let Some(own) = OWN.get() {
        own.report(SERVICE_RUNNING, false);
    }
}

/// Tells the service manager, if this process is a service, that it
/// stopped. After a failure the manager starts it again.
pub fn stopped(failed: bool) {
    if let Some(own) = OWN.get() {
        own.report(SERVICE_STOPPED, failed);
    }
}

struct Handle(SC_HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: a handle this value owns, closed once.
        unsafe { CloseServiceHandle(self.0) };
    }
}
fn handle(handle: SC_HANDLE) -> io::Result<Handle> {
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(Handle(handle))
}
fn is(error: &io::Error, code: u32) -> bool {
    error.raw_os_error() == Some(code as i32)
}

/// How a service is started and what the system shows about it.
#[derive(Clone, Debug)]
pub struct Definition<'a> {
    /// What it is called in the services list.
    pub display_name: &'a str,
    /// What it does.
    pub description: &'a str,
    /// The command line, see [`command_line`].
    pub command: &'a str,
    /// How long it may take to stop when the system shuts down.
    pub stop_timeout: Duration,
    /// When the manager starts it again after it ended by itself.
    pub restart_after: Duration,
}

/// What the manager says about a service.
#[derive(Clone, Debug)]
pub struct State {
    /// In a word, such as `running`.
    pub state: &'static str,
    /// Its process while it has one.
    pub pid: Option<u32>,
    /// Its command line.
    pub command: String,
}

/// A program and its arguments as one line, quoted so the program gets them
/// back unchanged.
pub fn command_line<'a>(words: impl IntoIterator<Item = &'a str>) -> String {
    let mut line = String::new();
    for word in words {
        if !line.is_empty() {
            line.push(' ');
        }
        line.push('"');
        let mut backslashes = 0;
        for c in word.chars() {
            match c {
                '\\' => backslashes += 1,
                // Backslashes count as such only before a quote.
                '"' => {
                    line.extend(std::iter::repeat_n('\\', backslashes + 1));
                    backslashes = 0;
                }
                _ => backslashes = 0,
            }
            line.push(c);
        }
        line.extend(std::iter::repeat_n('\\', backslashes));
        line.push('"');
    }
    line
}

/// The service manager, for one service.
#[derive(Debug)]
pub struct Manager<'a> {
    name: &'a str,
}

impl<'a> Manager<'a> {
    /// For the service `name`.
    pub fn new(name: &'a str) -> Self {
        Self { name }
    }

    fn connect(access: u32) -> io::Result<Handle> {
        // SAFETY: nulls stand for this computer and the usual database.
        handle(unsafe { OpenSCManagerW(ptr::null(), ptr::null(), access) })
    }

    /// The service, or `None` when there is none.
    fn open(&self, access: u32) -> io::Result<Option<Handle>> {
        let manager = Self::connect(SC_MANAGER_CONNECT)?;
        // SAFETY: an open manager and a NUL-terminated name.
        let service = handle(unsafe { OpenServiceW(manager.0, wide(self.name)?.as_ptr(), access) });
        match service {
            Ok(service) => Ok(Some(service)),
            Err(e) if is(&e, ERROR_SERVICE_DOES_NOT_EXIST) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Makes the service, or changes it: started with the system, as the
    /// system's user.
    pub fn install(&self, definition: &Definition<'_>) -> io::Result<()> {
        let command = wide(definition.command)?;
        let shown = wide(definition.display_name)?;
        let manager = Self::connect(SC_MANAGER_CREATE_SERVICE)?;
        let access = SERVICE_CHANGE_CONFIG | SERVICE_START;
        // SAFETY: an open manager and NUL-terminated strings; no account
        // stands for the system's.
        let created = handle(unsafe {
            CreateServiceW(
                manager.0,
                wide(self.name)?.as_ptr(),
                shown.as_ptr(),
                access,
                SERVICE_WIN32_OWN_PROCESS,
                SERVICE_AUTO_START,
                SERVICE_ERROR_NORMAL,
                command.as_ptr(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
            )
        });
        let service = match created {
            Ok(service) => service,
            Err(e) if is(&e, ERROR_SERVICE_EXISTS) => {
                let service = self.open(access)?.ok_or(e)?;
                // SAFETY: as above, with the account written out.
                succeeded(unsafe {
                    ChangeServiceConfigW(
                        service.0,
                        SERVICE_WIN32_OWN_PROCESS,
                        SERVICE_AUTO_START,
                        SERVICE_ERROR_NORMAL,
                        command.as_ptr(),
                        ptr::null(),
                        ptr::null_mut(),
                        ptr::null(),
                        wide("LocalSystem")?.as_ptr(),
                        ptr::null(),
                        shown.as_ptr(),
                    )
                })?;
                service
            }
            Err(e) => return Err(e),
        };
        let mut description = wide(definition.description)?;
        let description = SERVICE_DESCRIPTIONW {
            lpDescription: description.as_mut_ptr(),
        };
        let mut restart = [SC_ACTION {
            Type: SC_ACTION_RESTART,
            Delay: definition.restart_after.as_millis() as u32,
        }];
        // The last action goes for every later failure too.
        let actions = SERVICE_FAILURE_ACTIONSW {
            dwResetPeriod: 0,
            lpRebootMsg: ptr::null_mut(),
            lpCommand: ptr::null_mut(),
            cActions: 1,
            lpsaActions: restart.as_mut_ptr(),
        };
        // Also when it ends in order, with an error.
        let flag = SERVICE_FAILURE_ACTIONS_FLAG {
            fFailureActionsOnNonCrashFailures: 1,
        };
        let shutdown = SERVICE_PRESHUTDOWN_INFO {
            dwPreshutdownTimeout: definition.stop_timeout.as_millis() as u32,
        };
        let details: [(u32, *const core::ffi::c_void); 4] = [
            (SERVICE_CONFIG_DESCRIPTION, (&raw const description).cast()),
            (SERVICE_CONFIG_FAILURE_ACTIONS, (&raw const actions).cast()),
            (
                SERVICE_CONFIG_FAILURE_ACTIONS_FLAG,
                (&raw const flag).cast(),
            ),
            (
                SERVICE_CONFIG_PRESHUTDOWN_INFO,
                (&raw const shutdown).cast(),
            ),
        ];
        for (kind, detail) in details {
            // SAFETY: an open service and the structure this kind takes,
            // alive through the call.
            succeeded(unsafe { ChangeServiceConfig2W(service.0, kind, detail) })?;
        }
        Ok(())
    }

    /// Starts the service and waits until it runs.
    pub fn start(&self, limit: Duration) -> io::Result<()> {
        let service = self
            .open(SERVICE_START | SERVICE_QUERY_STATUS)?
            .ok_or(io::ErrorKind::NotFound)?;
        // SAFETY: an open service, started without arguments.
        match succeeded(unsafe { StartServiceW(service.0, 0, ptr::null()) }) {
            Err(e) if !is(&e, ERROR_SERVICE_ALREADY_RUNNING) => return Err(e),
            _ => {}
        }
        let until = Instant::now() + limit;
        loop {
            let status = status(&service)?;
            match status.dwCurrentState {
                SERVICE_RUNNING => return Ok(()),
                SERVICE_STOPPED => {
                    return Err(io::Error::other(
                        "the service stopped right after it started",
                    ));
                }
                _ if Instant::now() > until => return Err(io::ErrorKind::TimedOut.into()),
                _ => thread::sleep(Duration::from_millis(50)),
            }
        }
    }

    /// Stops the service and waits until its process is gone, so that its
    /// files can go too. One that does not run, or does not exist, is fine.
    pub fn stop(&self, limit: Duration) -> io::Result<()> {
        let Some(service) = self.open(SERVICE_STOP | SERVICE_QUERY_STATUS)? else {
            return Ok(());
        };
        let until = Instant::now() + limit;
        let mut process = None;
        loop {
            let status = status(&service)?;
            let state = status.dwCurrentState;
            if state == SERVICE_STOPPED {
                let left = until.saturating_duration_since(Instant::now());
                return process.map_or(Ok(()), |process: Process| process.wait(left));
            }
            if process.is_none() && status.dwProcessId != 0 {
                process = Process::open(status.dwProcessId).ok();
            }
            if state == SERVICE_RUNNING {
                let mut status = SERVICE_STATUS::default();
                // SAFETY: an open service and a place for its status.
                let asked = succeeded(unsafe {
                    ControlService(service.0, SERVICE_CONTROL_STOP, &mut status)
                });
                match asked {
                    Err(e) if is(&e, ERROR_SERVICE_NOT_ACTIVE) => return Ok(()),
                    Err(e) => return Err(e),
                    Ok(()) => {}
                }
            }
            if Instant::now() > until {
                return Err(io::ErrorKind::TimedOut.into());
            }
            thread::sleep(Duration::from_millis(50));
        }
    }

    /// Removes the service, which should have stopped. One that does not
    /// exist is fine.
    pub fn delete(&self) -> io::Result<()> {
        let Some(service) = self.open(DELETE)? else {
            return Ok(());
        };
        // SAFETY: an open service.
        match succeeded(unsafe { DeleteService(service.0) }) {
            Err(e) if !is(&e, ERROR_SERVICE_MARKED_FOR_DELETE) => Err(e),
            _ => Ok(()),
        }
    }

    /// What the manager knows; `None` when there is no such service.
    pub fn query(&self) -> io::Result<Option<State>> {
        let Some(service) = self.open(SERVICE_QUERY_STATUS | SERVICE_QUERY_CONFIG)? else {
            return Ok(None);
        };
        let status = status(&service)?;
        // At most 8 KiB, aligned for the structure.
        let mut buffer = [0u64; 1024];
        let mut needed = 0;
        // SAFETY: an open service and a writable buffer of the size given.
        succeeded(unsafe {
            QueryServiceConfigW(
                service.0,
                buffer.as_mut_ptr().cast(),
                size_of_val(&buffer) as u32,
                &mut needed,
            )
        })?;
        // SAFETY: on success the buffer starts with this structure, whose
        // strings are in the buffer.
        let command = unsafe {
            let config = &*buffer.as_ptr().cast::<QUERY_SERVICE_CONFIGW>();
            wide_string(config.lpBinaryPathName)
        };
        Ok(Some(State {
            state: match status.dwCurrentState {
                SERVICE_RUNNING => "running",
                SERVICE_START_PENDING => "starting",
                SERVICE_STOP_PENDING => "stopping",
                SERVICE_STOPPED => "stopped",
                _ => "paused",
            },
            pid: Some(status.dwProcessId).filter(|pid| *pid != 0),
            command,
        }))
    }
}

fn status(service: &Handle) -> io::Result<SERVICE_STATUS_PROCESS> {
    let mut status = SERVICE_STATUS_PROCESS::default();
    let mut needed = 0;
    // SAFETY: an open service and a writable structure of the size given.
    succeeded(unsafe {
        QueryServiceStatusEx(
            service.0,
            SC_STATUS_PROCESS_INFO,
            (&raw mut status).cast(),
            size_of::<SERVICE_STATUS_PROCESS>() as u32,
            &mut needed,
        )
    })?;
    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_like_the_system_parses() {
        assert_eq!(
            command_line([r"C:\Program Files\a.exe", "", r"C:\dir\", r#"a\"b"#]),
            r#""C:\Program Files\a.exe" "" "C:\dir\\" "a\\\"b""#
        );
    }

    #[test]
    fn a_missing_service_is_no_error() {
        let manager = Manager::new("rivulet-no-such-service");
        assert!(manager.query().unwrap().is_none());
        manager.stop(Duration::from_secs(1)).unwrap();
        manager.delete().unwrap();
        // One every Windows has.
        let state = Manager::new("EventLog").query().unwrap().unwrap();
        assert_eq!(state.state, "running");
        assert!(state.command.to_lowercase().contains("svchost"));
    }

    #[test]
    fn a_program_someone_started_is_no_service() {
        assert!(!connect(|_| {}).unwrap());
        ready();
        stopped(false);
    }
}
