use super::manifest::{AGENT, Package, digest};
use crate::download::Road;
use rivulet_control::types::AppRelease;
use rivulet_core::tag::Tag;
use rivulet_tls::crypto::Sha256;
use std::{
    fs, io,
    path::{Path, PathBuf},
};
use tokio::io::AsyncReadExt;

pub(super) fn prepare(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt};
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
        let meta = dir.symlink_metadata()?;
        if !meta.is_dir()
            || meta.mode() & 0o077 != 0
            || meta.uid() != rustix::process::geteuid().as_raw()
        {
            return Err(io::Error::other("update directory is not private"));
        }
    }
    #[cfg(windows)]
    {
        rivulet_windows::fs::create_private_dir(dir)?;
        if !dir.symlink_metadata()?.is_dir() || !rivulet_windows::fs::is_private(dir)? {
            return Err(io::Error::other("update directory is not private"));
        }
    }
    Ok(())
}

pub(super) fn available(dir: &Path) -> io::Result<u64> {
    #[cfg(unix)]
    {
        let stat = rustix::fs::statvfs(dir)?;
        Ok(stat.f_bavail.saturating_mul(stat.f_frsize))
    }
    #[cfg(windows)]
    rivulet_windows::fs::free_space(dir)
}

fn partial(dir: &Path, release: &AppRelease) -> PathBuf {
    dir.join(format!("{}.part", release.sha256))
}

pub(super) fn ready(dir: &Path, release: &AppRelease) -> PathBuf {
    dir.join(format!("verified-{}", release.filename))
}

pub(super) fn tidy(dir: &Path, keep: Option<&AppRelease>) -> io::Result<()> {
    for item in fs::read_dir(dir)? {
        let item = item?;
        let name = item.file_name();
        let name = name.to_string_lossy();
        if (name.ends_with(".part") || name.starts_with("verified-"))
            && !keep.is_some_and(|r| item.path() == partial(dir, r) || item.path() == ready(dir, r))
        {
            fs::remove_file(item.path())?;
        }
    }
    Ok(())
}

async fn verified(path: &Path, release: &AppRelease) -> io::Result<bool> {
    let meta = tokio::fs::symlink_metadata(path).await?;
    if !meta.is_file() || meta.len() != release.size {
        return Ok(false);
    }
    let mut file = tokio::fs::File::open(path).await?;
    let mut hash = Sha256::new();
    let mut bytes = vec![0; 128 << 10];
    let mut remaining = release.size;
    while remaining > 0 {
        let n = file.read(&mut bytes).await?;
        if n == 0 || n as u64 > remaining {
            return Ok(false);
        }
        remaining -= n as u64;
        hash.update(&bytes[..n]);
    }
    Ok(Some(hash.finish()) == digest(&release.sha256))
}

pub(super) async fn existing(dir: &Path, release: &AppRelease) -> io::Result<Option<PathBuf>> {
    let path = ready(dir, release);
    match verified(&path, release).await {
        Ok(true) => return Ok(Some(path)),
        Ok(false) => fs::remove_file(path)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    Ok(None)
}

pub(super) async fn download(
    dir: &Path,
    package: &Package,
    road: Road<'_>,
    tag: &Tag,
    free: u64,
    progress: impl Fn(u64) + Send + Sync + 'static,
) -> io::Result<PathBuf> {
    let release = &package.release;
    let part = partial(dir, release);
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let file = options
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&part)?;
    file.try_lock().map_err(io::Error::other)?;
    let meta = file.metadata()?;
    if !meta.is_file() || !part.symlink_metadata()?.is_file() {
        return Err(io::Error::other("invalid partial update file"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 || meta.uid() != rustix::process::geteuid().as_raw() {
            return Err(io::Error::other("unsafe partial update file"));
        }
    }
    #[cfg(windows)]
    if rivulet_windows::fs::links(&file)? != 1 {
        return Err(io::Error::other("unsafe partial update file"));
    }
    let offset = meta.len();
    if offset < release.size {
        if free < release.size - offset {
            return Err(io::Error::new(
                io::ErrorKind::StorageFull,
                "not enough disk space for update",
            ));
        }
        progress(offset);
        road.client(tag, release.size as usize, AGENT)
            .resume(&package.url, file, offset as usize, progress)
            .await
            .map_err(io::Error::other)?;
    } else {
        drop(file);
    }
    if !verified(&part, release).await? {
        fs::remove_file(part)?;
        return Err(io::Error::other("update size or SHA-256 mismatch"));
    }
    let dest = ready(dir, release);
    fs::rename(part, &dest)?;
    rivulet_core::fs::sync_dir(dir)?;
    Ok(dest)
}
