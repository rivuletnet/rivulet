//! Users: this process's, another process's, the one at the screen, and
//! accounts by name. A user is named by the text form of its security
//! identifier.
use crate::{
    fs::sid_text,
    net::{wide, wide_string},
    system::succeeded as check,
};
use std::{
    io,
    os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle},
    ptr,
};
use windows_sys::Win32::{
    Foundation::{ERROR_NONE_MAPPED, HANDLE, LocalFree},
    Security::{
        Authorization::ConvertStringSidToSidW, CheckTokenMembership, CreateWellKnownSid,
        DuplicateToken, GetTokenInformation, LookupAccountNameW, LookupAccountSidW,
        SID_AND_ATTRIBUTES, SecurityIdentification, TOKEN_DUPLICATE, TOKEN_ELEVATION,
        TOKEN_INFORMATION_CLASS, TOKEN_QUERY, TOKEN_STATISTICS, TokenElevation,
        TokenIntegrityLevel, TokenStatistics, TokenUser, WinBuiltinAdministratorsSid,
    },
    System::{
        Pipes::GetNamedPipeClientProcessId,
        RemoteDesktop::{
            WTS_CONNECTSTATE_CLASS, WTS_CURRENT_SERVER_HANDLE, WTS_INFO_CLASS, WTS_SESSION_INFOW,
            WTSActive, WTSDomainName, WTSEnumerateSessionsW, WTSFreeMemory,
            WTSGetActiveConsoleSessionId, WTSQuerySessionInformationW, WTSUserName,
        },
        Threading::{
            GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
        },
    },
};

/// `NT AUTHORITY\SYSTEM`, which services run as.
pub const SYSTEM: &str = "S-1-5-18";
/// The administrators' group, which owns what elevated processes create.
pub const ADMINISTRATORS: &str = "S-1-5-32-544";

/// What a process may do, and as whom.
#[derive(Debug)]
pub struct Token(OwnedHandle);

impl From<OwnedHandle> for Token {
    /// An open access token.
    fn from(token: OwnedHandle) -> Self {
        Self(token)
    }
}
impl AsHandle for Token {
    fn as_handle(&self) -> BorrowedHandle<'_> {
        self.0.as_handle()
    }
}

impl Token {
    /// This process's.
    pub fn current() -> io::Result<Self> {
        // SAFETY: a pseudo handle that needs no closing.
        Self::open(unsafe { GetCurrentProcess() })
    }
    /// The process `pid`'s, if this one may look at it.
    pub fn of_process(pid: u32) -> io::Result<Self> {
        // SAFETY: the result is checked.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: just opened, owned by nobody else.
        let process = unsafe { OwnedHandle::from_raw_handle(process) };
        Self::open(process.as_raw_handle())
    }
    fn open(process: HANDLE) -> io::Result<Self> {
        Self::open_with(process, TOKEN_QUERY | TOKEN_DUPLICATE)
    }
    pub(crate) fn query(process: BorrowedHandle<'_>) -> io::Result<Self> {
        Self::open_with(process.as_raw_handle(), TOKEN_QUERY)
    }
    fn open_with(process: HANDLE, access: u32) -> io::Result<Self> {
        let mut token = ptr::null_mut();
        // SAFETY: an open process and a place for the result.
        check(unsafe { OpenProcessToken(process, access, &mut token) })?;
        // SAFETY: just opened, owned by nobody else.
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(token) }))
    }
    /// The user.
    pub fn user(&self) -> io::Result<String> {
        self.sid(TokenUser)
    }
    pub(crate) fn integrity(&self) -> io::Result<String> {
        self.sid(TokenIntegrityLevel)
    }
    pub(crate) fn logon(&self) -> io::Result<(i32, u32)> {
        let mut stats = TOKEN_STATISTICS::default();
        let mut length = 0;
        // SAFETY: the output is aligned and large enough for TOKEN_STATISTICS.
        check(unsafe {
            GetTokenInformation(
                self.0.as_raw_handle(),
                TokenStatistics,
                (&raw mut stats).cast(),
                size_of_val(&stats) as u32,
                &mut length,
            )
        })?;
        let id = stats.AuthenticationId;
        Ok((id.HighPart, id.LowPart))
    }
    fn sid(&self, class: TOKEN_INFORMATION_CLASS) -> io::Result<String> {
        // A structure followed by a SID of at most 68 bytes.
        let mut buffer = [0u64; 32];
        let mut length = 0;
        // SAFETY: the buffer is writable for its length and aligned.
        check(unsafe {
            GetTokenInformation(
                self.0.as_raw_handle(),
                class,
                buffer.as_mut_ptr().cast(),
                size_of_val(&buffer) as u32,
                &mut length,
            )
        })?;
        // SAFETY: TOKEN_USER and TOKEN_MANDATORY_LABEL both start with a SID_AND_ATTRIBUTES.
        let entry = unsafe { &*buffer.as_ptr().cast::<SID_AND_ATTRIBUTES>() };
        sid_text(entry.Sid)
    }
    /// Whether it runs elevated, or as a service.
    pub fn is_elevated(&self) -> io::Result<bool> {
        let mut elevation = TOKEN_ELEVATION::default();
        let mut length = 0;
        // SAFETY: the structure is writable for its size.
        check(unsafe {
            GetTokenInformation(
                self.0.as_raw_handle(),
                TokenElevation,
                (&raw mut elevation).cast(),
                size_of::<TOKEN_ELEVATION>() as u32,
                &mut length,
            )
        })?;
        Ok(elevation.TokenIsElevated != 0)
    }
    /// Whether it has an administrator's rights now: a member of the group,
    /// and elevated where the system asks for that.
    pub fn is_administrator(&self) -> io::Result<bool> {
        let mut sid = [0u64; 9];
        let mut length = size_of_val(&sid) as u32;
        let mut copy = ptr::null_mut();
        let mut member = 0;
        // SAFETY: the buffer is large enough for any SID; the membership
        // check needs an impersonation token, closed below.
        unsafe {
            check(CreateWellKnownSid(
                WinBuiltinAdministratorsSid,
                ptr::null_mut(),
                sid.as_mut_ptr().cast(),
                &mut length,
            ))?;
            check(DuplicateToken(
                self.0.as_raw_handle(),
                SecurityIdentification,
                &mut copy,
            ))?;
            let copy = OwnedHandle::from_raw_handle(copy);
            check(CheckTokenMembership(
                copy.as_raw_handle(),
                sid.as_mut_ptr().cast(),
                &mut member,
            ))?;
        }
        Ok(member != 0)
    }
}

/// The user this process runs as.
pub fn current() -> io::Result<String> {
    Token::current()?.user()
}

/// Whether this process may change the system: it runs elevated, or as a
/// service.
pub fn is_elevated() -> bool {
    Token::current().is_ok_and(|t| t.is_elevated().unwrap_or(false))
}

/// The process at the other end of a named pipe's server handle.
pub fn pipe_client(pipe: BorrowedHandle<'_>) -> io::Result<u32> {
    let mut pid = 0;
    // SAFETY: an open pipe and a place for the result.
    check(unsafe { GetNamedPipeClientProcessId(pipe.as_handle().as_raw_handle(), &mut pid) })?;
    Ok(pid)
}

/// The account called `name`, as `user`, `computer\user` or `domain\user`.
pub fn lookup(name: &str) -> io::Result<String> {
    let text = wide(name)?;
    let mut sid = [0u64; 9];
    let mut sid_length = size_of_val(&sid) as u32;
    let mut domain = [0u16; 256];
    let mut domain_length = domain.len() as u32;
    let mut kind = 0;
    // SAFETY: a NUL-terminated name and buffers of the sizes given.
    let ok = unsafe {
        LookupAccountNameW(
            ptr::null(),
            text.as_ptr(),
            sid.as_mut_ptr().cast(),
            &mut sid_length,
            domain.as_mut_ptr(),
            &mut domain_length,
            &mut kind,
        )
    };
    if ok == 0 {
        let error = io::Error::last_os_error();
        return Err(if error.raw_os_error() == Some(ERROR_NONE_MAPPED as i32) {
            io::Error::new(io::ErrorKind::NotFound, format!("no such user '{name}'"))
        } else {
            error
        });
    }
    sid_text(sid.as_mut_ptr().cast())
}

/// The account name of a user.
pub fn name(user: &str) -> Option<String> {
    let mut sid = ptr::null_mut();
    // SAFETY: a NUL-terminated string and a place for the result.
    let ok = unsafe { ConvertStringSidToSidW(wide(user).ok()?.as_ptr(), &mut sid) };
    if ok == 0 {
        return None;
    }
    let mut name = [0u16; 257];
    let mut name_length = name.len() as u32;
    let mut domain = [0u16; 256];
    let mut domain_length = domain.len() as u32;
    let mut kind = 0;
    // SAFETY: a valid identifier and buffers of the sizes given.
    let ok = unsafe {
        LookupAccountSidW(
            ptr::null(),
            sid,
            name.as_mut_ptr(),
            &mut name_length,
            domain.as_mut_ptr(),
            &mut domain_length,
            &mut kind,
        )
    };
    // SAFETY: allocated by the conversion above, and not used after this.
    unsafe { LocalFree(sid) };
    (ok != 0).then(|| String::from_utf16_lossy(&name[..name_length as usize]))
}

/// The session someone is using: the one at the computer's own screen, or
/// a remote desktop's when nobody is logged in there.
pub fn active_session() -> Option<u32> {
    // SAFETY: no arguments; all ones when there is no such session.
    let console = unsafe { WTSGetActiveConsoleSessionId() };
    if console != u32::MAX && session_user_name(console).is_some() {
        return Some(console);
    }
    list_sessions()
        .into_iter()
        .find(|(id, state)| *state == WTSActive && session_user_name(*id).is_some())
        .map(|(id, _)| id)
}

/// Every session, also those nobody uses now.
pub fn sessions() -> Vec<u32> {
    list_sessions().into_iter().map(|(id, _)| id).collect()
}

fn list_sessions() -> Vec<(u32, WTS_CONNECTSTATE_CLASS)> {
    let mut list: *mut WTS_SESSION_INFOW = ptr::null_mut();
    let mut count = 0;
    // SAFETY: places for the results, freed below.
    if unsafe { WTSEnumerateSessionsW(WTS_CURRENT_SERVER_HANDLE, 0, 1, &mut list, &mut count) } == 0
    {
        return Vec::new();
    }
    // SAFETY: the call returned `count` entries.
    let sessions = unsafe { std::slice::from_raw_parts(list, count as usize) }
        .iter()
        .map(|s| (s.SessionId, s.State))
        .collect();
    // SAFETY: allocated by the call above, freed once.
    unsafe { WTSFreeMemory(list.cast()) };
    sessions
}

/// The user of [`active_session`].
pub fn active() -> Option<String> {
    lookup(&session_user_name(active_session()?)?).ok()
}

/// `domain\user` logged in to a session.
fn session_user_name(session: u32) -> Option<String> {
    let user = session_text(session, WTSUserName).filter(|u| !u.is_empty())?;
    let domain = session_text(session, WTSDomainName).unwrap_or_default();
    Some(if domain.is_empty() {
        user
    } else {
        format!("{domain}\\{user}")
    })
}

fn session_text(session: u32, what: WTS_INFO_CLASS) -> Option<String> {
    let mut text = ptr::null_mut();
    let mut length = 0;
    // SAFETY: places for the results; the text is NUL-terminated and freed
    // once.
    unsafe {
        if WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            session,
            what,
            &mut text,
            &mut length,
        ) == 0
        {
            return None;
        }
        let string = wide_string(text);
        WTSFreeMemory(text.cast());
        Some(string)
    }
}

/// Verifies the process which created a local named pipe before sending data.
pub fn check_server(pipe: BorrowedHandle<'_>, expected: u32) -> io::Result<()> {
    use windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId;
    let mut pid = 0;
    // SAFETY: an open pipe and a place for the result.
    check(unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid) })?;
    if pid != expected || Token::of_process(pid)?.user()? != SYSTEM {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_the_users() {
        let me = current().unwrap();
        assert!(me.starts_with("S-1-"));
        assert_eq!(
            Token::of_process(std::process::id())
                .unwrap()
                .user()
                .unwrap(),
            me
        );
        assert_eq!(lookup("NT AUTHORITY\\SYSTEM").unwrap(), SYSTEM);
        assert_eq!(lookup(&name(&me).unwrap()).unwrap(), me);
        assert_eq!(
            lookup("rivulet-no-such-user").unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        let token = Token::current().unwrap();
        // Everyone who is elevated in the tests is an administrator.
        assert_eq!(
            token.is_elevated().unwrap(),
            token.is_administrator().unwrap()
        );
        let _ = active();
    }
}
