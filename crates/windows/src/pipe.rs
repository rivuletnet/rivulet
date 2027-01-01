//! Files offered by a client of a local named pipe.
use crate::{
    process::Process,
    system::succeeded,
    user::{Token, pipe_client},
};
use std::{
    fs::File,
    io,
    os::windows::{
        fs::MetadataExt,
        io::{AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle},
    },
    ptr,
};
use windows_sys::{
    Wdk::{
        Foundation::{NtQueryObject, ObjectBasicInformation},
        Storage::FileSystem::{
            FILE_MODE_INFORMATION, FILE_PIPE_CONNECTED_STATE, FILE_PIPE_LOCAL_INFORMATION,
            FILE_SYNCHRONOUS_IO_ALERT, FILE_SYNCHRONOUS_IO_NONALERT, FileModeInformation,
            FilePipeLocalInformation, NtQueryInformationFile,
        },
    },
    Win32::{
        Foundation::{
            CompareObjectHandles, DUPLICATE_SAME_ACCESS, DuplicateHandle, LocalFree,
            RtlNtStatusToDosError,
        },
        Security::{
            AccessCheck,
            Authorization::{GetSecurityInfo, SE_KERNEL_OBJECT},
            DACL_SECURITY_INFORMATION, GENERIC_MAPPING, GROUP_SECURITY_INFORMATION,
            LABEL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PRIVILEGE_SET, RevertToSelf,
            TOKEN_QUERY,
        },
        Storage::FileSystem::{
            FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_READ_DATA, FILE_TYPE_DISK,
            FILE_WRITE_DATA, GetFileType, READ_CONTROL,
        },
        System::{
            IO::IO_STATUS_BLOCK,
            Pipes::ImpersonateNamedPipeClient,
            Threading::{
                GetCurrentProcess, GetCurrentThread, OpenThreadToken, PROCESS_ALL_ACCESS,
                PROCESS_DUP_HANDLE, PROCESS_SYNCHRONIZE, WaitForSingleObject,
            },
            WindowsProgramming::PUBLIC_OBJECT_BASIC_INFORMATION,
        },
    },
};

/// Which way a file will carry bytes.
#[derive(Clone, Copy, Debug)]
pub enum FileAccess {
    /// Read the contents.
    Read,
    /// Write the contents, even of an empty file.
    Write,
}

impl FileAccess {
    /// Checks the rights actually granted to this handle, even if reduced
    /// by duplication. The file's attributes and ACL cannot tell us that.
    pub fn allows(self, file: &File) -> io::Result<bool> {
        let mut info = PUBLIC_OBJECT_BASIC_INFORMATION::default();
        // SAFETY: a live handle and an aligned output of the requested class.
        let status = unsafe {
            NtQueryObject(
                file.as_raw_handle(),
                ObjectBasicInformation,
                (&raw mut info).cast(),
                size_of_val(&info) as u32,
                ptr::null_mut(),
            )
        };
        check_status(status)?;
        let required = match self {
            Self::Read => FILE_READ_DATA,
            Self::Write => FILE_WRITE_DATA,
        };
        Ok(info.GrantedAccess & required != 0)
    }
}

fn check_status(status: i32) -> io::Result<()> {
    if status == 0 {
        return Ok(());
    }
    // SAFETY: converts a status code without accessing memory.
    Err(io::Error::from_raw_os_error(
        unsafe { RtlNtStatusToDosError(status) } as i32,
    ))
}

/// Pins the process at connection time, before splitting the pipe for I/O.
/// Its PID alone is neither a credential nor a lasting process identity.
#[derive(Debug)]
pub struct PipeClient {
    pipe: OwnedHandle,
    process: OwnedHandle,
    pid: u32,
}

impl PipeClient {
    /// For the server end of a pipe that rejects remote clients. No right
    /// to duplicate handles is requested until a file is actually needed.
    pub fn identify(pipe: BorrowedHandle<'_>) -> io::Result<Self> {
        let pid = pipe_client(pipe)?;
        let process = Process::open_for(pid, READ_CONTROL)?;
        Ok(Self {
            pipe: pipe.try_clone_to_owned()?,
            process: process.into(),
            pid,
        })
    }

    /// Copies one handle from the client after reading its request.
    /// No path is opened and the client retains its original handle.
    pub fn file(&self, handle: u64, access: FileAccess) -> io::Result<File> {
        // Reject pseudo handles and aliases from truncating a larger integer.
        if handle == 0 || handle > i32::MAX as u64 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.check_connected()?;
        let caller = client_token(self.pipe.as_handle())?;
        let process = self.process.as_raw_handle();
        let owner = Token::query(self.process.as_handle())?;
        if pipe_client(self.pipe.as_handle())? != self.pid
            || caller.logon()? != owner.logon()?
            || caller.user()? != owner.user()?
            || caller.integrity()? != owner.integrity()?
            || !may_duplicate(&caller, self.process.as_handle())?
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let source = OwnedHandle::from(Process::open_for(self.pid, PROCESS_DUP_HANDLE)?);
        // SAFETY: both are open process handles. Never follow a changed PID
        // or attempt to use a handle table that has gone away.
        if unsafe {
            CompareObjectHandles(process, source.as_raw_handle()) == 0
                || WaitForSingleObject(process, 0) != windows_sys::Win32::Foundation::WAIT_TIMEOUT
        } {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let mut copy = ptr::null_mut();
        // SAFETY: handle is an opaque number in the checked source process.
        // Windows validates it. The copy is non-inheritable, with no new rights.
        succeeded(unsafe {
            DuplicateHandle(
                source.as_raw_handle(),
                handle as _,
                GetCurrentProcess(),
                &mut copy,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            )
        })?;
        // SAFETY: the successful duplication returned a new handle we own.
        let copy = unsafe { OwnedHandle::from_raw_handle(copy) };
        // Cancellation can close the pipe and free the handle number while
        // we check access. Discard the copy before doing any I/O in that case.
        self.check_connected()?;
        // SAFETY: the handle is live; non-files and pipes are refused.
        if unsafe { GetFileType(copy.as_raw_handle()) } != FILE_TYPE_DISK
            || !synchronous(copy.as_handle())?
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let file = File::from(copy);
        let meta = file.metadata()?;
        if !meta.is_file()
            || meta.file_attributes() & (FILE_ATTRIBUTE_DEVICE | FILE_ATTRIBUTE_REPARSE_POINT) != 0
            || !access.allows(&file)?
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(file)
    }

    // The pipe retains the PID and identification token after its client
    // closes, even with no more bytes to read. Check the actual pipe state.
    fn check_connected(&self) -> io::Result<()> {
        let mut status = IO_STATUS_BLOCK::default();
        let mut info = FILE_PIPE_LOCAL_INFORMATION::default();
        // SAFETY: a live pipe and buffers for the status and local information.
        check_status(unsafe {
            NtQueryInformationFile(
                self.pipe.as_raw_handle(),
                &mut status,
                (&raw mut info).cast(),
                size_of_val(&info) as u32,
                FilePipeLocalInformation,
            )
        })?;
        if info.NamedPipeState != FILE_PIPE_CONNECTED_STATE {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        Ok(())
    }
}

fn synchronous(handle: BorrowedHandle<'_>) -> io::Result<bool> {
    let mut status = IO_STATUS_BLOCK::default();
    let mut mode = FILE_MODE_INFORMATION::default();
    // SAFETY: open file and buffers for the status and file mode.
    check_status(unsafe {
        NtQueryInformationFile(
            handle.as_raw_handle(),
            &mut status,
            (&raw mut mode).cast(),
            size_of_val(&mode) as u32,
            FileModeInformation,
        )
    })?;
    Ok(mode.Mode & (FILE_SYNCHRONOUS_IO_ALERT | FILE_SYNCHRONOUS_IO_NONALERT) != 0)
}

fn client_token(pipe: BorrowedHandle<'_>) -> io::Result<Token> {
    let mut token = ptr::null_mut();
    // SAFETY: only obtain the identification token of the last pipe read.
    // No await, early exit or unwinding between impersonation and reversion.
    unsafe {
        succeeded(ImpersonateNamedPipeClient(pipe.as_raw_handle()))?;
        let opened = succeeded(OpenThreadToken(
            GetCurrentThread(),
            TOKEN_QUERY,
            1,
            &mut token,
        ));
        if RevertToSelf() == 0 {
            std::process::abort();
        }
        opened?;
        Ok(Token::from(OwnedHandle::from_raw_handle(token)))
    }
}

// A service's own OpenProcess rights say nothing about the pipe client's.
// Check the process security descriptor with that client's identification
// token, including the mandatory label, before asking for PROCESS_DUP_HANDLE.
fn may_duplicate(caller: &Token, process: BorrowedHandle<'_>) -> io::Result<bool> {
    let mut descriptor = ptr::null_mut();
    // SAFETY: a live process handle and an output for the entire descriptor.
    crate::net::check(unsafe {
        GetSecurityInfo(
            process.as_raw_handle(),
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION
                | GROUP_SECURITY_INFORMATION
                | DACL_SECURITY_INFORMATION
                | LABEL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            &mut descriptor,
        )
    })?;
    // Only PROCESS_DUP_HANDLE is requested. It belongs to generic write and all.
    let mapping = GENERIC_MAPPING {
        GenericRead: READ_CONTROL,
        GenericWrite: READ_CONTROL | PROCESS_DUP_HANDLE,
        GenericExecute: READ_CONTROL | PROCESS_SYNCHRONIZE,
        GenericAll: PROCESS_ALL_ACCESS,
    };
    let mut privileges = PRIVILEGE_SET::default();
    let mut len = size_of_val(&privileges) as u32;
    let (mut granted, mut allowed) = (0, 0);
    // SAFETY: the token and descriptor outlive the check. All outputs are
    // writable for their indicated sizes. Free the descriptor even on failure.
    unsafe {
        let result = succeeded(AccessCheck(
            descriptor,
            caller.as_handle().as_raw_handle(),
            PROCESS_DUP_HANDLE,
            &mapping,
            &mut privileges,
            &mut len,
            &mut granted,
            &mut allowed,
        ));
        LocalFree(descriptor);
        result?;
    }
    Ok(allowed != 0 && granted & PROCESS_DUP_HANDLE != 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{event::Event, fs::Descriptor};
    use windows_sys::Win32::Security::{DuplicateToken, SecurityIdentification};

    #[test]
    fn a_duplicate_can_have_less_access_than_the_open_file() -> io::Result<()> {
        use windows_sys::Win32::Storage::FileSystem::FILE_READ_ATTRIBUTES;
        let file = File::open(std::env::current_exe()?)?;
        let mut copy = ptr::null_mut();
        // SAFETY: duplicate our own test file with only metadata access.
        let attributes = unsafe {
            let me = GetCurrentProcess();
            succeeded(DuplicateHandle(
                me,
                file.as_raw_handle(),
                me,
                &mut copy,
                FILE_READ_ATTRIBUTES,
                0,
                0,
            ))?;
            File::from_raw_handle(copy)
        };
        assert!(FileAccess::Read.allows(&file)?);
        assert!(!FileAccess::Read.allows(&attributes)?);
        assert!(!FileAccess::Write.allows(&attributes)?);
        Ok(())
    }

    #[test]
    fn identification_must_grant_the_duplicate_right() -> io::Result<()> {
        let me = Token::current()?;
        let mut handle = ptr::null_mut();
        // SAFETY: an open primary token and an output for its owned copy.
        let caller = unsafe {
            succeeded(DuplicateToken(
                me.as_handle().as_raw_handle(),
                SecurityIdentification,
                &mut handle,
            ))?;
            Token::from(OwnedHandle::from_raw_handle(handle))
        };
        let process = OwnedHandle::from(Process::open_for(std::process::id(), READ_CONTROL)?);
        assert!(may_duplicate(&caller, process.as_handle())?);

        // Unlike an unnamed event, a named event has a security descriptor.
        // Exercise denial without changing a running process's permissions.
        let private = Event::named(&format!(
            r"Local\rivulet-test-duplicate-{}-{}",
            std::process::id(),
            Process::current()?.started()?,
        ))?;
        Descriptor::parse("D:P(D;;GA;;;WD)")?.apply_to(private.as_handle())?;
        assert!(!may_duplicate(&caller, private.as_handle())?);
        Ok(())
    }
}
