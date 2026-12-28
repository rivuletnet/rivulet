//! A path from the control client never authorizes installation.
use super::{Engine, EngineError, Phase, Source, Updates, files, manifest, now_ms};
use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    sync::Arc,
};

/// Expected bytes from the service's authenticated release for this architecture.
#[derive(Clone, Debug)]
pub struct KernelSeal {
    pub(super) size: u64,
    pub(super) hash: [u8; 32],
}

impl KernelSeal {
    /// Maximum number of bytes to copy from an untrusted executable.
    pub fn size(&self) -> u64 {
        self.size
    }

    /// Check the service's private copy, never the original supplied by a client.
    pub fn check(&self, file: &mut File) -> io::Result<()> {
        let meta = file.metadata()?;
        if !meta.is_file() || meta.len() != self.size {
            return Err(io::Error::other("update file size mismatch"));
        }
        let mut hash = rivulet_tls::crypto::Sha256::new();
        let mut buf = vec![0; 128 << 10];
        let mut input = file.take(self.size + 1);
        loop {
            let n = input.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hash.update(&buf[..n]);
        }
        if input.limit() != 1 || hash.finish() != self.hash {
            return Err(io::Error::other("update file SHA-256 mismatch"));
        }
        Ok(())
    }
}

/// An authenticated package. The Windows worker keeps it open until Setup exits.
#[derive(Debug)]
pub struct Installer {
    /// The name in the private update directory.
    pub path: PathBuf,
    /// Verified version to require when the service comes back.
    pub version: String,
    /// Digest in the authenticated manifest, also checked against the file.
    pub sha256: String,
    /// On Windows this prevents writes, deletion and renames.
    pub file: File,
}

impl Updates {
    pub(crate) fn can_install(&self) -> bool {
        self.launch.get().is_some()
    }

    pub(super) fn authenticated(&self) -> io::Result<manifest::Package> {
        let source = self
            .source
            .as_ref()
            .ok_or_else(|| io::Error::other("no update source"))?;
        files::prepare(&self.dir)?;
        let record: super::Record =
            serde_json::from_slice(&fs::read(self.dir.join("state.json"))?)?;
        let signed = record
            .signed
            .ok_or_else(|| io::Error::other("no signed release"))?;
        let package = source
            .verify(&signed, now_ms() / 1000)
            .map_err(io::Error::other)?
            .ok_or_else(|| io::Error::other("no newer release"))?;
        let version = manifest::version(&package.release.version).map_err(io::Error::other)?;
        if record.highest != Some(version)
            || self.state.lock().unwrap().record.highest != Some(version)
        {
            return Err(io::Error::other("the verified release changed"));
        }
        Ok(package)
    }

    pub(super) fn installer(&self) -> io::Result<Installer> {
        let release = self.authenticated()?.release;
        let path = files::ready(&self.dir, &release);
        if !path.symlink_metadata()?.is_file() {
            return Err(io::Error::other("invalid update file"));
        }
        let mut options = File::options();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(1);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW);
        }
        let file = options.open(&path)?;
        #[cfg(not(target_os = "linux"))]
        let mut file = file;
        #[cfg(windows)]
        if rivulet_windows::fs::links(&file)? != 1 || !rivulet_windows::fs::is_private(&path)? {
            return Err(io::Error::other("installer is not private"));
        }
        // On Linux the archive reader must see exactly the bytes we hashed,
        // even if the cache file is modified through another open handle.
        #[cfg(target_os = "linux")]
        let mut file = {
            let mut copy = tempfile::tempfile_in(&self.dir)?;
            io::copy(&mut file.take(release.size + 1), &mut copy)?;
            io::Seek::rewind(&mut copy)?;
            copy
        };
        KernelSeal {
            size: release.size,
            hash: manifest::digest(&release.sha256).unwrap(),
        }
        .check(&mut file)?;
        io::Seek::rewind(&mut file)?;
        Ok(Installer {
            path,
            version: release.version,
            sha256: release.sha256,
            file,
        })
    }

    pub(super) async fn install(self: &Arc<Self>) -> Result<(), EngineError> {
        let start = *self.launch.get().ok_or_else(|| {
            EngineError::Unsupported(
                "installation requires the installed Windows system service".into(),
            )
        })?;
        let this = self.clone();
        tokio::task::spawn_blocking(move || {
            let view = this.status();
            if view.reason_code.is_some() {
                return Err(io::Error::other(
                    "the license changed; run Setup interactively",
                ));
            }
            if view.phase != Phase::Ready {
                return Err(io::Error::other("no verified update is ready"));
            }
            let installer = this.installer();
            let mut state = this.state.lock().unwrap();
            let installer = installer.inspect_err(|e| {
                if state.view.phase == Phase::Ready {
                    state.view.phase = Phase::Failed;
                    state.view.path = None;
                    state.view.error = Some(e.to_string());
                    this.changed(&state.view);
                }
            })?;
            if state.view.phase != Phase::Ready
                || state.view.path.as_deref() != installer.path.to_str()
            {
                return Err(io::Error::other("update changed during verification"));
            }
            start(&installer)
        })
        .await
        .map_err(|e| EngineError::InvalidRequest(e.to_string()))??;
        Ok(())
    }
}

/// Re-open and authenticate the installer from this build’s release source.
pub fn verified_installer(state_dir: &Path) -> io::Result<Installer> {
    Updates::open(state_dir, std::sync::Weak::new(), false, Source::built_in()).installer()
}

impl Engine {
    /// The built-in source has signing keys for this architecture.
    pub fn has_update_source() -> bool {
        Source::built_in().is_some()
    }

    /// Re-authenticate the cached release before replacing the macOS service.
    pub fn kernel_seal(&self) -> io::Result<KernelSeal> {
        self.inner
            .updates
            .authenticated()?
            .kernel
            .ok_or_else(|| io::Error::other("the release has no kernel digest"))
    }

    /// Register the service's installation hook. No path or arguments come from RPC.
    pub fn set_installer(
        &self,
        launch: fn(&Installer) -> io::Result<()>,
        interactive: fn(&rivulet_control::types::AppRelease) -> Option<PathBuf>,
    ) {
        let _ = self.inner.updates.interactive.set(interactive);
        let _ = self.inner.updates.launch.set(launch);
    }
}
