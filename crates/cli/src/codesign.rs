//! Which executables an upgrade may run, by code signature (macOS).
//!
//! The daemon usually runs as root and an explicit `--binary` must belong
//! to root or to the daemon's user ([`crate::upgrade`]). The macOS app's
//! service runs the kernel from the app bundle, which belongs to the user,
//! so on macOS a kernel signed by a team also accepts an executable whose
//! signature is valid and names the same Team ID. To leave no window
//! between checking the file and running it, such a kernel also checks the
//! process that connects to take over: it must be signed by the same team.
//! An ad-hoc macOS service can launch only its own protected program.
//! Its replacement must match a release authenticated by this service.
#![allow(unsafe_code)]
use std::path::Path;

/// The signature checks, behind a trait so the decisions can be tested
/// without signed executables.
pub(crate) trait Signatures {
    /// The running process's Team ID, if it is signed by a team.
    fn own_team(&self) -> Option<String>;
    /// Whether the executable at `path` has a valid signature by `team`.
    fn file_signed_by(&self, path: &Path, team: &str) -> Result<(), String>;
    /// Whether the process behind the connected Unix socket `socket` has a
    /// valid signature by `team`.
    fn peer_signed_by(&self, socket: std::os::fd::BorrowedFd<'_>, team: &str)
    -> Result<(), String>;
    /// Whether the executable at `path` is signed with the hardened runtime.
    fn file_hardened(&self, path: &Path) -> Result<(), String>;
}

/// Why the daemon will not install an executable as the service's program.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum InstallRefusal {
    /// This kernel is not signed by a team (an ad-hoc or unsigned build).
    Unsigned,
    Digest(String),
    /// The executable is not signed by this kernel's team with the
    /// hardened runtime.
    Signature {
        team: String,
        why: String,
    },
}

/// May the daemon install `path` as the service's program, which root
/// runs? The caller supplies a private copy and, for the kernel only,
/// the digest authenticated by this service's built-in release keys.
pub(crate) fn may_install(
    path: &Path,
    signatures: &impl Signatures,
    seal: Option<&rivulet_engine::KernelSeal>,
) -> Result<(), InstallRefusal> {
    if let Some(seal) = seal {
        match std::fs::File::open(path).and_then(|mut f| seal.check(&mut f)) {
            Ok(()) => return Ok(()),
            Err(e) if signatures.own_team().is_none() => {
                return Err(InstallRefusal::Digest(e.to_string()));
            }
            Err(_) => {}
        }
    }
    let team = signatures.own_team().ok_or(InstallRefusal::Unsigned)?;
    let refuse = |why: String| InstallRefusal::Signature {
        team: team.clone(),
        why,
    };
    signatures.file_signed_by(path, &team).map_err(|e| {
        refuse(format!(
            "it is not signed by this kernel's team {team}: {e}"
        ))
    })?;
    signatures
        .file_hardened(path)
        .map_err(|e| refuse(format!("it is not signed with the hardened runtime: {e}")))
}

/// May the daemon run `path`? `ownership` is the ownership rule's verdict.
pub(crate) fn may_run(
    path: &Path,
    ownership: Result<(), String>,
    service: Option<&Path>,
    signatures: &impl Signatures,
) -> Result<(), String> {
    if let Some(service) = service
        && signatures.own_team().is_none()
        && path != service
    {
        return Err("a service without a team can run only its installed executable".into());
    }
    let Err(why) = ownership else {
        return Ok(());
    };
    match signatures.own_team() {
        Some(team) => signatures
            .file_signed_by(path, &team)
            .map_err(|e| format!("{why}; nor is it signed by this kernel's team {team}: {e}")),
        None => Err(why),
    }
}

/// Match the kernel-reported peer PID against the child we started.
/// For team builds also check the peer's code signature.
pub(crate) fn may_take_over(
    socket: std::os::fd::BorrowedFd<'_>,
    signatures: &impl Signatures,
    peer: Option<u32>,
    launched: u32,
) -> Result<(), String> {
    if peer != Some(launched) || launched == 0 {
        return Err("the peer is not the process launched for this upgrade".into());
    }
    match signatures.own_team() {
        Some(team) => signatures.peer_signed_by(socket, &team).map_err(|e| {
            format!("the new process is not signed by this kernel's team {team}: {e}")
        }),
        None => Ok(()),
    }
}

/// The system's code signing: the Security framework on macOS; elsewhere
/// nothing is signed.
pub(crate) struct System;

#[cfg(not(target_os = "macos"))]
impl Signatures for System {
    fn own_team(&self) -> Option<String> {
        None
    }
    fn file_signed_by(&self, _: &Path, _: &str) -> Result<(), String> {
        Err("code signatures are only checked on macOS".into())
    }
    fn peer_signed_by(&self, _: std::os::fd::BorrowedFd<'_>, _: &str) -> Result<(), String> {
        Err("code signatures are only checked on macOS".into())
    }
    fn file_hardened(&self, _: &Path) -> Result<(), String> {
        Err("code signatures are only checked on macOS".into())
    }
}

#[cfg(target_os = "macos")]
impl Signatures for System {
    fn own_team(&self) -> Option<String> {
        static TEAM: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
        TEAM.get_or_init(sys::own_team).clone()
    }
    fn file_signed_by(&self, path: &Path, team: &str) -> Result<(), String> {
        sys::file_signed_by(path, team)
    }
    fn peer_signed_by(
        &self,
        socket: std::os::fd::BorrowedFd<'_>,
        team: &str,
    ) -> Result<(), String> {
        sys::peer_signed_by(socket, team)
    }
    fn file_hardened(&self, path: &Path) -> Result<(), String> {
        sys::file_hardened(path)
    }
}

/// The requirement a team's code meets: an Apple-issued certificate chain
/// whose leaf names the team.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn requirement(team: &str) -> Option<String> {
    // Team IDs are ten uppercase letters and digits; anything else would
    // change the requirement's meaning.
    (!team.is_empty() && team.bytes().all(|b| b.is_ascii_alphanumeric()))
        .then(|| format!("anchor apple generic and certificate leaf[subject.OU] = \"{team}\""))
}

#[cfg(target_os = "macos")]
mod sys {
    use std::{
        ffi::{c_char, c_void},
        os::fd::{AsRawFd, BorrowedFd},
        path::Path,
        ptr,
    };

    type CFTypeRef = *const c_void;
    type OSStatus = i32;

    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const K_SEC_CS_DEFAULT_FLAGS: u32 = 0;
    const K_SEC_CS_SIGNING_INFORMATION: u32 = 1 << 1;
    const K_SEC_CS_CHECK_ALL_ARCHITECTURES: u32 = 1 << 0;
    const K_SEC_CS_STRICT_VALIDATE: u32 = 1 << 4;
    const SOL_LOCAL: i32 = 0;
    const LOCAL_PEERTOKEN: i32 = 0x006;

    #[repr(C)]
    struct Callbacks {
        _opaque: [u8; 0],
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFTypeDictionaryKeyCallBacks: Callbacks;
        static kCFTypeDictionaryValueCallBacks: Callbacks;
        fn CFStringCreateWithBytes(
            alloc: CFTypeRef,
            bytes: *const u8,
            len: isize,
            encoding: u32,
            external: u8,
        ) -> CFTypeRef;
        fn CFStringGetCString(s: CFTypeRef, buf: *mut c_char, size: isize, encoding: u32) -> u8;
        fn CFURLCreateFromFileSystemRepresentation(
            alloc: CFTypeRef,
            path: *const u8,
            len: isize,
            directory: u8,
        ) -> CFTypeRef;
        fn CFDataCreate(alloc: CFTypeRef, bytes: *const u8, len: isize) -> CFTypeRef;
        fn CFDictionaryCreate(
            alloc: CFTypeRef,
            keys: *const CFTypeRef,
            values: *const CFTypeRef,
            count: isize,
            key_callbacks: *const Callbacks,
            value_callbacks: *const Callbacks,
        ) -> CFTypeRef;
        fn CFDictionaryGetValue(dict: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
        fn CFNumberGetValue(number: CFTypeRef, kind: isize, value: *mut c_void) -> u8;
        fn CFNumberGetTypeID() -> usize;
        fn CFGetTypeID(cf: CFTypeRef) -> usize;
        fn CFStringGetTypeID() -> usize;
        fn CFRelease(cf: CFTypeRef);
    }

    #[link(name = "Security", kind = "framework")]
    unsafe extern "C" {
        static kSecCodeInfoTeamIdentifier: CFTypeRef;
        static kSecCodeInfoFlags: CFTypeRef;
        static kSecGuestAttributeAudit: CFTypeRef;
        fn SecCodeCopySelf(flags: u32, code: *mut CFTypeRef) -> OSStatus;
        fn SecCodeCopySigningInformation(
            code: CFTypeRef,
            flags: u32,
            information: *mut CFTypeRef,
        ) -> OSStatus;
        fn SecStaticCodeCreateWithPath(
            path: CFTypeRef,
            flags: u32,
            code: *mut CFTypeRef,
        ) -> OSStatus;
        fn SecStaticCodeCheckValidity(
            code: CFTypeRef,
            flags: u32,
            requirement: CFTypeRef,
        ) -> OSStatus;
        fn SecCodeCopyGuestWithAttributes(
            host: CFTypeRef,
            attributes: CFTypeRef,
            flags: u32,
            guest: *mut CFTypeRef,
        ) -> OSStatus;
        fn SecCodeCheckValidity(code: CFTypeRef, flags: u32, requirement: CFTypeRef) -> OSStatus;
        fn SecRequirementCreateWithString(
            text: CFTypeRef,
            flags: u32,
            requirement: *mut CFTypeRef,
        ) -> OSStatus;
    }

    /// An owned CoreFoundation object, released on drop.
    struct Cf(CFTypeRef);

    impl Cf {
        fn new(obj: CFTypeRef) -> Option<Self> {
            (!obj.is_null()).then_some(Self(obj))
        }
        fn string(s: &str) -> Option<Self> {
            // SAFETY: the bytes are valid UTF-8 for the length given and
            // are copied.
            Self::new(unsafe {
                CFStringCreateWithBytes(
                    ptr::null(),
                    s.as_ptr(),
                    s.len() as isize,
                    K_CF_STRING_ENCODING_UTF8,
                    0,
                )
            })
        }
    }

    impl Drop for Cf {
        fn drop(&mut self) {
            // SAFETY: `self.0` is a non-null object this value owns one
            // reference to.
            unsafe { CFRelease(self.0) };
        }
    }

    fn status(what: &str, status: OSStatus) -> Result<(), String> {
        if status == 0 {
            Ok(())
        } else {
            Err(format!("{what} failed (OSStatus {status})"))
        }
    }

    fn requirement(team: &str) -> Result<Cf, String> {
        let text = super::requirement(team).ok_or_else(|| format!("invalid Team ID {team:?}"))?;
        let text = Cf::string(&text).ok_or("cannot create a CFString")?;
        let mut req: CFTypeRef = ptr::null();
        // SAFETY: `text` is a valid CFString and `req` a valid out pointer.
        status("SecRequirementCreateWithString", unsafe {
            SecRequirementCreateWithString(text.0, K_SEC_CS_DEFAULT_FLAGS, &mut req)
        })?;
        Cf::new(req).ok_or_else(|| "no requirement".to_string())
    }

    /// The Team ID in `code`'s signing information, if any.
    fn team_of(code: &Cf) -> Option<String> {
        let mut info: CFTypeRef = ptr::null();
        // SAFETY: `code` is a valid code object and `info` a valid out pointer.
        if unsafe { SecCodeCopySigningInformation(code.0, K_SEC_CS_SIGNING_INFORMATION, &mut info) }
            != 0
        {
            return None;
        }
        let info = Cf::new(info)?;
        // SAFETY: `info` is a dictionary; the key is a framework constant.
        // The value is borrowed from it and not released.
        let team = unsafe { CFDictionaryGetValue(info.0, kSecCodeInfoTeamIdentifier) };
        // SAFETY: plain type queries on a non-null object.
        if team.is_null() || unsafe { CFGetTypeID(team) != CFStringGetTypeID() } {
            return None;
        }
        let mut buf = [0 as c_char; 64];
        // SAFETY: `team` is a CFString and `buf` holds `buf.len()` bytes.
        if unsafe {
            CFStringGetCString(
                team,
                buf.as_mut_ptr(),
                buf.len() as isize,
                K_CF_STRING_ENCODING_UTF8,
            )
        } == 0
        {
            return None;
        }
        // SAFETY: on success `buf` holds a NUL-terminated string.
        let text = unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) };
        text.to_str().ok().map(str::to_owned)
    }

    /// The code signature flags of the executable at `path`.
    fn file_flags(path: &Path) -> Result<u32, String> {
        use std::os::unix::ffi::OsStrExt;
        let bytes = path.as_os_str().as_bytes();
        // SAFETY: `bytes` is valid for its length.
        let url = Cf::new(unsafe {
            CFURLCreateFromFileSystemRepresentation(
                ptr::null(),
                bytes.as_ptr(),
                bytes.len() as isize,
                0,
            )
        })
        .ok_or("cannot create a URL for the path")?;
        let mut code: CFTypeRef = ptr::null();
        // SAFETY: `url` is a valid CFURL and `code` a valid out pointer.
        status("SecStaticCodeCreateWithPath", unsafe {
            SecStaticCodeCreateWithPath(url.0, K_SEC_CS_DEFAULT_FLAGS, &mut code)
        })?;
        let code = Cf::new(code).ok_or("no code object")?;
        let mut info: CFTypeRef = ptr::null();
        // SAFETY: `code` is a valid code object and `info` a valid out pointer.
        status("SecCodeCopySigningInformation", unsafe {
            SecCodeCopySigningInformation(code.0, K_SEC_CS_SIGNING_INFORMATION, &mut info)
        })?;
        let info = Cf::new(info).ok_or("no signing information")?;
        // SAFETY: `info` is a dictionary; the key is a framework constant.
        // The value is borrowed from it and not released.
        let flags = unsafe { CFDictionaryGetValue(info.0, kSecCodeInfoFlags) };
        // SAFETY: plain type queries on a non-null object.
        if flags.is_null() || unsafe { CFGetTypeID(flags) != CFNumberGetTypeID() } {
            return Err("the signature has no flags".into());
        }
        let mut value: i64 = 0;
        // SAFETY: `flags` is a CFNumber; kCFNumberSInt64Type (4) writes an
        // `i64` into `value`.
        if unsafe { CFNumberGetValue(flags, 4, (&raw mut value).cast()) } == 0 {
            return Err("cannot read the signature flags".into());
        }
        Ok(value as u32)
    }

    pub(super) fn file_hardened(path: &Path) -> Result<(), String> {
        /// `kSecCodeSignatureRuntime`.
        const RUNTIME: u32 = 0x0001_0000;
        let flags = file_flags(path)?;
        if flags & RUNTIME == 0 {
            return Err(format!("signature flags {flags:#x}"));
        }
        Ok(())
    }

    pub(super) fn own_team() -> Option<String> {
        let mut code: CFTypeRef = ptr::null();
        // SAFETY: `code` is a valid out pointer.
        if unsafe { SecCodeCopySelf(K_SEC_CS_DEFAULT_FLAGS, &mut code) } != 0 {
            return None;
        }
        team_of(&Cf::new(code)?)
    }

    pub(super) fn file_signed_by(path: &Path, team: &str) -> Result<(), String> {
        use std::os::unix::ffi::OsStrExt;
        let req = requirement(team)?;
        let bytes = path.as_os_str().as_bytes();
        // SAFETY: `bytes` is valid for its length.
        let url = Cf::new(unsafe {
            CFURLCreateFromFileSystemRepresentation(
                ptr::null(),
                bytes.as_ptr(),
                bytes.len() as isize,
                0,
            )
        })
        .ok_or("cannot create a URL for the path")?;
        let mut code: CFTypeRef = ptr::null();
        // SAFETY: `url` is a valid CFURL and `code` a valid out pointer.
        status("SecStaticCodeCreateWithPath", unsafe {
            SecStaticCodeCreateWithPath(url.0, K_SEC_CS_DEFAULT_FLAGS, &mut code)
        })?;
        let code = Cf::new(code).ok_or("no code object")?;
        // SAFETY: both are valid objects of the expected types.
        status("SecStaticCodeCheckValidity", unsafe {
            SecStaticCodeCheckValidity(
                code.0,
                K_SEC_CS_CHECK_ALL_ARCHITECTURES | K_SEC_CS_STRICT_VALIDATE,
                req.0,
            )
        })
    }

    pub(super) fn peer_signed_by(socket: BorrowedFd<'_>, team: &str) -> Result<(), String> {
        let req = requirement(team)?;
        let mut token = [0u32; 8];
        let mut len = std::mem::size_of_val(&token) as libc::socklen_t;
        // SAFETY: LOCAL_PEERTOKEN writes an `audit_token_t` (eight 32-bit
        // words) of at most `len` bytes into `token`.
        let rc = unsafe {
            libc::getsockopt(
                socket.as_raw_fd(),
                SOL_LOCAL,
                LOCAL_PEERTOKEN,
                token.as_mut_ptr().cast(),
                &mut len,
            )
        };
        if rc != 0 {
            return Err(format!(
                "cannot read the peer's audit token: {}",
                std::io::Error::last_os_error()
            ));
        }
        // SAFETY: `token` is valid for `len` bytes, which are copied.
        let data =
            Cf::new(unsafe { CFDataCreate(ptr::null(), token.as_ptr().cast(), len as isize) })
                .ok_or("cannot create CFData")?;
        // SAFETY: reading a framework constant is a plain load of an
        // immutable static.
        let keys = [unsafe { kSecGuestAttributeAudit }];
        let values = [data.0];
        // SAFETY: one valid key and value, retained by the dictionary
        // through the standard callbacks.
        let attributes = Cf::new(unsafe {
            CFDictionaryCreate(
                ptr::null(),
                keys.as_ptr(),
                values.as_ptr(),
                1,
                &raw const kCFTypeDictionaryKeyCallBacks,
                &raw const kCFTypeDictionaryValueCallBacks,
            )
        })
        .ok_or("cannot create the attributes")?;
        let mut guest: CFTypeRef = ptr::null();
        // SAFETY: a null host means the system; `attributes` is a valid
        // dictionary and `guest` a valid out pointer.
        status("SecCodeCopyGuestWithAttributes", unsafe {
            SecCodeCopyGuestWithAttributes(
                ptr::null(),
                attributes.0,
                K_SEC_CS_DEFAULT_FLAGS,
                &mut guest,
            )
        })?;
        let guest = Cf::new(guest).ok_or("no code object")?;
        // SAFETY: both are valid objects of the expected types.
        status("SecCodeCheckValidity", unsafe {
            SecCodeCheckValidity(guest.0, K_SEC_CS_STRICT_VALIDATE, req.0)
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::os::fd::AsFd;

    pub(crate) struct Fake {
        pub team: Option<&'static str>,
        pub file: Result<(), &'static str>,
        pub peer: Result<(), &'static str>,
        pub hardened: Result<(), &'static str>,
    }
    impl Signatures for Fake {
        fn own_team(&self) -> Option<String> {
            self.team.map(str::to_owned)
        }
        fn file_signed_by(&self, _: &Path, team: &str) -> Result<(), String> {
            assert_eq!(Some(team), self.team);
            self.file.map_err(str::to_owned)
        }
        fn peer_signed_by(&self, _: std::os::fd::BorrowedFd<'_>, team: &str) -> Result<(), String> {
            assert_eq!(Some(team), self.team);
            self.peer.map_err(str::to_owned)
        }
        fn file_hardened(&self, _: &Path) -> Result<(), String> {
            self.hardened.map_err(str::to_owned)
        }
    }

    fn owned_by_user() -> Result<(), String> {
        Err("belongs to another user".into())
    }

    #[test]
    fn the_ownership_rule_comes_first() {
        let unsigned = Fake {
            team: None,
            file: Err("not signed"),
            peer: Err("not signed"),
            hardened: Ok(()),
        };
        let path = Path::new("/x/rivulet");
        assert!(may_run(path, Ok(()), None, &unsigned).is_ok());
        assert!(may_run(path, Ok(()), Some(path), &unsigned).is_ok());
        assert!(may_run(Path::new("/bin/sh"), Ok(()), Some(path), &unsigned).is_err());
        let e = may_run(path, owned_by_user(), None, &unsigned).unwrap_err();
        assert_eq!(e, "belongs to another user");
    }

    #[test]
    fn a_team_signed_kernel_accepts_its_teams_executables() {
        let path = Path::new("/Applications/Rivulet.app/Contents/Helpers/rivulet");
        let same = Fake {
            team: Some("ABCDE12345"),
            file: Ok(()),
            peer: Ok(()),
            hardened: Ok(()),
        };
        assert!(may_run(path, owned_by_user(), None, &same).is_ok());
        let other = Fake {
            team: Some("ABCDE12345"),
            file: Err("requirement not met"),
            peer: Ok(()),
            hardened: Ok(()),
        };
        let e = may_run(path, owned_by_user(), None, &other).unwrap_err();
        assert!(e.contains("belongs to another user"), "{e}");
        assert!(
            e.contains("ABCDE12345") && e.contains("requirement not met"),
            "{e}"
        );
    }

    #[test]
    fn a_team_signed_kernel_checks_the_process_that_takes_over() {
        let (a, _b) = std::os::unix::net::UnixStream::pair().unwrap();
        let unsigned = Fake {
            team: None,
            file: Err("x"),
            peer: Err("not signed"),
            hardened: Ok(()),
        };
        assert!(may_take_over(a.as_fd(), &unsigned, Some(42), 42).is_ok());
        assert!(may_take_over(a.as_fd(), &unsigned, Some(99), 42).is_err());
        assert!(may_take_over(a.as_fd(), &unsigned, None, 42).is_err());
        let signed = Fake {
            team: Some("ABCDE12345"),
            file: Ok(()),
            peer: Err("code signature invalid"),
            hardened: Ok(()),
        };
        let e = may_take_over(a.as_fd(), &signed, Some(42), 42).unwrap_err();
        assert!(e.contains("code signature invalid"), "{e}");
        let ok = Fake {
            team: Some("ABCDE12345"),
            file: Ok(()),
            peer: Ok(()),
            hardened: Ok(()),
        };
        assert!(may_take_over(a.as_fd(), &ok, Some(42), 42).is_ok());
    }

    #[test]
    fn only_a_team_signed_kernel_installs_its_teams_hardened_executables() {
        let path = Path::new("/Applications/Rivulet.app/Contents/Helpers/rivulet");
        let fake = |team, file, hardened| Fake {
            team,
            file,
            peer: Ok(()),
            hardened,
        };
        assert_eq!(
            may_install(path, &fake(None, Ok(()), Ok(())), None),
            Err(InstallRefusal::Unsigned)
        );
        assert_eq!(
            may_install(path, &fake(Some("ABCDE12345"), Ok(()), Ok(())), None),
            Ok(())
        );
        let Err(InstallRefusal::Signature { team, why }) = may_install(
            path,
            &fake(Some("ABCDE12345"), Err("requirement not met"), Ok(())),
            None,
        ) else {
            panic!("another team's executable was accepted");
        };
        assert_eq!(team, "ABCDE12345");
        assert!(why.contains("requirement not met"), "{why}");
        let Err(InstallRefusal::Signature { why, .. }) = may_install(
            path,
            &fake(Some("ABCDE12345"), Ok(()), Err("signature flags 0x0")),
            None,
        ) else {
            panic!("an executable without the hardened runtime was accepted");
        };
        assert!(why.contains("hardened runtime"), "{why}");
    }

    #[test]
    fn requirements_name_the_team() {
        assert_eq!(
            requirement("ABCDE12345").unwrap(),
            "anchor apple generic and certificate leaf[subject.OU] = \"ABCDE12345\""
        );
        assert!(requirement("AB\" or true").is_none());
        assert!(requirement("").is_none());
    }

    /// The real checks on this machine: the test executable is ad-hoc
    /// signed (or unsigned), so it has no team, and a team requirement
    /// fails for it.
    #[test]
    #[cfg(target_os = "macos")]
    fn an_ad_hoc_build_has_no_team() {
        assert_eq!(System.own_team(), None);
        let me = std::env::current_exe().unwrap();
        assert!(System.file_signed_by(&me, "ABCDE12345").is_err());
        let (a, _b) = std::os::unix::net::UnixStream::pair().unwrap();
        assert!(System.peer_signed_by(a.as_fd(), "ABCDE12345").is_err());
    }

    /// The real file check against an executable signed by a team, named
    /// by `RIVULET_TEST_SIGNED_FILE` and `RIVULET_TEST_SIGNED_TEAM` (any
    /// Developer ID signed app's main executable; it is only read).
    #[test]
    #[cfg(target_os = "macos")]
    #[ignore = "needs a team-signed executable named in the environment"]
    fn a_team_signed_file_meets_its_teams_requirement_only() {
        let path = std::env::var("RIVULET_TEST_SIGNED_FILE").unwrap();
        let team = std::env::var("RIVULET_TEST_SIGNED_TEAM").unwrap();
        System.file_signed_by(Path::new(&path), &team).unwrap();
        System.file_hardened(Path::new(&path)).unwrap();
        let other = System
            .file_signed_by(Path::new(&path), "ABCDE12345")
            .unwrap_err();
        assert!(other.contains("SecStaticCodeCheckValidity"), "{other}");
    }
}
