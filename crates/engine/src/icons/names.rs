//! What sites call themselves, each as its own home page last gave it. Kept
//! in the state directory next to the statistics, which name the same
//! domains, so that a site goes by the same name before and after a restart.
//! Every list, event and conclusion takes the names from here ([`crate::sites`]).
//!
//! A name is only what a page says of itself. One that another site has too
//! is given with the domain, `YouTube (example.org)`: another site here calls
//! itself that, or the lists know another site by a domain of that name. A
//! name holds no dots ([`super::site_name::valid`]), so a domain in what is
//! shown always comes from the kernel.
use super::{cache::STALE_LIMIT, site_name};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{Mutex, RwLock},
};

const FILE: &str = "site-names.json";
const VERSION: u32 = 1;
const MAX_NAMES: usize = 512;
const FILE_LIMIT: u64 = 256 << 10;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Said {
    name: String,
    /// When its home page last gave it (Unix milliseconds). It lasts as
    /// long as an icon does without being confirmed.
    read_ms: u64,
}

#[derive(Default, Serialize, Deserialize)]
struct Document {
    version: u32,
    sites: BTreeMap<String, Said>,
}

#[derive(Debug, Default)]
struct State {
    said: BTreeMap<String, Said>,
    /// Those whose name another site has too.
    shared: BTreeSet<String>,
}

#[derive(Debug)]
pub(super) struct Names {
    path: PathBuf,
    state: RwLock<State>,
    writes: Mutex<()>,
}

/// Names that read the same are the same.
fn fold(name: &str) -> String {
    let letters = name.chars().filter(|c| c.is_alphanumeric());
    letters.flat_map(char::to_lowercase).collect()
}

impl State {
    fn settle(&mut self) {
        let mut owners: BTreeMap<String, Vec<&str>> = BTreeMap::new();
        for (domain, said) in &self.said {
            owners.entry(fold(&said.name)).or_default().push(domain);
        }
        let mut shared: BTreeSet<String> = owners
            .values()
            .filter(|of| of.len() > 1)
            .flatten()
            .map(|&domain| domain.to_owned())
            .collect();
        for site in crate::sites::listed() {
            let label = site.split('.').next().unwrap_or(site);
            let of = if label.contains('-') {
                owners.get(&fold(label))
            } else {
                owners.get(label)
            };
            let others = of.into_iter().flatten().filter(|&&domain| domain != site);
            shared.extend(others.map(|&domain| domain.to_owned()));
        }
        self.shared = shared;
    }
}

impl Names {
    /// The names kept in `state_dir`; none when the file cannot be read:
    /// they come again with the icons.
    pub fn load(state_dir: &Path) -> Self {
        let path = state_dir.join(FILE);
        let mut state = State {
            said: read(&path).unwrap_or_default(),
            ..State::default()
        };
        state.settle();
        Self {
            path,
            state: RwLock::new(state),
            writes: Mutex::default(),
        }
    }

    /// What the site `domain` is shown as, when it said so.
    pub fn get(&self, domain: &str, now: u64) -> Option<String> {
        let state = self.state.read().unwrap();
        let said = state.said.get(domain).filter(|s| s.lasts(now))?;
        Some(if state.shared.contains(domain) {
            format!("{} ({domain})", said.name)
        } else {
            said.name.clone()
        })
    }

    /// The home page of `domain` calls it `name`. A domain that counts with
    /// another site has no name of its own.
    pub fn read(&self, domain: &str, name: String, now: u64) {
        if crate::sites::elsewhere(domain).is_some() {
            return;
        }
        let mut state = self.state.write().unwrap();
        state.said.retain(|_, s| s.lasts(now));
        let said = Said { name, read_ms: now };
        state.said.insert(domain.to_owned(), said);
        while state.said.len() > MAX_NAMES {
            let oldest = state.said.iter().min_by_key(|(_, s)| s.read_ms);
            let oldest = oldest.map(|(domain, _)| domain.clone());
            state.said.remove(&oldest.expect("more than none"));
        }
        state.settle();
    }

    /// Writes the names, readable by the owner only.
    pub fn save(&self) -> io::Result<()> {
        let _guard = self.writes.lock().unwrap();
        let document = Document {
            version: VERSION,
            sites: self.state.read().unwrap().said.clone(),
        };
        crate::remote::write_atomic_file(&self.path, &serde_json::to_vec(&document)?)
    }
}

impl Said {
    fn lasts(&self, now: u64) -> bool {
        self.read_ms <= now && now - self.read_ms < STALE_LIMIT
    }
}

fn read(path: &Path) -> Option<BTreeMap<String, Said>> {
    let mut bytes = Vec::new();
    let file = fs::File::open(path).ok()?;
    file.take(FILE_LIMIT).read_to_end(&mut bytes).ok()?;
    let document: Document = serde_json::from_slice(&bytes).ok()?;
    let mut said = document.sites;
    // Written by another table, or not by the kernel.
    said.retain(|domain, s| {
        super::public_domain(domain)
            && site_name::valid(&s.name)
            && crate::sites::elsewhere(domain).is_none()
    });
    (document.version == VERSION && said.len() <= MAX_NAMES).then_some(said)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 86_400_000;

    fn names(dir: &tempfile::TempDir, said: &[(&str, &str)]) -> Names {
        let names = Names::load(dir.path());
        for (domain, name) in said {
            names.read(domain, (*name).into(), DAY);
        }
        names
    }

    #[test]
    fn a_name_is_there_after_a_restart_until_its_page_was_not_read_for_long() {
        let dir = tempfile::tempdir().unwrap();
        let before = names(&dir, &[("example.org", "Example")]);
        before.save().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dir.path().join(FILE)).unwrap().permissions();
            assert_eq!(mode.mode() & 0o777, 0o600);
        }
        let after = Names::load(dir.path());
        let shown = |now| after.get("example.org", now);
        assert_eq!(shown(DAY).as_deref(), Some("Example"));
        assert_eq!(shown(DAY + STALE_LIMIT - 1).as_deref(), Some("Example"));
        assert_eq!(shown(DAY + STALE_LIMIT), None);
        assert_eq!(shown(DAY - 1), None);
        assert_eq!(after.get("www.example.org", DAY), None);
        after.read("example.org", "Renamed".into(), 2 * DAY);
        assert_eq!(shown(2 * DAY).as_deref(), Some("Renamed"));
    }

    #[test]
    fn a_name_another_site_has_too_comes_with_the_domain() {
        let dir = tempfile::tempdir().unwrap();
        let names = names(
            &dir,
            &[
                ("example.org", "Example"),
                ("example.net", "EXAMPLE"),
                ("other.org", "Other"),
            ],
        );
        let shown = |domain| names.get(domain, DAY).unwrap();
        assert_eq!(shown("example.org"), "Example (example.org)");
        assert_eq!(shown("example.net"), "EXAMPLE (example.net)");
        assert_eq!(shown("other.org"), "Other");
        // Known by its domain before it was ever opened.
        names.read("other.org", "You Tube".into(), DAY);
        assert_eq!(shown("other.org"), "You Tube (other.org)");
        names.read("youtube.com", "YouTube".into(), DAY);
        assert_eq!(shown("youtube.com"), "YouTube (youtube.com)");
        names.read("other.org", "Other".into(), DAY);
        assert_eq!(shown("youtube.com"), "YouTube");
        // One of its domains is not another site.
        names.read("ytimg.com", "YouTube".into(), DAY);
        assert_eq!(names.get("ytimg.com", DAY), None);
        assert_eq!(shown("youtube.com"), "YouTube");
    }

    #[test]
    fn a_damaged_or_foreign_file_gives_no_names_and_the_oldest_give_way() {
        let dir = tempfile::tempdir().unwrap();
        let write = |sites: serde_json::Value, version: u32| {
            let document = serde_json::json!({"version": version, "sites": sites});
            fs::write(dir.path().join(FILE), document.to_string()).unwrap();
            Names::load(dir.path())
        };
        let said = |name: &str| serde_json::json!({"name": name, "read_ms": DAY});
        let kept = write(
            serde_json::json!({
                "example.org": said("Example"),
                "example.net": said("Bad\u{202e}name"),
                "ytimg.com": said("YouTube"),
                "../x": said("Path"),
            }),
            VERSION,
        );
        let domains: Vec<_> = kept.state.read().unwrap().said.keys().cloned().collect();
        assert_eq!(domains, ["example.org"]);
        let newer = write(
            serde_json::json!({"example.org": said("Example")}),
            VERSION + 1,
        );
        assert_eq!(newer.get("example.org", DAY), None);
        fs::write(dir.path().join(FILE), b"{").unwrap();
        let names = Names::load(dir.path());
        for i in 0..=MAX_NAMES as u64 {
            names.read(&format!("site{i}.org"), format!("Site {i}"), DAY + i);
        }
        assert_eq!(names.get("site0.org", 2 * DAY), None);
        assert_eq!(names.get("site1.org", 2 * DAY).as_deref(), Some("Site 1"));
        assert_eq!(names.state.read().unwrap().said.len(), MAX_NAMES);
        names.save().unwrap();
        assert!(fs::metadata(dir.path().join(FILE)).unwrap().len() < FILE_LIMIT);
    }
}
