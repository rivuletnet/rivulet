//! Install beside the kernel that owns the running configuration. Offline,
//! the CLI itself is the target. No archive path names a live destination.
use flate2::bufread::GzDecoder;
use rivulet_control::types::{BuildInfo, UpdateResult};
use rustix::fs::{CWD, RenameFlags, renameat_with};
use std::{
    fs::{self, File, Permissions},
    io::{self, BufRead, BufReader, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Command,
};
use tempfile::TempDir;

const MAX_EXPANDED: u64 = 1 << 30;
const MAX_ENTRIES: usize = 8192;

pub fn explain(error: io::Error) -> String {
    if error.kind() == io::ErrorKind::PermissionDenied {
        "permission denied, rerun this command with sudo".into()
    } else {
        error.to_string()
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn unpack(file: impl Read, dir: &Path, limit: u64) -> io::Result<()> {
    let gzip = GzDecoder::new(BufReader::new(file));
    let mut archive = tar::Archive::new(gzip.take(limit + 1));
    let mut root = None;
    let mut remaining = limit;
    // The release contains ordinary GNU tar files and directories. Never
    // interpret extended headers, sparse maps, ownership, mode bits or links.
    for (index, entry) in archive.entries()?.raw(true).enumerate() {
        let mut entry = entry?;
        if index >= MAX_ENTRIES {
            return Err(invalid("too many update entries"));
        }
        let kind = entry.header().entry_type();
        let size = entry.size();
        if !matches!(kind, tar::EntryType::Regular | tar::EntryType::Directory)
            || (kind.is_dir() && size != 0)
            || entry.header().link_name_bytes().is_some()
        {
            return Err(invalid("unsupported update entry"));
        }
        remaining = remaining
            .checked_sub(size)
            .ok_or_else(|| invalid("update too large"))?;
        let bytes = entry.path_bytes();
        let name = std::str::from_utf8(&bytes).map_err(|_| invalid("invalid update path"))?;
        let name = if kind.is_dir() {
            name.strip_suffix('/').unwrap_or(name)
        } else {
            name
        };
        if name.split('/').any(|s| matches!(s, "" | "." | "..")) || name.contains('\\') {
            return Err(invalid("unsafe update path"));
        }
        let (top, relative) = name.split_once('/').unwrap_or((name, ""));
        if root.get_or_insert_with(|| top.to_owned()) != top {
            return Err(invalid("multiple update roots"));
        }
        if matches!(relative, "docs" | "man") && !kind.is_dir() {
            return Err(invalid("invalid documentation directory"));
        }
        let selected =
            relative == "rivulet" || matches!(relative.split('/').next(), Some("docs" | "man"));
        if !selected {
            continue;
        }
        let dest = dir.join(relative);
        if kind.is_dir() {
            fs::create_dir_all(dest)?;
        } else {
            fs::create_dir_all(dest.parent().unwrap())?;
            let mut out = File::create_new(&dest)?;
            if io::copy(&mut entry, &mut out)? != size {
                return Err(invalid("short update entry"));
            }
            let mode = if dest == dir.join("rivulet") {
                0o755
            } else {
                0o644
            };
            out.set_permissions(Permissions::from_mode(mode))?;
            out.sync_all()?;
        }
    }
    // Finish the gzip checksum, allowing only tar's zero padding.
    let mut stream = archive.into_inner();
    let mut pad = [0; 8192];
    loop {
        let count = stream.read(&mut pad)?;
        if count == 0 {
            break;
        }
        if pad[..count].iter().any(|&b| b != 0) {
            return Err(invalid("trailing update data"));
        }
    }
    if stream.limit() == 0 || !stream.into_inner().into_inner().fill_buf()?.is_empty() {
        return Err(invalid("excess update data"));
    }
    if !dir.join("rivulet").is_file() || !dir.join("docs").is_dir() {
        return Err(invalid("update is missing rivulet or docs"));
    }
    Ok(())
}

// Never infer ownership of a sibling directory just from its name. An
// unreadable tree, link or extra entry leaves that entire tree untouched.
fn bundled_docs(live: &Path, new: &Path, name: &str) -> io::Result<bool> {
    if !live.symlink_metadata()?.is_dir() || !new.is_dir() {
        return Ok(false);
    }
    let mut pending = vec![(live.to_owned(), new.to_owned())];
    while let Some((old_dir, new_dir)) = pending.pop() {
        for child in old_dir.read_dir()? {
            let child = child?;
            let dest = new_dir.join(child.file_name());
            let kind = child.file_type()?;
            if kind.is_dir() && dest.is_dir() {
                pending.push((child.path(), dest));
            } else if !kind.is_file() || !dest.is_file() {
                return Ok(false);
            }
        }
    }
    let (page, marker) = match name {
        "docs" => ("index.md", "title: Rivulet 使用手册\n"),
        "man" => ("man1/rivulet.1", "Rivulet proxy kernel:"),
        _ => return Ok(false),
    };
    let mut text = String::new();
    File::open(live.join(page))?
        .take(64 << 10)
        .read_to_string(&mut text)?;
    Ok(text.contains(marker))
}

const CAPABILITY: &str = "security.capability";

fn capabilities(file: &File) -> io::Result<Option<Vec<u8>>> {
    let mut bytes = [0; 64];
    match rustix::fs::fgetxattr(file, CAPABILITY, &mut bytes[..]) {
        Ok(n) => Ok(Some(bytes[..n].to_vec())),
        Err(rustix::io::Errno::NODATA | rustix::io::Errno::NOTSUP) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn preserve_access(exe: &Path, staged: &Path) -> io::Result<()> {
    let old = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(exe)?;
    let meta = old.metadata()?;
    if !meta.is_file() {
        return Err(invalid("unexpected program path"));
    }
    let expected = capabilities(&old)?;
    let new = File::open(staged)?;
    // Changing the owner can clear file capabilities. Set them last and
    // verify the result before the first exchange.
    let owner = |m: &fs::Metadata| (m.uid(), m.gid());
    if owner(&new.metadata()?) != owner(&meta) {
        std::os::unix::fs::fchown(&new, Some(meta.uid()), Some(meta.gid()))?;
    }
    new.set_permissions(Permissions::from_mode(meta.mode() & 0o777))?;
    if let Some(bytes) = &expected {
        rustix::fs::fsetxattr(&new, CAPABILITY, bytes, rustix::fs::XattrFlags::empty())?;
    }
    if owner(&new.metadata()?) != owner(&meta) || capabilities(&new)? != expected {
        return Err(io::Error::other("metadata verification failed"));
    }
    new.sync_all()
}

// Each exchange leaves the original reachable under the staging name. A
// failed handover exchanges the same names back, including nonempty trees.
pub struct Replacement {
    work: Option<TempDir>,
    moved: Vec<(PathBuf, PathBuf)>,
    directory: File,
}

impl Replacement {
    fn begin(exe: &Path) -> io::Result<Self> {
        let dir = exe
            .parent()
            .ok_or_else(|| invalid("no program directory"))?;
        if crate::paths::is_root()
            && let Some(bad) = rivulet_engine::unsafe_config_dir(dir)?
        {
            return Err(io::Error::other(rivulet_engine::unsafe_dir_reason(&bad)));
        }
        let directory = File::open(dir)?;
        directory.try_lock().map_err(io::Error::other)?;
        let work = tempfile::Builder::new()
            .prefix(".rivulet-update-")
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in(dir)?;
        Ok(Self {
            work: Some(work),
            moved: Vec::new(),
            directory,
        })
    }

    fn stage(&self) -> &Path {
        self.work.as_ref().unwrap().path()
    }

    fn replace(&mut self, exe: &Path) -> io::Result<()> {
        preserve_access(exe, &self.stage().join("rivulet")).map_err(|e| {
            io::Error::other(format!(
                "cannot preserve program owner or security.capability: {}",
                explain(e)
            ))
        })?;
        for name in ["docs", "man", "rivulet"] {
            let new = self.stage().join(name);
            let live = if name == "rivulet" {
                exe.to_owned()
            } else {
                let path = exe.with_file_name(name);
                if !bundled_docs(&path, &new, name).unwrap_or(false) {
                    continue;
                }
                path
            };
            renameat_with(CWD, &new, CWD, &live, RenameFlags::EXCHANGE)?;
            self.moved.push((new, live));
        }
        self.directory.sync_all()
    }

    pub fn commit(mut self) {
        self.moved.clear();
    }
}

impl Drop for Replacement {
    fn drop(&mut self) {
        for (new, live) in self.moved.drain(..).rev() {
            if let Err(e) = renameat_with(CWD, &live, CWD, &new, RenameFlags::EXCHANGE) {
                let backup = self.work.take().unwrap().keep();
                tracing::error!(
                    "cannot restore {}: {e}, backup at {}",
                    live.display(),
                    backup.display()
                );
                break;
            }
        }
        let _ = self.directory.sync_all();
    }
}

pub fn install(state: &Path, exe: &Path, requested: &str) -> io::Result<Replacement> {
    let mut change = Replacement::begin(exe)?;
    let package = rivulet_engine::verified_installer(state)?;
    if package.path != Path::new(requested) {
        return Err(invalid("verified update changed"));
    }
    unpack(package.file, change.stage(), MAX_EXPANDED)?;
    let output = Command::new(change.stage().join("rivulet"))
        .args(["version", "--json"])
        .output()?;
    if !output.status.success()
        || !serde_json::from_slice::<BuildInfo>(&output.stdout)
            .is_ok_and(|b| b.version == package.version)
    {
        return Err(invalid("new kernel did not report the signed version"));
    }
    change.replace(exe)?;
    Ok(change)
}

pub fn offline(state: &Path, requested: &str) -> io::Result<UpdateResult> {
    let exe = std::env::current_exe()?.canonicalize()?;
    install(state, &exe, requested)?.commit();
    Ok(UpdateResult {
        installed: exe.display().to_string(),
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::GzEncoder};

    fn archive(extra: &str, kind: u8) -> Vec<u8> {
        let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
        for (path, ty) in [
            ("release/rivulet", b'0'),
            ("release/docs/index.md", b'0'),
            ("release/examples/config", b'0'),
            (extra, kind),
        ] {
            let mut h = tar::Header::new_gnu();
            h.as_mut_bytes()[..path.len()].copy_from_slice(path.as_bytes());
            h.set_entry_type(tar::EntryType::new(ty));
            h.set_size(3);
            h.set_mode(0o6777);
            h.set_cksum();
            tar.append(&h, &b"new"[..]).unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn unsafe_entries_cannot_escape_or_change_the_live_tree() {
        for (name, ty) in [
            ("/tmp/rivulet", b'0'),
            ("release/docs/../../outside", b'0'),
            ("release/rivulet", b'0'),
            ("other/docs/file", b'0'),
            ("release/docs/a", b'1'),
            ("release/docs/b", b'2'),
            ("release/docs/c", b'3'),
            ("release/docs/d", b'4'),
            ("release/docs/e", b'6'),
            ("release/docs/f", b'x'),
            ("release/docs/g", b'S'),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let exe = dir.path().join("rivulet");
            fs::write(&exe, b"old").unwrap();
            let change = Replacement::begin(&exe).unwrap();
            assert!(
                unpack(&archive(name, ty)[..], change.stage(), MAX_EXPANDED).is_err(),
                "{name} {ty}"
            );
            assert!(!dir.path().join("outside").exists());
            assert_eq!(fs::read(exe).unwrap(), b"old");
        }
    }

    #[test]
    fn interrupted_corrupt_and_oversized_archives_are_rejected() {
        let mut data = archive("release/LICENSE", b'0');
        let size = data.len();
        for (end, limit) in [(size - 1, MAX_EXPANDED), (size, 1500)] {
            let dir = tempfile::tempdir().unwrap();
            assert!(unpack(&data[..end], dir.path(), limit).is_err());
        }
        data[size - 8] ^= 1;
        let dir = tempfile::tempdir().unwrap();
        assert!(unpack(&data[..], dir.path(), MAX_EXPANDED).is_err());
    }

    fn program(dir: &Path) -> PathBuf {
        let exe = dir.join("renamed");
        fs::write(&exe, b"old").unwrap();
        fs::set_permissions(&exe, Permissions::from_mode(0o750)).unwrap();
        exe
    }

    fn staged(exe: &Path) -> Replacement {
        let change = Replacement::begin(exe).unwrap();
        unpack(
            &archive("release/man/man1/rivulet.1", b'0')[..],
            change.stage(),
            MAX_EXPANDED,
        )
        .unwrap();
        change
    }

    const DOCS: &str = include_str!("../../../docs/index.md");
    const MAN: &str = ".TH rivulet 1\n.SH NAME\nrivulet \\- Rivulet proxy kernel: `rivulet run`";

    #[test]
    fn only_bundled_trees_are_exchanged_and_rolled_back_on_failure() {
        let dir = tempfile::tempdir().unwrap();
        let exe = program(dir.path());
        let page = dir.path().join("docs/index.md");
        let man = dir.path().join("man/man1/rivulet.1");
        fs::create_dir_all(page.parent().unwrap()).unwrap();
        fs::create_dir_all(man.parent().unwrap()).unwrap();
        fs::write(&page, DOCS).unwrap();
        fs::write(&man, MAN).unwrap();
        for commit in [false, true] {
            let mut change = staged(&exe);
            assert!(Replacement::begin(&exe).is_err());
            change.replace(&exe).unwrap();
            assert_eq!(fs::read(&exe).unwrap(), b"new");
            assert_eq!(fs::metadata(&exe).unwrap().mode() & 0o7777, 0o750);
            assert_eq!(fs::read(&page).unwrap(), b"new");
            assert_eq!(fs::read(&man).unwrap(), b"new");
            assert!(!dir.path().join("examples").exists());
            if commit {
                change.commit();
                assert_eq!(fs::read(&exe).unwrap(), b"new");
                assert_eq!(fs::read(&man).unwrap(), b"new");
            } else {
                drop(change);
                assert_eq!(fs::read(&exe).unwrap(), b"old");
                assert_eq!(fs::read_to_string(&page).unwrap(), DOCS);
                assert_eq!(fs::read_to_string(&man).unwrap(), MAN);
            }
        }
    }

    #[test]
    fn never_create_docs_or_replace_user_files_links_or_augmented_trees() {
        let dir = tempfile::tempdir().unwrap();
        let exe = program(dir.path());
        let install = || {
            let mut change = staged(&exe);
            change.replace(&exe).unwrap();
            change.commit();
            assert_eq!(fs::read(&exe).unwrap(), b"new");
        };
        let docs = dir.path().join("docs");
        let man = dir.path().join("man");
        install();
        assert!(!docs.exists() && !man.exists());
        fs::create_dir(&docs).unwrap();
        fs::write(docs.join("index.md"), b"my project").unwrap();
        fs::write(&man, b"my command").unwrap();
        install();
        assert_eq!(fs::read(docs.join("index.md")).unwrap(), b"my project");
        assert_eq!(fs::read(&man).unwrap(), b"my command");
        fs::write(docs.join("index.md"), DOCS).unwrap();
        fs::write(docs.join("private"), b"keep").unwrap();
        fs::remove_file(&man).unwrap();
        std::os::unix::fs::symlink(&docs, &man).unwrap();
        install();
        assert_eq!(fs::read_link(&man).unwrap(), docs);
        assert_eq!(fs::read(docs.join("private")).unwrap(), b"keep");
        assert_eq!(fs::read_to_string(docs.join("index.md")).unwrap(), DOCS);
    }

    #[test]
    #[ignore = "needs root and setcap in the Linux test VM"]
    fn preserves_non_root_owner_and_file_capabilities() {
        let dir = tempfile::tempdir().unwrap();
        let exe = program(dir.path());
        std::os::unix::fs::chown(&exe, Some(65534), Some(65534)).unwrap();
        assert!(
            Command::new("setcap")
                .arg("cap_net_admin=ep")
                .arg(&exe)
                .status()
                .unwrap()
                .success()
        );
        let original = capabilities(&File::open(&exe).unwrap()).unwrap().unwrap();
        let mut change = staged(&exe);
        change.replace(&exe).unwrap();
        change.commit();
        let file = File::open(&exe).unwrap();
        let meta = file.metadata().unwrap();
        assert_eq!((meta.uid(), meta.gid()), (65534, 65534));
        assert_eq!(capabilities(&file).unwrap().unwrap(), original);
        assert_eq!(fs::read(exe).unwrap(), b"new");
    }
}
