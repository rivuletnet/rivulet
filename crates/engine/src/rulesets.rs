//! Rule-set files: reading, compiling and change detection, and the file
//! fingerprints shared with the files components use. A remote rule set is
//! read from its cache file (see [`crate::remote`]).
use crate::stamp::{FileStamp, open_named};
use rivulet_config::{
    Config,
    rules::{RuleSetFormat, RuleSetSource},
};
use rivulet_core::tag::Tag;
use rivulet_route::{RuleSet, Table};
use std::{
    collections::BTreeMap,
    hash::{DefaultHasher, Hasher},
    io::{BufRead, Read},
    path::{Path, PathBuf},
    sync::Arc,
};

/// The most a file a component reads whole may hold, such as a certificate.
const MOST_NAMED: u64 = 16 << 20;

/// What a file looked like when it was last read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Fingerprint {
    pub path: PathBuf,
    stamp: FileStamp,
    /// Whether a later write is sure to show in the stamp.
    settled: bool,
    pub content: u64,
}
impl Fingerprint {
    /// Whether the file is still the one read.
    pub fn is_current(&self) -> std::io::Result<bool> {
        Ok(FileStamp::at(&self.path)? == self.stamp)
    }

    /// Whether the file has the content that was read, even if written since.
    pub async fn has_same_content(&self) -> std::io::Result<bool> {
        if self.is_current()? {
            return Ok(true);
        }
        Ok(self.recheck(&self.path).await?.is_some())
    }

    /// Reopen by name, including after a rename, taking the new identity
    /// and the hash from the same file. Recent writes can share a stamp.
    async fn recheck(&self, path: &Path) -> std::io::Result<Option<Self>> {
        let path = path.to_owned();
        let len = self.stamp.len;
        let now = tokio::task::spawn_blocking(move || {
            let file = Hashed::open(path)?;
            (file.stamp.len == len).then(|| file.finish()).transpose()
        })
        .await
        .map_err(std::io::Error::other)??;
        Ok(now.filter(|now| now.content == self.content && now.stamp.len == len))
    }

    /// Reads the file at `path`, returning its content and fingerprint.
    pub async fn read(path: PathBuf) -> std::io::Result<(Self, Vec<u8>)> {
        // Take the identity and bytes from one open file across atomic replacements.
        tokio::task::spawn_blocking(move || {
            let mut file = Hashed::open(path)?;
            let mut bytes = Vec::new();
            (&mut file).take(MOST_NAMED + 1).read_to_end(&mut bytes)?;
            if bytes.len() as u64 > MOST_NAMED {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::FileTooLarge,
                    format!("larger than {} MiB", MOST_NAMED >> 20),
                ));
            }
            Ok((file.finish()?, bytes))
        })
        .await
        .map_err(std::io::Error::other)?
    }
}

/// A file read a piece at a time, with its fingerprint at the end.
struct Hashed {
    path: PathBuf,
    file: std::fs::File,
    stamp: FileStamp,
    settled: bool,
    piece: Vec<u8>,
    used: usize,
    filled: usize,
    len: u64,
    hasher: DefaultHasher,
}
impl Hashed {
    fn open(path: PathBuf) -> std::io::Result<Self> {
        let now = std::time::SystemTime::now();
        let file = open_named(&path)?;
        let stamp = FileStamp::of(&file)?;
        Ok(Self {
            stamp,
            settled: stamp.settled(now),
            path,
            file,
            piece: vec![0; 64 << 10],
            used: 0,
            filled: 0,
            len: 0,
            hasher: DefaultHasher::new(),
        })
    }
    /// The fingerprint, after reading what is left.
    fn finish(mut self) -> std::io::Result<Fingerprint> {
        loop {
            let left = self.fill_buf()?.len();
            if left == 0 {
                break;
            }
            self.consume(left);
        }
        // Grown while it was read: not what the stamp describes.
        self.stamp.len = self.len;
        Ok(Fingerprint {
            path: self.path,
            stamp: self.stamp,
            settled: self.settled,
            content: self.hasher.finish(),
        })
    }
}
impl BufRead for Hashed {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        if self.used == self.filled {
            // Whole pieces, so the same content is always hashed the same way.
            (self.used, self.filled) = (0, 0);
            while self.filled < self.piece.len() {
                match self.file.read(&mut self.piece[self.filled..]) {
                    Ok(0) => break,
                    Ok(n) => self.filled += n,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(e) => return Err(e),
                }
            }
            self.len += self.filled as u64;
            self.hasher.write(&self.piece[..self.filled]);
        }
        Ok(&self.piece[self.used..self.filled])
    }
    fn consume(&mut self, n: usize) {
        self.used += n;
    }
}
impl Read for Hashed {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let mut data = self.fill_buf()?;
        let n = data.read(out)?;
        self.consume(n);
        Ok(n)
    }
}

/// Whether two files have the same content.
pub(crate) fn same_content(a: &Path, b: &Path) -> std::io::Result<bool> {
    let (mut a, mut b) = (std::fs::File::open(a)?, std::fs::File::open(b)?);
    if a.metadata()?.len() != b.metadata()?.len() {
        return Ok(false);
    }
    let mut pieces = [vec![0; 32 << 10], vec![0; 32 << 10]];
    loop {
        let n = a.read(&mut pieces[0])?;
        if n == 0 {
            return Ok(true);
        }
        let [one, other] = &mut pieces;
        b.read_exact(&mut other[..n])?;
        if one[..n] != other[..n] {
            return Ok(false);
        }
    }
}

/// Why a rule-set file cannot be used.
#[derive(Debug)]
pub(crate) enum Unusable {
    Read(std::io::Error),
    Content(rivulet_route::Error),
}
impl std::fmt::Display for Unusable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Read(e) => e.fmt(f),
            Self::Content(e) => e.fmt(f),
        }
    }
}

#[cfg(test)]
thread_local! {
    pub(crate) static PARSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Reads and checks a rule set, which may take `memory` bytes.
pub(crate) async fn read_rule_set(
    path: PathBuf,
    format: RuleSetFormat,
    memory: usize,
) -> Result<(Fingerprint, RuleSet), Unusable> {
    // One at a time: what reading takes beside the result is not multiplied.
    static READING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = READING.lock().await;
    #[cfg(test)]
    PARSES.set(PARSES.get() + 1);
    tokio::task::spawn_blocking(move || {
        let mut file = Hashed::open(path).map_err(Unusable::Read)?;
        let set = RuleSet::read(format, &mut file, memory).map_err(Unusable::Content)?;
        Ok((file.finish().map_err(Unusable::Read)?, set))
    })
    .await
    .map_err(|e| Unusable::Read(std::io::Error::other(e)))?
}

/// The memory all rule sets together may take, of what a process with a hard
/// limit has. A change needs twice this when every rule set is replaced; an
/// unchanged one is shared.
pub(crate) fn allowance(memory_limit: Option<u64>) -> usize {
    memory_limit.map_or(usize::MAX, |limit| (limit / 4) as usize)
}
/// What `sets` leave of it.
pub(crate) fn left<'a>(all: usize, sets: impl IntoIterator<Item = &'a RuleSet>) -> usize {
    sets.into_iter()
        .fold(all, |left, set| left.saturating_sub(set.memory()))
}

/// Both compiled policies, the parsed rule sets (DNS group `accept`
/// conditions compile against them) and the fingerprints of their files.
#[derive(Debug)]
pub(crate) struct Compiled {
    pub route: Table,
    pub dns: Table,
    pub sets: Arc<BTreeMap<Tag, RuleSet>>,
    /// Files behind the sets; a remote rule set without a usable cache
    /// file has none.
    pub files: BTreeMap<Tag, Fingerprint>,
    /// Downloaded rule sets left empty, because they take too much memory.
    pub refused: Vec<(Tag, String)>,
    /// Item counts of each rule set.
    pub entries: Arc<BTreeMap<Tag, rivulet_route::RuleSetItems>>,
}
impl Compiled {
    /// Rule sets with a new file, new file contents or a new interpretation.
    pub fn changed(
        &self,
        known: &BTreeMap<Tag, Fingerprint>,
        old_config: &Config,
        new_config: &Config,
    ) -> Vec<Tag> {
        new_config
            .route()
            .rule_sets
            .iter()
            .filter(|(tag, set)| {
                old_config
                    .route()
                    .rule_sets
                    .get(*tag)
                    .is_some_and(|old| old.format != set.format)
                    || self.files.get(*tag).is_some_and(|print| {
                        known.get(*tag).is_none_or(|old| {
                            old.content != print.content || old.path != print.path
                        })
                    })
            })
            .map(|(tag, _)| tag.clone())
            .collect()
    }
}

impl crate::engine::Inner {
    pub(crate) fn warn_partial_rule_set(&self, tag: &Tag, sets: &BTreeMap<Tag, RuleSet>) {
        if let Some(set) = sets.get(tag)
            && let Some(report) = set.import_report()
            && !report.skipped.is_empty()
        {
            self.publish(rivulet_control::Event::ResourceProblem(
                rivulet_control::ResourceProblem::RulesSkipped {
                    name: tag.to_string(),
                    recognized: set.rules() as u64,
                    skipped: report.skipped.clone(),
                    no_resolve: report.no_resolve,
                },
            ));
        }
    }
}

/// Resolves a configured path against the configuration directory, if any.
pub(crate) fn resolve(base: Option<&Path>, path: impl AsRef<Path>) -> PathBuf {
    let path = path.as_ref();
    match base {
        Some(base) if path.is_relative() => base.join(path),
        _ => path.to_path_buf(),
    }
}

/// Why [`compile`] failed, with the rule set at fault and how, when one
/// is.
#[derive(Debug)]
pub(crate) struct CompileError {
    pub rule_set: Option<(Tag, rivulet_control::RuleSetErrorKind)>,
    pub message: String,
}
impl From<CompileError> for String {
    fn from(e: CompileError) -> Self {
        e.message
    }
}

/// The one download being installed. Never queued behind another parse.
pub(crate) struct Verified {
    pub tag: Tag,
    pub format: RuleSetFormat,
    pub path: PathBuf,
    pub print: Fingerprint,
    pub set: RuleSet,
}

impl Verified {
    async fn reuse(
        self,
        tag: &Tag,
        path: &Path,
        format: RuleSetFormat,
        memory: usize,
    ) -> Option<(Fingerprint, RuleSet)> {
        if self.tag != *tag
            || self.format != format
            || self.path != path
            || self.set.memory() > memory
        {
            return None;
        }
        let print = self.print.recheck(path).await.ok()??;
        (self.print.stamp.same_file(&print.stamp) && print.is_current().ok()?)
            .then_some((print, self.set))
    }
}

/// Parsed resources, before compiling the policies which use them.
#[derive(Default)]
pub(crate) struct Loaded {
    sets: BTreeMap<Tag, RuleSet>,
    pub files: BTreeMap<Tag, Fingerprint>,
    pub refused: Vec<(Tag, String)>,
}

/// Where rule sets are, and what there is already.
#[derive(Clone, Copy)]
pub(crate) struct Place<'a> {
    pub base: Option<&'a Path>,
    /// Of downloaded rule sets, which are empty without it.
    pub cache: Option<&'a Path>,
    /// What all of them together may take ([`allowance`]).
    pub memory: usize,
    /// The files and the snapshot in use: what did not change is shared.
    pub known: Option<(&'a BTreeMap<Tag, Fingerprint>, &'a crate::Snapshot)>,
}
impl Place<'_> {
    async fn known(
        &self,
        tag: &Tag,
        path: &Path,
        format: RuleSetFormat,
    ) -> Option<(Fingerprint, RuleSet)> {
        let (files, snapshot) = self.known?;
        let old = snapshot.config.route().rule_sets.get(tag)?;
        let print = files.get(tag)?;
        if old.format != format || print.path != path || !print.is_current().ok()? {
            return None;
        }
        let print = if print.settled {
            print.clone()
        } else if matches!(old.source, RuleSetSource::Remote(_)) {
            // A second update may immediately follow the first.
            print.recheck(path).await.ok()??
        } else {
            return None;
        };
        Some((print, snapshot.sets.get(tag)?.clone()))
    }
}

impl Loaded {
    /// What is left of the memory for rule sets.
    pub fn left(&self, all: usize) -> usize {
        left(all, self.sets.values())
    }

    pub async fn read(config: &Config, place: Place<'_>) -> Result<Self, CompileError> {
        Self::read_with(config, place, None).await
    }

    pub async fn read_with(
        config: &Config,
        place: Place<'_>,
        mut verified: Option<Verified>,
    ) -> Result<Self, CompileError> {
        use rivulet_control::RuleSetErrorKind::{InvalidContent, Read, TooLarge};
        let mut loaded = Self::default();
        let mut unread = Vec::new();
        // What stays is counted before anything new.
        for (tag, set) in &config.route().rule_sets {
            let path = match (&set.source, place.cache) {
                (RuleSetSource::Local { path }, _) => resolve(place.base, path),
                (RuleSetSource::Remote(remote), Some(cache)) => {
                    crate::remote::data_path(cache, remote, set.format)
                }
                (RuleSetSource::Remote(_), None) => {
                    loaded.sets.insert(tag.clone(), RuleSet::empty());
                    continue;
                }
            };
            if let Some((print, known)) = place.known(tag, &path, set.format).await {
                loaded.files.insert(tag.clone(), print);
                loaded.sets.insert(tag.clone(), known);
            } else if matches!(set.source, RuleSetSource::Remote(_)) && !path.exists() {
                loaded.sets.insert(tag.clone(), RuleSet::empty());
            } else {
                unread.push((tag, set, path));
            }
        }
        // Respect the original file order and memory allowance. If an
        // earlier file also changed, release the download before parsing it.
        for (tag, set, path) in unread {
            if matches!(set.source, RuleSetSource::Remote(_)) {
                if let Some(message) = loaded
                    .read_remote(tag, path, set.format, place.memory, verified.take())
                    .await
                {
                    loaded.refused.push((tag.clone(), message));
                }
                continue;
            }
            drop(verified.take());
            let (print, parsed) =
                read_rule_set(path.clone(), set.format, loaded.left(place.memory))
                    .await
                    .map_err(|e| {
                        let (kind, message) = match e {
                            Unusable::Read(e) => (Read, format!("{}: {e}", path.display())),
                            Unusable::Content(e) if e.is_too_large() => (TooLarge, e.to_string()),
                            Unusable::Content(e) => (InvalidContent, e.to_string()),
                        };
                        CompileError {
                            rule_set: Some((tag.clone(), kind)),
                            message: format!("rule set '{tag}': {message}"),
                        }
                    })?;
            loaded.files.insert(tag.clone(), print);
            loaded.sets.insert(tag.clone(), parsed);
        }
        Ok(loaded)
    }

    /// Reads a downloaded rule set, or leaves it empty. Returns the
    /// reason if the set was refused for lack of memory.
    pub async fn read_remote(
        &mut self,
        tag: &Tag,
        path: PathBuf,
        format: RuleSetFormat,
        memory: usize,
        verified: Option<Verified>,
    ) -> Option<String> {
        self.sets.remove(tag);
        self.files.remove(tag);
        let left = self.left(memory);
        if let Some(verified) = verified
            && let Some((print, parsed)) = verified.reuse(tag, &path, format, left).await
        {
            self.files.insert(tag.clone(), print);
            self.sets.insert(tag.clone(), parsed);
            return None;
        }
        let mut refused = None;
        let parsed = match read_rule_set(path, format, left).await {
            Ok((print, parsed)) => {
                self.files.insert(tag.clone(), print);
                parsed
            }
            Err(Unusable::Content(e)) if e.is_too_large() => {
                refused = Some(e.to_string());
                RuleSet::empty()
            }
            Err(_) => RuleSet::empty(),
        };
        self.sets.insert(tag.clone(), parsed);
        refused
    }

    pub fn compile(self, config: &Config) -> Result<Compiled, CompileError> {
        let Loaded {
            files,
            sets,
            refused,
        } = self;
        let unattributed = |message: String| CompileError {
            rule_set: None,
            message,
        };
        let route = if config.awaits_source() {
            Table::pending_managed()
        } else {
            Table::traffic(&config.route().policy, &sets)
                .map_err(|e| unattributed(format!("route: {e}")))?
        };
        let dns = Table::dns(&config.dns().policy, &sets)
            .map_err(|e| unattributed(format!("dns: {e}")))?;
        let route = route.with_tailnets(config, &config.route().policy, true);
        let dns = dns.with_tailnets(config, &config.dns().policy, false);
        let entries = sets.iter().map(|(t, s)| (t.clone(), s.items())).collect();
        Ok(Compiled {
            route,
            dns,
            sets: Arc::new(sets),
            files,
            refused,
            entries: Arc::new(entries),
        })
    }
}

pub(crate) async fn compile(config: &Config, place: Place<'_>) -> Result<Compiled, CompileError> {
    Loaded::read(config, place).await?.compile(config)
}

/// Whether any file has been replaced or its metadata changed since loading,
/// or may have without a trace: it was read right after it was written.
///
/// A `stat` of a local file is quicker than handing it to the blocking pool,
/// and waking a pool thread every poll would double the poll's wakeups, so it
/// runs inline.
pub(crate) fn stale<'a>(known: impl IntoIterator<Item = &'a Fingerprint>) -> bool {
    // A vanished file is reported by the reload attempt.
    known
        .into_iter()
        .any(|print| !print.settled || !print.is_current().unwrap_or(false))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn verified_sets_recheck_the_published_file_and_remaining_budget() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cache");
        let tag = Tag::new("feed").unwrap();
        let format = RuleSetFormat::SurgeDomain;
        let verify = async || {
            let temporary = dir.path().join("body");
            std::fs::write(&temporary, "one.test\n").unwrap();
            let (print, set) = read_rule_set(temporary.clone(), format, usize::MAX)
                .await
                .unwrap();
            std::fs::rename(temporary, &path).unwrap();
            PARSES.set(0);
            Verified {
                tag: tag.clone(),
                format,
                path: path.clone(),
                print,
                set,
            }
        };
        let mut loaded = Loaded::default();
        for replace in [true, false] {
            let verified = verify().await;
            // Same length, both on a new inode and edited in place.
            let bytes = b"a.io\nb.io";
            if replace {
                crate::remote::write_atomic_file(&path, bytes).unwrap();
            } else {
                std::fs::write(&path, bytes).unwrap();
            }
            loaded
                .read_remote(&tag, path.clone(), format, usize::MAX, Some(verified))
                .await;
            assert_eq!(PARSES.get(), 1);
            assert_eq!(loaded.sets[&tag].rules(), 2);
            assert!(loaded.files[&tag].is_current().unwrap());
        }
        let verified = verify().await;
        let mut loaded = Loaded::default();
        let refused = loaded
            .read_remote(&tag, path, format, 0, Some(verified))
            .await;
        assert_eq!(PARSES.get(), 1);
        assert_eq!(loaded.sets[&tag].rules(), 0);
        assert!(refused.is_some());
        assert!(loaded.files.is_empty());
    }
}
