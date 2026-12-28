//! The client passes an open file. The daemon never opens a destination path.
use super::{EngineError, Phase, Updates, files, manifest, now_ms};
use std::{
    fs::File,
    io::{self, Read, Seek, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    sync::Arc,
};

impl Updates {
    pub(super) async fn take(self: &Arc<Self>, destination: File) -> Result<(), EngineError> {
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.copy_ready(destination))
            .await
            .map_err(|e| EngineError::InvalidRequest(e.to_string()))??;
        Ok(())
    }

    fn copy_ready(&self, mut destination: File) -> io::Result<()> {
        let target = destination.metadata()?;
        if !target.is_file() {
            return Err(io::Error::other(
                "update destination must be a regular file",
            ));
        }
        let source = self
            .source
            .as_ref()
            .ok_or_else(|| io::Error::other("no update source"))?;
        let release = {
            let state = self.state.lock().unwrap();
            let missing = || io::Error::other("no verified update is ready");
            let signed = state.record.signed.as_ref().ok_or_else(missing)?;
            let package = source
                .verify(signed, now_ms() / 1000)
                .map_err(io::Error::other)?
                .ok_or_else(missing)?;
            if state.view.phase != Phase::Ready
                || state.view.release.as_ref() != Some(&package.release)
            {
                return Err(missing());
            }
            package.release
        };
        files::prepare(&self.dir)?;
        let path = files::ready(&self.dir, &release);
        let mut input = File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        let meta = input.metadata()?;
        if !meta.is_file() || (meta.dev(), meta.ino()) == (target.dev(), target.ino()) {
            return Err(io::Error::other("invalid update file"));
        }
        destination.set_len(0)?;
        let result = (|| {
            destination.rewind()?;
            let mut hash = rivulet_tls::crypto::Sha256::new();
            let mut buf = vec![0; 128 << 10];
            let mut remaining = release.size;
            while remaining > 0 {
                let size = remaining.min(buf.len() as u64) as usize;
                input.read_exact(&mut buf[..size])?;
                destination.write_all(&buf[..size])?;
                hash.update(&buf[..size]);
                remaining -= size as u64;
            }
            if input.read(&mut buf[..1])? != 0
                || destination.metadata()?.len() != release.size
                || Some(hash.finish()) != manifest::digest(&release.sha256)
            {
                return Err(io::Error::other("update size or SHA-256 mismatch"));
            }
            destination.sync_all()
        })();
        if result.is_err() {
            destination.set_len(0)?;
        }
        result
    }
}
