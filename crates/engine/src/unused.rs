//! Downloads that no configuration here refers to any more: the cache files
//! of rule sets, subscriptions and providers taken out of every
//! configuration.
use crate::{engine::Inner, layers::FileLayer, managed, remote, subscriptions};
use rivulet_config::Config;
use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

/// How long a download stays after it was last written. A configuration
/// started from another directory with the same cache is not known here, and
/// one that was taken back finds its downloads again.
const UNUSED_FOR: Duration = Duration::from_secs(30 * 86_400);
/// How often to look, when something is checked for updates anyway.
const EVERY: Duration = Duration::from_secs(86_400);

/// The file without its extensions: what a download, its metadata and its
/// failure have in common.
fn key(path: &Path) -> PathBuf {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    path.with_file_name(name.split('.').next().unwrap_or_default())
}

/// The downloads `config` refers to, by [`key`].
fn uses(config: &Config, cache: &Path) -> impl Iterator<Item = PathBuf> {
    let sets = remote::remote_sets(config)
        .map(|(_, remote, format)| remote::data_path(cache, remote, format));
    let subscriptions = config
        .subscriptions()
        .iter()
        .filter_map(|(tag, settings)| subscriptions::cache_path(cache, tag, &settings.source));
    let managed = config
        .managed()
        .map(|source| managed::cache_path(cache, source));
    let paths: Vec<_> = sets.chain(subscriptions).chain(managed).collect();
    paths.into_iter().map(|path| key(&path))
}

/// Those of a file, with what its provider sent: only the file itself names
/// the provider.
fn of_file(file: &FileLayer, cache: &Path) -> impl Iterator<Item = PathBuf> {
    uses(&file.config, cache).chain(uses(file.local(), cache))
}

/// The downloads written before `limit` and not since, by [`key`].
fn old(cache: &Path, limit: SystemTime) -> io::Result<HashMap<PathBuf, Vec<PathBuf>>> {
    let mut found: HashMap<PathBuf, (bool, Vec<PathBuf>)> = HashMap::new();
    for name in [
        remote::DIRECTORY,
        subscriptions::DIRECTORY,
        managed::DIRECTORY,
    ] {
        let files = match fs::read_dir(cache.join(name)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            files => files?,
        };
        for file in files {
            let file = file?;
            let metadata = file.metadata()?;
            if !metadata.is_file() {
                continue;
            }
            let path = file.path();
            let group = found.entry(key(&path)).or_insert((true, Vec::new()));
            group.0 &= metadata.modified()? < limit;
            group.1.push(path);
        }
    }
    let old = found.into_iter().filter(|(_, (old, _))| *old);
    Ok(old.map(|(key, (_, files))| (key, files)).collect())
}

impl Inner {
    /// [`Self::remove_unused_downloads`], once a day.
    pub(crate) async fn tidy_downloads(&self, last: &mut Option<Instant>) {
        if last.is_none_or(|last| last.elapsed() >= EVERY) {
            *last = Some(Instant::now());
            // Nothing is removed unless all of them can be read.
            let _ = self.remove_unused_downloads().await;
        }
    }

    async fn remove_unused_downloads(&self) -> Result<(), crate::EngineError> {
        let cache = &self.env.options.cache_dir;
        let Some(limit) = SystemTime::now().checked_sub(UNUSED_FOR) else {
            return Ok(());
        };
        // No configuration changes meanwhile.
        let ctl = self.control.lock().await;
        let mut old = old(cache, limit)?;
        let mut used: HashSet<PathBuf> = HashSet::new();
        used.extend(uses(self.snapshot.load().config(), cache));
        used.extend(of_file(&ctl.layers.file, cache));
        old.retain(|key, _| !used.contains(key));
        if old.is_empty() {
            return Ok(());
        }
        if self.env.options.config_file.is_some() {
            let stored = self.stored()?;
            for name in stored.catalog.names()? {
                // The startup file need not be there.
                if !stored.catalog.path(&name).try_exists()? {
                    continue;
                }
                let layers = stored.open(&name).await?;
                used.extend(of_file(&layers.file, cache));
            }
        }
        old.retain(|key, _| !used.contains(key));
        for path in old.into_values().flatten() {
            let _ = fs::remove_file(path);
        }
        Ok(())
    }
}
