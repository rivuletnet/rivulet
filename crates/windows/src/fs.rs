//! Files and directories only their owner may use.
//!
//! Unix restricts each file with its mode. On Windows a file takes over the
//! access list of its directory, so the directory is restricted once, with
//! [`create_private_dir`], and the mode given for a file is only the Unix
//! half of the same rule.
use crate::net::{check, wide, wide_string};
use std::{
    fs::{DirBuilder, File, OpenOptions},
    io,
    os::windows::io::{AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle, RawHandle},
    path::Path,
    ptr,
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_SEM_TIMEOUT, GENERIC_ALL, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE,
        LocalFree,
    },
    Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL,
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            GetNamedSecurityInfoW, GetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT,
            SE_KERNEL_OBJECT, SetNamedSecurityInfoW, SetSecurityInfo,
        },
        DACL_SECURITY_INFORMATION, GetAce, GetSecurityDescriptorControl, GetSecurityDescriptorDacl,
        GetSecurityDescriptorOwner, INHERIT_ONLY_ACE, OWNER_SECURITY_INFORMATION,
        PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SE_DACL_PROTECTED,
        SECURITY_ATTRIBUTES,
    },
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CreateDirectoryW, CreateFileW, DELETE, FILE_ADD_FILE,
        FILE_ADD_SUBDIRECTORY, FILE_BASIC_INFO, FILE_CREATE_PIPE_INSTANCE, FILE_DELETE_CHILD,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, FileBasicInfo, GetDiskFreeSpaceExW,
        GetFileInformationByHandle, GetFileInformationByHandleEx, MOVEFILE_DELAY_UNTIL_REBOOT,
        MOVEFILE_WRITE_THROUGH, MoveFileExW, OPEN_EXISTING, WRITE_DAC, WRITE_OWNER,
    },
    System::Pipes::WaitNamedPipeW,
};

/// Accepts the Unix mode of a file that is created, which has no meaning
/// here.
pub trait OpenOptionsExt {
    /// Does nothing; see the module documentation.
    fn mode(&mut self, mode: u32) -> &mut Self;
}
impl OpenOptionsExt for OpenOptions {
    fn mode(&mut self, _: u32) -> &mut Self {
        self
    }
}

/// Reading and writing a named pipe. The right to append to a file is the
/// one to create an instance of a pipe, and generic writing includes it. A
/// client may ask for generic writing all the same: the system does not
/// check that bit when one connects.
const PIPE_CLIENT: u32 = (FILE_GENERIC_READ | FILE_GENERIC_WRITE) & !FILE_CREATE_PIPE_INSTANCE;

/// Memory the system allocated with `LocalAlloc`.
struct Local(*mut core::ffi::c_void);
impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: allocated by the system for the caller to free, once.
        unsafe { LocalFree(self.0) };
    }
}

/// A security descriptor made from its text form.
pub struct Descriptor(Local);

impl std::fmt::Debug for Descriptor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Descriptor").finish_non_exhaustive()
    }
}

impl Descriptor {
    /// Parses a descriptor in the security descriptor definition language.
    pub fn parse(text: &str) -> io::Result<Self> {
        let text = wide(text)?;
        let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
        // SAFETY: a NUL-terminated string and a place for the result.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                text.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(Local(descriptor)))
    }
    /// Full access for the system, administrators and the current user, and
    /// nobody else. Files and directories created inside take it over.
    pub fn private() -> io::Result<Self> {
        Self::parse(&private_text()?)
    }
    /// For a named pipe: as [`Descriptor::private`], and `others` (security
    /// identifiers, or their two-letter abbreviations) may connect, but not
    /// add an instance of their own to take connections from.
    pub fn pipe(others: &[&str]) -> io::Result<Self> {
        let mut text = private_text()?;
        for sid in others {
            text.push_str(&format!("(A;;{PIPE_CLIENT:#x};;;{sid})"));
        }
        Self::parse(&text)
    }
    /// Attributes for creating an object with this descriptor. They borrow
    /// it: use them only while it lives.
    pub fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.0.0,
            bInheritHandle: 0,
        }
    }
    /// Replaces the access list of an open object other than a file, which
    /// must have been opened for that.
    pub fn apply_to(&self, object: BorrowedHandle<'_>) -> io::Result<()> {
        // SAFETY: an open handle and an access list that lives as long as
        // this descriptor.
        check(unsafe {
            SetSecurityInfo(
                object.as_raw_handle(),
                SE_KERNEL_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                ptr::null_mut(),
                ptr::null_mut(),
                self.dacl()?,
                ptr::null(),
            )
        })
    }
    fn dacl(&self) -> io::Result<*const ACL> {
        let (mut present, mut defaulted) = (0, 0);
        let mut acl = ptr::null_mut();
        // SAFETY: a valid descriptor and places for the results.
        let ok =
            unsafe { GetSecurityDescriptorDacl(self.0.0, &mut present, &mut acl, &mut defaulted) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(acl)
    }
    /// Who is to own the object; it points into this descriptor.
    fn owner(&self) -> io::Result<PSID> {
        let (mut owner, mut defaulted) = (ptr::null_mut(), 0);
        // SAFETY: a valid descriptor and places for the results.
        crate::system::succeeded(unsafe {
            GetSecurityDescriptorOwner(self.0.0, &mut owner, &mut defaulted)
        })?;
        Ok(owner)
    }
}

fn private_text() -> io::Result<String> {
    let user = crate::user::current()?;
    Ok(format!(
        "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;{user})"
    ))
}

/// The user or group that owns an open object, such as a named pipe.
pub fn owner(object: BorrowedHandle<'_>) -> io::Result<String> {
    let mut sid = ptr::null_mut();
    let mut descriptor = ptr::null_mut();
    // SAFETY: an open handle and places for the results.
    check(unsafe {
        GetSecurityInfo(
            object.as_raw_handle(),
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut sid,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            &mut descriptor,
        )
    })?;
    // `sid` points into it.
    let _descriptor = Local(descriptor);
    sid_text(sid)
}

pub(crate) fn sid_text(sid: windows_sys::Win32::Security::PSID) -> io::Result<String> {
    let mut text = ptr::null_mut();
    // SAFETY: a valid SID and a place for the result.
    if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let owned = Local(text.cast());
    // SAFETY: on success a NUL-terminated string.
    let string = unsafe { wide_string(text) };
    drop(owned);
    Ok(string)
}

/// Creates a directory, and its parents, that only the system,
/// administrators and the current user may open. One that exists keeps its
/// access list.
pub fn create_private_dir(path: &Path) -> io::Result<()> {
    if path.is_dir() {
        return Ok(());
    }
    DirBuilder::new().recursive(true).create(path)?;
    restrict(path)
}

/// Gives `path` the access list of [`Descriptor::private`].
pub fn restrict(path: &Path) -> io::Result<()> {
    apply(path, &Descriptor::private()?)
}

/// Whether nobody but the system, administrators and the current user has any
/// right to `path`.
pub fn is_private(path: &Path) -> io::Result<bool> {
    let own = crate::user::current()?;
    let trusted = |sid: &str| is_trusted(sid) || sid == own;
    let access = access(path)?;
    Ok(trusted(&access.owner)
        && access
            .allowed
            .is_some_and(|allowed| allowed.iter().all(|(sid, _)| trusted(sid))))
}

fn apply(path: &Path, descriptor: &Descriptor) -> io::Result<()> {
    let acl = descriptor.dacl()?;
    let name = path_text(path)?;
    // SAFETY: a NUL-terminated path and an access list that lives as long
    // as `descriptor`.
    check(unsafe {
        SetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            acl,
            ptr::null(),
        )
    })
}

/// Who may do what to a file or directory.
struct Access {
    owner: String,
    /// The directory's list stands alone, without its parent's entries.
    protected: bool,
    /// What each user or group is allowed; `None` without a list, which
    /// allows everyone everything.
    allowed: Option<Vec<(String, u32)>>,
}

/// The system, administrators, and the installer of Windows updates: who
/// may change the system anyway.
fn is_trusted(sid: &str) -> bool {
    const TRUSTED_INSTALLER: &str =
        "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";
    [
        crate::user::SYSTEM,
        crate::user::ADMINISTRATORS,
        TRUSTED_INSTALLER,
    ]
    .contains(&sid)
}

impl Access {
    /// Whether someone who is not trusted has one of `rights`.
    fn others(&self, rights: u32) -> bool {
        !is_trusted(&self.owner)
            || self.allowed.as_ref().is_none_or(|allowed| {
                allowed
                    .iter()
                    .any(|(sid, mask)| mask & rights != 0 && !is_trusted(sid))
            })
    }
}

fn access(path: &Path) -> io::Result<Access> {
    let name = path_text(path)?;
    let (mut owner, mut acl, mut descriptor) = (ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
    // SAFETY: a NUL-terminated path and places for the results.
    check(unsafe {
        GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            ptr::null_mut(),
            &mut acl,
            ptr::null_mut(),
            &mut descriptor,
        )
    })?;
    // The owner and the list point into it.
    let descriptor = Local(descriptor);
    let (mut control, mut revision) = (0, 0);
    // SAFETY: a valid descriptor and places for the results.
    crate::system::succeeded(unsafe {
        GetSecurityDescriptorControl(descriptor.0, &mut control, &mut revision)
    })?;
    let allowed = if acl.is_null() {
        None
    } else {
        let mut allowed = Vec::new();
        // SAFETY: a valid list of the count it states.
        for i in 0..u32::from(unsafe { (*acl).AceCount }) {
            let mut entry = ptr::null_mut();
            // SAFETY: as above, and a place for the entry's address.
            crate::system::succeeded(unsafe { GetAce(acl, i, &mut entry) })?;
            // SAFETY: every entry starts with this header.
            let header = unsafe { entry.cast::<ACE_HEADER>().read_unaligned() };
            // An entry of type 0 allows; others deny, or allow under
            // conditions on objects other than files.
            if header.AceType != 0 || u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0 {
                continue;
            }
            let entry = entry.cast::<ACCESS_ALLOWED_ACE>();
            // SAFETY: an entry of this type is this structure, ending with
            // an identifier.
            let (sid, mask) = unsafe { ((&raw mut (*entry).SidStart).cast(), (*entry).Mask) };
            allowed.push((sid_text(sid)?, mask));
        }
        Some(allowed)
    };
    Ok(Access {
        owner: sid_text(owner)?,
        protected: control & SE_DACL_PROTECTED != 0,
        allowed,
    })
}

/// Whether someone other than the system and administrators could replace
/// the directory at `path`, or with `inside` also create entries in it. A
/// link, or something else than a directory, counts as replaceable. `None`
/// when there is nothing at `path`.
pub fn others_can_change_dir(path: &Path, inside: bool) -> io::Result<Option<bool>> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if !is_plain_dir(&meta) {
        return Ok(Some(true));
    }
    let replace =
        DELETE | WRITE_DAC | WRITE_OWNER | FILE_DELETE_CHILD | GENERIC_ALL | GENERIC_WRITE;
    let create = FILE_ADD_FILE | FILE_ADD_SUBDIRECTORY;
    let rights = if inside { replace | create } else { replace };
    Ok(Some(access(path)?.others(rights)))
}

/// A directory and not a link to one, of any kind.
fn is_plain_dir(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const REPARSE_POINT: u32 = 0x400;
    meta.is_dir() && meta.file_attributes() & REPARSE_POINT == 0
}

/// Creates a directory only the system and administrators may open, or makes
/// one that exists so. Its parent, such as `ProgramData`, may let everyone
/// create entries: a directory with something of another user's in it is
/// refused, since it was planted there.
pub fn secure_dir(path: &Path) -> io::Result<()> {
    let descriptor = Descriptor::parse("O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)")?;
    let name = path_text(path)?;
    // SAFETY: a NUL-terminated path and attributes whose descriptor outlives
    // the call.
    if unsafe { CreateDirectoryW(name.as_ptr(), &descriptor.attributes()) } != 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if error.kind() != io::ErrorKind::AlreadyExists {
        return Err(error);
    }
    let known = access(path)?;
    if known.protected && !known.others(u32::MAX) && is_plain_dir(&std::fs::symlink_metadata(path)?)
    {
        return Ok(());
    }
    let group = descriptor.owner()?;
    refuse_foreign(path)?;
    // Closed first, so nothing is added after the look at what is inside.
    apply(path, &descriptor)?;
    let mut left = vec![path.to_owned()];
    while let Some(dir) = left.pop() {
        take_over(&dir, group)?;
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?.path();
            if is_plain_dir(&std::fs::symlink_metadata(&entry)?) {
                left.push(entry);
            } else {
                take_over(&entry, group)?;
            }
        }
    }
    Ok(())
}

/// Lets only the system and administrators change the programs in `path`, and
/// everyone run them. In the directory for programs, what an administrator
/// makes also stays open to that user's programs without the elevation, and
/// one that runs as the system must not be theirs to replace.
pub fn secure_programs(path: &Path) -> io::Result<()> {
    // Users, and applications in and out of the store.
    let descriptor = Descriptor::parse(
        "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FRFX;;;BU)(A;OICI;FRFX;;;AC)\
         (A;OICI;FRFX;;;S-1-15-2-2)",
    )?;
    let group = descriptor.owner()?;
    apply(path, &descriptor)?;
    let mut left = vec![path.to_owned()];
    while let Some(entry) = left.pop() {
        if !is_trusted(&access(&entry)?.owner) {
            give(&entry, group)?;
        }
        if is_plain_dir(&std::fs::symlink_metadata(&entry)?) {
            for entry in std::fs::read_dir(&entry)? {
                left.push(entry?.path());
            }
        }
    }
    Ok(())
}

/// Refuses what belongs to neither the system, administrators nor this user;
/// answers whether it is this user's.
fn refuse_foreign(path: &Path) -> io::Result<bool> {
    use std::os::windows::fs::MetadataExt;
    let owner = access(path)?.owner;
    let link = std::fs::symlink_metadata(path)?.file_attributes() & 0x400 != 0;
    let trusted = is_trusted(&owner);
    if link || !(trusted || owner == crate::user::current()?) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "{} belongs to another user or is a link; look at it and remove it",
                path.display()
            ),
        ));
    }
    Ok(!trusted)
}

/// Gives what an administrator made to the group. An owner may always change
/// the access list, also in a program that was not started as administrator.
fn take_over(path: &Path, group: PSID) -> io::Result<()> {
    if refuse_foreign(path)? {
        give(path, group)?;
    }
    Ok(())
}

fn give(path: &Path, owner: PSID) -> io::Result<()> {
    let name = path_text(path)?;
    // SAFETY: a NUL-terminated path and a valid identifier.
    check(unsafe {
        SetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            owner,
            ptr::null_mut(),
            ptr::null(),
            ptr::null(),
        )
    })
}

/// Separates a displaced file's name from the number that makes it unique.
const OLD: &str = ".old-";

/// Takes a file out of the way, also a program that runs: that one is renamed
/// and goes at the next restart. One that does not exist is fine.
pub fn displace(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => return Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(_) => {}
    }
    let mut old = path.as_os_str().to_owned();
    old.push(format!(
        "{OLD}{}",
        crate::process::Process::current()?.started()?
    ));
    std::fs::rename(path, &old)?;
    delete_at_restart(Path::new(&old))
}

/// Deletes what [`displace`] left in `dir` and nothing runs any more.
pub fn remove_displaced(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let displaced = name
            .to_string_lossy()
            .rsplit_once(OLD)
            .is_some_and(|(_, at)| !at.is_empty() && at.bytes().all(|b| b.is_ascii_digit()));
        if displaced {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Deletes a file, or a directory that is empty then, when the system starts
/// again.
pub fn delete_at_restart(path: &Path) -> io::Result<()> {
    let name = path_text(path)?;
    // SAFETY: a NUL-terminated path; no new name stands for deleting.
    crate::system::succeeded(unsafe {
        MoveFileExW(name.as_ptr(), ptr::null(), MOVEFILE_DELAY_UNTIL_REBOOT)
    })
}

pub(crate) fn path_text(path: &Path) -> io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    let mut text: Vec<u16> = path.as_os_str().encode_wide().collect();
    if text.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    text.push(0);
    Ok(text)
}

/// What tells one file from another, whatever its name: the volume and the
/// file's index on it.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct FileId {
    /// Serial number of the volume.
    pub volume: u64,
    /// Index of the file on the volume.
    pub index: u64,
}

/// Reads the [`FileId`] of an open file.
pub fn file_id(file: &File) -> io::Result<FileId> {
    id_of(file.as_raw_handle())
}

/// Reads the [`FileId`] of the file or directory at `path`.
pub fn path_id(path: &Path) -> io::Result<FileId> {
    let name = path_text(path)?;
    // SAFETY: a NUL-terminated path; the result is checked.
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: just opened, owned by nobody else.
    let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
    id_of(handle.as_raw_handle())
}

/// When the content or the attributes of an open file last changed, in steps
/// of 100 ns since 1601. Unlike the time of the last write, programs that
/// copy files leave it alone.
pub fn changed(file: &File) -> io::Result<i64> {
    let mut info = FILE_BASIC_INFO::default();
    // SAFETY: an open handle and a structure of the size given.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileBasicInfo,
            (&raw mut info).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info.ChangeTime)
}

/// How many names an open file has.
pub fn links(file: &File) -> io::Result<u32> {
    information(file.as_raw_handle()).map(|info| info.nNumberOfLinks)
}

/// Bytes the current user can still write on the volume of `dir`.
pub fn free_space(dir: &Path) -> io::Result<u64> {
    let name = path_text(dir)?;
    let mut free = 0;
    // SAFETY: a NUL-terminated path and a place for the result.
    let ok =
        unsafe { GetDiskFreeSpaceExW(name.as_ptr(), &mut free, ptr::null_mut(), ptr::null_mut()) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(free)
}

/// Renames a file, failing when the new name exists.
pub fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    let (from, to) = (path_text(from)?, path_text(to)?);
    // SAFETY: NUL-terminated paths.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn id_of(handle: RawHandle) -> io::Result<FileId> {
    let info = information(handle)?;
    Ok(FileId {
        volume: info.dwVolumeSerialNumber.into(),
        index: u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
    })
}

fn information(handle: RawHandle) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: an open handle and a place for the result.
    if unsafe { GetFileInformationByHandle(handle, &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

/// Whether a named pipe exists, without connecting to it.
pub fn pipe_exists(path: &Path) -> bool {
    let Ok(name) = path_text(path) else {
        return false;
    };
    // SAFETY: a NUL-terminated name.
    let free = unsafe { WaitNamedPipeW(name.as_ptr(), 1) } != 0;
    // An existing pipe with nobody waiting for a client runs into the timeout.
    free || io::Error::last_os_error().raw_os_error() == Some(ERROR_SEM_TIMEOUT as i32)
}

/// Whether this regular file may be replaced or written by a non-administrator.
pub fn others_can_change_file(path: &Path) -> io::Result<bool> {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::{FILE_APPEND_DATA, FILE_WRITE_DATA};
    let meta = std::fs::symlink_metadata(path)?;
    Ok(!meta.is_file()
        || meta.file_attributes() & 0x400 != 0
        || access(path)?.others(
            DELETE
                | WRITE_DAC
                | WRITE_OWNER
                | FILE_WRITE_DATA
                | FILE_APPEND_DATA
                | GENERIC_WRITE
                | GENERIC_ALL,
        ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{net::wide, user::Token};
    use std::os::windows::io::AsHandle;
    use windows_sys::Win32::{
        Security::{
            CreateRestrictedToken, CreateWellKnownSid, ImpersonateLoggedOnUser, RevertToSelf,
            SID_AND_ATTRIBUTES, WinWorldSid,
        },
        Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX},
        System::Pipes::CreateNamedPipeW,
    };

    /// Runs `f` with only the rights that everyone has.
    fn as_a_stranger<T: Send>(f: impl FnOnce() -> T + Send) -> T {
        let mut everyone = [0u64; 9];
        let mut length = size_of_val(&everyone) as u32;
        let mut token = ptr::null_mut();
        let own = Token::current().unwrap();
        // SAFETY: the buffer is large enough for any SID, and the token is
        // open and makes a new one.
        let token = unsafe {
            let sid = everyone.as_mut_ptr().cast();
            check_ok(CreateWellKnownSid(
                WinWorldSid,
                ptr::null_mut(),
                sid,
                &mut length,
            ));
            let only = SID_AND_ATTRIBUTES {
                Sid: sid,
                Attributes: 0,
            };
            check_ok(CreateRestrictedToken(
                own.as_handle().as_raw_handle(),
                0,
                0,
                ptr::null(),
                0,
                ptr::null(),
                1,
                &only,
                &mut token,
            ));
            OwnedHandle::from_raw_handle(token)
        };
        // The thread ends with what it was given.
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    // SAFETY: an open token, for this thread only.
                    check_ok(unsafe { ImpersonateLoggedOnUser(token.as_raw_handle()) });
                    let result = f();
                    // SAFETY: no arguments.
                    check_ok(unsafe { RevertToSelf() });
                    result
                })
                .join()
                .unwrap()
        })
    }
    fn check_ok(ok: i32) {
        assert_ne!(ok, 0, "{}", io::Error::last_os_error());
    }

    /// An instance of the pipe `name`: the first one with an access list,
    /// or another one.
    fn instance(name: &str, first: Option<&Descriptor>) -> io::Result<OwnedHandle> {
        let attributes = first.map(Descriptor::attributes);
        let flag = first.map_or(0, |_| FILE_FLAG_FIRST_PIPE_INSTANCE);
        // SAFETY: a NUL-terminated name, and attributes that outlive the call.
        let pipe = unsafe {
            CreateNamedPipeW(
                wide(name)?.as_ptr(),
                PIPE_ACCESS_DUPLEX | flag,
                0,
                255,
                0,
                0,
                0,
                attributes.as_ref().map_or(ptr::null(), ptr::from_ref),
            )
        };
        if pipe == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: just created, owned by nobody else.
        Ok(unsafe { OwnedHandle::from_raw_handle(pipe) })
    }

    #[test]
    fn those_who_may_connect_to_a_pipe_cannot_serve_it() {
        let name = format!(r"\\.\pipe\rivulet-test-instances-{}", std::process::id());
        // Connecting as every client does, and serving the same name.
        let attempt = |descriptor: Descriptor| {
            let _first = instance(&name, Some(&descriptor)).unwrap();
            as_a_stranger(|| {
                let client = OpenOptions::new().read(true).write(true).open(&name);
                (client.is_ok(), instance(&name, None).is_ok())
            })
        };
        assert_eq!(attempt(Descriptor::pipe(&[]).unwrap()), (false, false));
        assert_eq!(attempt(Descriptor::pipe(&["WD"]).unwrap()), (true, false));
        // What makes the difference.
        let generic = private_text().unwrap() + "(A;;GRGW;;;WD)";
        assert_eq!(attempt(Descriptor::parse(&generic).unwrap()), (true, true));
    }

    #[test]
    fn a_secured_directory_keeps_others_out() {
        // Only administrators can hand a directory to the group.
        if !crate::user::is_elevated() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("rivulet-secure-{}", std::process::id()));
        secure_dir(&dir).unwrap();
        assert_eq!(others_can_change_dir(&dir, true).unwrap(), Some(false));
        std::fs::write(dir.join("a"), "a").unwrap();
        secure_dir(&dir).unwrap();
        // One others may use is closed.
        apply(
            &dir,
            &Descriptor::parse("D:P(A;OICI;FA;;;BA)(A;OICI;FA;;;WD)").unwrap(),
        )
        .unwrap();
        assert_eq!(others_can_change_dir(&dir, false).unwrap(), Some(true));
        secure_dir(&dir).unwrap();
        assert_eq!(others_can_change_dir(&dir, true).unwrap(), Some(false));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(others_can_change_dir(&dir, true).unwrap(), None);

        // What an administrator put there first, with the configuration.
        std::fs::create_dir_all(dir.join("state")).unwrap();
        std::fs::write(dir.join("state/a"), "a").unwrap();
        let user = format!("O:{}D:", crate::user::current().unwrap());
        let user = Descriptor::parse(&user).unwrap();
        for path in [dir.join("state/a"), dir.join("state"), dir.clone()] {
            give(&path, user.owner().unwrap()).unwrap();
        }
        secure_dir(&dir).unwrap();
        for path in [dir.join("state/a"), dir.join("state"), dir.clone()] {
            assert_eq!(access(&path).unwrap().owner, crate::user::ADMINISTRATORS);
        }
        assert_eq!(others_can_change_dir(&dir, true).unwrap(), Some(false));
        std::fs::remove_dir_all(&dir).unwrap();

        let system = crate::system::system_dir().unwrap();
        assert_eq!(others_can_change_dir(&system, true).unwrap(), Some(false));
        let data = crate::system::program_data().unwrap();
        assert_eq!(others_can_change_dir(&data, false).unwrap(), Some(false));
        assert_eq!(others_can_change_dir(&data, true).unwrap(), Some(true));
    }

    #[test]
    fn programs_are_only_for_administrators_to_change() {
        if !crate::user::is_elevated() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("rivulet-programs-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("docs")).unwrap();
        let program = dir.join("a.exe");
        std::fs::write(&program, "a").unwrap();
        let user = format!("O:{}D:", crate::user::current().unwrap());
        let user = Descriptor::parse(&user).unwrap();
        give(&program, user.owner().unwrap()).unwrap();
        secure_programs(&dir).unwrap();
        assert_eq!(others_can_change_dir(&dir, true).unwrap(), Some(false));
        let change = DELETE | WRITE_DAC | WRITE_OWNER | (FILE_GENERIC_WRITE & !FILE_GENERIC_READ);
        for path in [&dir, &dir.join("docs"), &program] {
            let access = access(path).unwrap();
            assert!(!access.others(change), "{}", path.display());
            assert!(access.others(FILE_GENERIC_READ), "{}", path.display());
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn displaces_a_running_program() {
        let dir = std::env::temp_dir().join(format!("rivulet-displace-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let program = dir.join("cmd.exe");
        let system = crate::system::system_dir().unwrap();
        std::fs::copy(system.join("cmd.exe"), &program).unwrap();
        let mut child = std::process::Command::new(&program)
            .args(["/c", "set /p x="])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        if crate::user::is_elevated() {
            displace(&program).unwrap();
            assert!(!program.exists());
        }
        displace(&dir.join("missing")).unwrap();
        drop(child.stdin.take());
        child.wait().unwrap();
        std::fs::write(dir.join("kept.old-file"), "").unwrap();
        remove_displaced(&dir);
        let left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert!(
            left.iter().all(|n| n == "kept.old-file" || n == "cmd.exe"),
            "{left:?}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn private_directory_and_file_identity() {
        let dir = std::env::temp_dir().join(format!("rivulet-windows-{}", std::process::id()));
        create_private_dir(&dir).unwrap();
        create_private_dir(&dir).unwrap();
        let (a, b) = (dir.join("a"), dir.join("b"));
        std::fs::write(&a, "a").unwrap();
        std::fs::write(&b, "b").unwrap();
        let id = path_id(&a).unwrap();
        assert_eq!(file_id(&File::open(&a).unwrap()).unwrap(), id);
        assert_ne!(path_id(&b).unwrap(), id);
        assert_eq!(links(&File::open(&a).unwrap()).unwrap(), 1);
        assert_eq!(
            rename_new(&b, &a).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert!(free_space(&dir).unwrap() > 0);
        std::fs::rename(&b, &a).unwrap();
        assert_ne!(path_id(&a).unwrap(), id, "replaced");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
