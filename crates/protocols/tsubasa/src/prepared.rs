//! The packet tunnel cannot allocate the 64 MiB Argon2 workspace. The app
//! prepares one snapshot in its protected App Group cache before starting it.
//! The profile can change independently, so a node must open its own record.
use crate::crypto::Psk;
use rivulet_tls::crypto::{AES_GCM_NONCE_LEN, AES_GCM_TAG_LEN, Aes256Gcm, random, sha256};
use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions},
    io::{self, BufReader, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

const CONTEXT: &[u8] = b"rivulet-ios-tsubasa-psk-v1";
const RECORD: usize = 32 + AES_GCM_TAG_LEN;
type Nonce = [u8; AES_GCM_NONCE_LEN];

fn path(base: &Path) -> io::Result<PathBuf> {
    // SharedPaths.config is <group>/config/config.jsonc even for a named profile.
    let group = base.parent().ok_or(io::ErrorKind::InvalidInput)?;
    Ok(group.join("Library/Caches/rivulet/tsubasa/keys"))
}

// iOS Data Protection guards the cache. Also bind each record to the password
// without putting the password, a stable fingerprint, or a raw PSK on disk.
// A fresh nonce for each snapshot, used once per distinct password.
fn cipher(password: &str, nonce: &Nonce) -> io::Result<Aes256Gcm> {
    let key = Zeroizing::new(sha256(&[CONTEXT, nonce, password.as_bytes()]));
    Aes256Gcm::new(&key[..]).map_err(io::Error::other)
}

pub(crate) fn load(base: &Path, password: &str) -> io::Result<Psk> {
    let path = path(base)?;
    let meta = path.symlink_metadata()?;
    if !meta.is_file() || meta.mode() & 0o777 != 0o600 || meta.nlink() != 1 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let mut file = BufReader::new(File::open(path)?);
    let mut nonce = Nonce::default();
    file.read_exact(&mut nonce)?;
    let mut cipher = cipher(password, &nonce)?;
    let mut key = Zeroizing::new([0; 32]);
    let mut record = [0; RECORD];
    loop {
        match file.read_exact(&mut record) {
            Ok(()) => {
                if cipher
                    .open_to(&nonce, &record, CONTEXT, &mut key[..])
                    .is_ok()
                {
                    return Ok(Psk(key));
                }
            }
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "Tsubasa key not prepared",
                ));
            }
            Err(e) => return Err(e),
        }
    }
}

/// Replace the keys for the selected profile. Only the containing app calls
/// this, off the UI thread, after protecting the cache directory.
pub fn prepare<'a>(base: &Path, passwords: impl IntoIterator<Item = &'a str>) -> io::Result<()> {
    let path = path(base)?;
    let staged = path.with_extension("new");
    // The caller serializes preparations. Remove an interrupted write too.
    remove(&staged)?;
    let passwords = passwords.into_iter().collect::<HashSet<_>>();
    if passwords.is_empty() {
        return remove(&path);
    }
    let write = || {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&staged)?;
        let mut nonce = Nonce::default();
        random(&mut nonce);
        file.write_all(&nonce)?;
        for password in passwords {
            let Ok(psk) = load(base, password).or_else(|_| Psk::derive(password)) else {
                continue;
            };
            let mut record = [0; RECORD];
            cipher(password, &nonce)?
                .seal_to(&nonce, &psk.0[..], CONTEXT, &mut record)
                .map_err(io::Error::other)?;
            file.write_all(&record)?;
        }
        file.sync_all()?;
        fs::rename(&staged, &path)
    };
    if let Err(error) = write() {
        let _ = remove(&staged);
        let _ = remove(&path);
        return Err(error);
    }
    Ok(())
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn snapshot_is_private_and_only_opens_for_current_passwords() {
        let group = tempfile::tempdir().unwrap();
        let base = group.path().join("config");
        let path = path(&base).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let first = "test-only-one";
        let second = "test-only-two";
        assert!(load(&base, first).is_err());
        prepare(&base, [first, first, second]).unwrap();
        assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o600);
        let bytes = fs::read(&path).unwrap();
        assert_eq!(bytes.len(), AES_GCM_NONCE_LEN + 2 * RECORD);
        let expected = Psk::derive(first).unwrap();
        assert!(load(&base, first).unwrap().0 == expected.0);
        assert!(load(&base, second).is_ok());
        assert!(load(&base, "other").is_err());
        assert!(!bytes.windows(first.len()).any(|w| w == first.as_bytes()));
        assert!(!bytes.windows(32).any(|w| w == &expected.0[..]));

        let mut damaged = bytes;
        damaged[AES_GCM_NONCE_LEN] ^= 1;
        fs::write(&path, damaged).unwrap();
        assert_ne!(load(&base, first).is_ok(), load(&base, second).is_ok());
        prepare(&base, [first]).unwrap();
        assert!(load(&base, first).unwrap().0 == expected.0);
        assert!(load(&base, second).is_err());

        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            load(&base, first).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        let staged = path.with_extension("new");
        fs::write(&staged, b"interrupted").unwrap();
        prepare(&base, []).unwrap();
        assert!(!path.exists() && !staged.exists());
    }
}
