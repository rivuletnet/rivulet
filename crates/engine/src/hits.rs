//! How often each route rule matched (`route.hits`), across restarts.
//!
//! A rule is the same rule while its conditions and where it sends flows
//! are, however they are written: another name, comment or position does not make it another, nor does
//! turning it off, nor the configuration it is in. Rules with equal ones are
//! told apart by their order among each other; as the first of them takes
//! every flow while it is on, the others have nothing to mix up.
//!
//! Counters are shared between snapshots, so flows still routing with the
//! previous one count toward the same rule, and counting takes no lock. The
//! [`Book`] keeps them all, for the next start and for a rule that comes back.
use crate::renames::Renames;
use rivulet_config::Config;
use rivulet_control::{
    StateProblem, StateStore,
    types::{HitCount, RouteHits, RuleHit},
};
use rivulet_core::tag::Tag;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

const FILE: &str = "rule-hits.json";
const FILE_VERSION: u32 = 1;
/// How long the count of a rule that is in no configuration in use is kept,
/// and of how many of them.
const KEPT_MS: u64 = 30 * 24 * 3_600_000;
const KEPT: usize = 1000;

/// Matches of one rule (or of `route.final`). Times are Unix milliseconds,
/// zero for none.
#[derive(Debug, Default)]
pub(crate) struct Counter {
    hits: AtomicU64,
    last_ms: AtomicU64,
    /// When counting began, later by the time the rule was not in use.
    since_ms: AtomicU64,
    /// Since when no configuration in use has the rule.
    gone_ms: AtomicU64,
}
impl Counter {
    fn since(now_ms: u64) -> Self {
        Self {
            since_ms: now_ms.into(),
            ..Self::default()
        }
    }
    fn record(&self, now_ms: u64) {
        self.hits.fetch_add(1, Ordering::Relaxed);
        self.last_ms.store(now_ms, Ordering::Relaxed);
    }
    fn wire(&self) -> HitCount {
        let time = |ms: &AtomicU64| Some(ms.load(Ordering::Relaxed)).filter(|ms| *ms != 0);
        HitCount {
            hits: self.hits.load(Ordering::Relaxed),
            last_hit_ms: time(&self.last_ms),
            since_ms: time(&self.since_ms),
        }
    }
    fn take(&self, saved: &SavedCounter) {
        self.hits.store(saved.hits, Ordering::Relaxed);
        self.last_ms.store(saved.last_hit_ms, Ordering::Relaxed);
        self.since_ms.store(saved.since_ms, Ordering::Relaxed);
    }
}

/// What makes a rule the same rule, and which of the equal ones it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    id: u128,
    nth: u32,
}

/// Numbers equal rules in their order.
#[derive(Default)]
struct Keys(BTreeMap<u128, u32>);
impl Keys {
    fn key(&mut self, what: &str, content: &str) -> Key {
        let mut hash = rivulet_tls::crypto::Sha256::new();
        hash.update(what.as_bytes());
        hash.update(&[0]);
        hash.update(content.as_bytes());
        let digest = hash.finish();
        let id = u128::from_be_bytes(digest[..16].try_into().expect("16 bytes"));
        let next = self.0.entry(id).or_default();
        let nth = *next;
        *next += 1;
        Key { id, nth }
    }
    fn rule(&mut self, content: &str) -> Key {
        self.key("rule", content)
    }
    fn fallback(&mut self, target: Option<&Tag>) -> Key {
        self.key("final", target.map_or("", Tag::as_str))
    }
}

#[derive(Debug)]
struct Counted {
    key: Key,
    counter: Arc<Counter>,
}

#[derive(Debug)]
struct Rule {
    name: Option<String>,
    counted: Counted,
}

/// The counters of the route rules of one configuration.
#[derive(Debug)]
pub(crate) struct RuleHits {
    rules: Vec<Rule>,
    fallback: (Option<Tag>, Counted),
    inferred: BTreeMap<String, Counted>,
}

impl RuleHits {
    /// Counters for `config`: those the rules have in `book`. The ones of
    /// the configuration in effect until now follow the renames since.
    pub fn new(
        book: &Book,
        previous: Option<(&Self, &Config, &Renames)>,
        config: &Config,
        now_ms: u64,
    ) -> Self {
        let renamed = previous
            .filter(|(_, _, renames)| !renames.is_empty())
            .map(|(previous, config, renames)| previous.renamed(config, renames))
            .unwrap_or_default();
        let known = book.kept.lock().unwrap();
        let counted = |key: Key| Counted {
            key,
            counter: renamed
                .get(&key)
                .or_else(|| known.counters.get(&key))
                .cloned()
                .unwrap_or_else(|| Arc::new(Counter::since(now_ms))),
        };
        let mut keys = Keys::default();
        let target = config.route().policy.fallback.clone();
        let inferred = std::iter::once(rivulet_route::LAN_DIRECT.to_string()).chain(
            config
                .components()
                .iter()
                .filter(|(id, c)| {
                    id.kind == rivulet_core::component::ComponentKind::Endpoint
                        && c.protocol == "tailscale"
                })
                .map(|(id, _)| rivulet_route::tailnet_key(true, &id.tag)),
        );
        Self {
            rules: config
                .route()
                .policy
                .rules
                .iter()
                .map(|rule| Rule {
                    name: rule.name.clone(),
                    counted: counted(keys.rule(&rule.identity(Tag::clone))),
                })
                .collect(),
            inferred: if config.awaits_source() {
                BTreeMap::new()
            } else {
                inferred
                    .map(|key| {
                        let counted = counted(keys.key("inferred", &key));
                        (key, counted)
                    })
                    .collect()
            },
            fallback: {
                let key = keys.fallback(target.as_ref());
                (target, counted(key))
            },
        }
    }

    /// The counters of the rules of `config`, which these are for, and of
    /// the final target under the keys they have after `renames`.
    fn renamed(&self, config: &Config, renames: &Renames) -> BTreeMap<Key, Arc<Counter>> {
        let mut keys = Keys::default();
        let rules = &config.route().policy.rules;
        let mut out: BTreeMap<_, _> = rules
            .iter()
            .zip(&self.rules)
            .map(|(rule, hits)| {
                let key = keys.rule(&rule.identity(|tag| renames.new_name(tag).clone()));
                (key, hits.counted.counter.clone())
            })
            .collect();
        let target = self.fallback.0.as_ref().map(|tag| renames.new_name(tag));
        out.insert(keys.fallback(target), self.fallback.1.counter.clone());
        out
    }

    fn all(&self) -> impl Iterator<Item = &Counted> {
        self.rules
            .iter()
            .map(|rule| &rule.counted)
            .chain(self.inferred.values())
            .chain([&self.fallback.1])
    }

    /// Counts an inferred route match independently of numbered rules and final.
    pub fn record_inferred(&self, key: &str) {
        if let Some(counted) = self.inferred.get(key) {
            counted.counter.record(crate::layers::now_ms());
        }
    }
    /// Counts a user rule or final.
    pub fn record(&self, rule: Option<usize>) {
        let now = crate::layers::now_ms();
        match rule {
            Some(i) => {
                if let Some(rule) = self.rules.get(i) {
                    rule.counted.counter.record(now);
                }
            }
            None => self.fallback.1.counter.record(now),
        }
    }
    /// The counts as `route.hits` returns them.
    pub fn wire(&self) -> RouteHits {
        RouteHits {
            rules: self
                .rules
                .iter()
                .enumerate()
                .map(|(i, rule)| RuleHit {
                    index: i as u64,
                    name: rule.name.clone(),
                    count: rule.counted.counter.wire(),
                })
                .collect(),
            fallback: self.fallback.1.counter.wire(),
            inferred: self
                .inferred
                .iter()
                .map(|(key, c)| (key.clone(), c.counter.wire()))
                .collect(),
        }
    }
}

/// Every counter there is, in the state directory: those of the
/// configuration in effect, and for a while those of rules it no longer has.
#[derive(Debug)]
pub(crate) struct Book {
    path: PathBuf,
    kept: Mutex<Kept>,
}

#[derive(Debug, Default)]
struct Kept {
    counters: BTreeMap<Key, Arc<Counter>>,
    /// What the file holds.
    written: Vec<u8>,
    /// Another process writes the file.
    detached: bool,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    version: u32,
    rules: Vec<SavedCounter>,
}

#[derive(Serialize, Deserialize)]
struct SavedCounter {
    /// Of its conditions and target: they are not in the file themselves.
    id: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    nth: u32,
    hits: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    last_hit_ms: u64,
    since_ms: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    gone_ms: u64,
}
impl SavedCounter {
    fn key(&self) -> Option<Key> {
        Some(Key {
            id: u128::from_str_radix(&self.id, 16).ok()?,
            nth: self.nth,
        })
    }
}

fn is_zero<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

impl Book {
    /// The counters kept in `state_dir`; none, with the reason, when the
    /// file cannot be read. A `detached` one writes nothing until
    /// [`Book::attach`].
    pub fn load(state_dir: &Path, detached: bool) -> (Self, Option<StateProblem>) {
        let book = Self {
            path: state_dir.join(FILE),
            kept: Mutex::new(Kept {
                detached,
                ..Kept::default()
            }),
        };
        let problem = book.read();
        (book, problem)
    }

    fn read(&self) -> Option<StateProblem> {
        /// Read first: other versions may hold anything else.
        #[derive(Deserialize)]
        struct Version {
            version: u32,
        }
        let unreadable =
            |e: &dyn std::fmt::Display| Some(StateProblem::unreadable(StateStore::RuleHits, e));
        let bytes = match std::fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
            Err(e) => return unreadable(&e),
        };
        match serde_json::from_slice::<Version>(&bytes) {
            Ok(Version { version }) if version != FILE_VERSION => {
                return Some(StateProblem::unsupported_version(
                    StateStore::RuleHits,
                    version.into(),
                ));
            }
            Ok(_) => {}
            Err(e) => return unreadable(&e),
        }
        let saved: Saved = match serde_json::from_slice(&bytes) {
            Ok(saved) => saved,
            Err(e) => return unreadable(&e),
        };
        let mut kept = self.kept.lock().unwrap();
        for saved in &saved.rules {
            let Some(key) = saved.key() else {
                continue;
            };
            kept.counters
                .entry(key)
                .or_insert_with(|| {
                    Arc::new(Counter {
                        gone_ms: saved.gone_ms.into(),
                        ..Counter::default()
                    })
                })
                .take(saved);
        }
        kept.written = bytes;
        None
    }

    /// `hits` is in effect from now on. Returns whether it has other rules
    /// than before.
    pub fn adopt(&self, hits: &RuleHits, now_ms: u64) -> bool {
        let now_ms = now_ms.max(1);
        let mut kept = self.kept.lock().unwrap();
        let mut changed = false;
        let used: HashSet<_> = hits.all().map(|c| Arc::as_ptr(&c.counter)).collect();
        let keys: HashSet<_> = hits.all().map(|c| (c.key.id, c.key.nth)).collect();
        kept.counters.retain(|key, counter| {
            if keys.contains(&(key.id, key.nth)) {
                return true;
            }
            // Under another key now, after a rename.
            if used.contains(&Arc::as_ptr(counter)) {
                changed = true;
                return false;
            }
            changed |= counter
                .gone_ms
                .compare_exchange(0, now_ms, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok();
            true
        });
        for counted in hits.all() {
            let gone = counted.counter.gone_ms.swap(0, Ordering::Relaxed);
            if gone != 0 {
                let away = now_ms.saturating_sub(gone);
                counted.counter.since_ms.fetch_add(away, Ordering::Relaxed);
            }
            let old = kept.counters.insert(counted.key, counted.counter.clone());
            changed |= gone != 0 || old.is_none();
        }
        changed
    }

    /// Writes what changed since the last time.
    pub fn save(&self, now_ms: u64) -> io::Result<()> {
        let mut kept = self.kept.lock().unwrap();
        if kept.detached {
            return Ok(());
        }
        let mut gone: Vec<(u64, Key)> = kept
            .counters
            .iter()
            .map(|(key, counter)| (counter.gone_ms.load(Ordering::Relaxed), *key))
            .filter(|(gone, _)| *gone != 0)
            .collect();
        gone.sort_unstable_by(|a, b| b.cmp(a));
        for (i, (gone, key)) in gone.into_iter().enumerate() {
            if i >= KEPT || now_ms.saturating_sub(gone) > KEPT_MS {
                kept.counters.remove(&key);
            }
        }
        let saved = Saved {
            version: FILE_VERSION,
            rules: kept
                .counters
                .iter()
                .map(|(key, counter)| SavedCounter {
                    id: format!("{:032x}", key.id),
                    nth: key.nth,
                    hits: counter.hits.load(Ordering::Relaxed),
                    last_hit_ms: counter.last_ms.load(Ordering::Relaxed),
                    since_ms: counter.since_ms.load(Ordering::Relaxed),
                    gone_ms: counter.gone_ms.load(Ordering::Relaxed),
                })
                .collect(),
        };
        let bytes = serde_json::to_vec(&saved).map_err(io::Error::other)?;
        if bytes != kept.written {
            crate::state::write_atomic(&self.path, &bytes)?;
            kept.written = bytes;
        }
        Ok(())
    }

    /// Saves and stops writing: another process takes over the file.
    pub fn detach(&self, now_ms: u64) -> io::Result<()> {
        let saved = self.save(now_ms);
        self.kept.lock().unwrap().detached = true;
        saved
    }

    /// Writes again, after a handover that did not happen.
    pub fn resume(&self) {
        self.kept.lock().unwrap().detached = false;
    }

    /// Continues from what the previous process saved last.
    pub fn attach(&self) -> Option<StateProblem> {
        let problem = self.read();
        self.resume();
        problem
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_config::{FactoryLookup, parse_config};
    use rivulet_core::component::{ComponentKind, SettingsFactory};
    use serde_json::Value;

    struct None_;
    impl FactoryLookup for None_ {
        fn lookup(&self, _: ComponentKind, _: &str) -> Option<&dyn SettingsFactory> {
            None
        }
    }
    fn config(rules: Value, final_: &str) -> Config {
        parse_config(
            &serde_json::json!({
                "nodes": [{"type": "direct", "name": "a"}, {"type": "direct", "name": "b"}],
                "final": final_, "rules": rules,
            })
            .to_string(),
            &None_,
        )
        .unwrap()
    }
    fn book(dir: &Path) -> Book {
        let (book, problem) = Book::load(dir, false);
        assert_eq!(problem, None);
        book
    }
    /// What a change to `config` does.
    fn change(book: &Book, config: &Config, now_ms: u64) -> RuleHits {
        let hits = RuleHits::new(book, None, config, now_ms);
        book.adopt(&hits, now_ms);
        hits
    }
    fn hits(h: &RuleHits) -> Vec<(Option<String>, u64)> {
        h.wire()
            .rules
            .into_iter()
            .map(|r| (r.name, r.count.hits))
            .collect()
    }

    #[test]
    fn unchanged_rules_keep_their_counts() {
        let first = config(
            serde_json::json!([
                {"name": "x", "port": 1, "to": "a"},
                {"port": 2, "to": "a"},
                {"name": "y", "port": 3, "to": "a"},
                {"port": 4, "to": "b"},
            ]),
            "a",
        );
        let dir = tempfile::tempdir().unwrap();
        let book = book(dir.path());
        let h = change(&book, &first, 1);
        for rule in [Some(0), Some(1), Some(2), Some(2), Some(3), None, Some(9)] {
            h.record(rule);
        }
        assert_eq!(h.wire().fallback.hits, 1);
        assert!(h.wire().rules[2].count.last_hit_ms.is_some());
        // `x` and the unnamed `port 4` move (kept); the unnamed `port 2` stays
        // (kept); `y` changes content (reset); a new rule starts at zero.
        let second = config(
            serde_json::json!([
                {"name": "new", "port": 5, "to": "a"},
                {"port": 2, "to": "a"},
                {"name": "x", "port": 1, "to": "a"},
                {"name": "y", "port": 3, "to": "b"},
                {"port": 4, "to": "b"},
            ]),
            "a",
        );
        let carried = change(&book, &second, 2);
        assert_eq!(
            hits(&carried),
            [
                (Some("new".into()), 0),
                (None, 1),
                (Some("x".into()), 1),
                (Some("y".into()), 0),
                (None, 1)
            ]
        );
        assert_eq!(carried.wire().fallback.hits, 1);
        // Counting through the old snapshot reaches the shared counter.
        h.record(Some(0));
        assert_eq!(carried.wire().rules[2].count.hits, 2);
        let other_final = change(&book, &config(serde_json::json!([]), "b"), 3);
        assert_eq!(other_final.wire().fallback.hits, 0);
    }

    #[test]
    fn moving_an_unnamed_rule_keeps_every_count() {
        let rule = |port: u16| serde_json::json!({"port": port, "to": "a"});
        // Two equal rules: only the first can match.
        let first = config(serde_json::json!([rule(1), rule(2), rule(2), rule(3)]), "a");
        let dir = tempfile::tempdir().unwrap();
        let book = book(dir.path());
        let h = change(&book, &first, 1);
        for i in [0, 1, 1, 3, 3, 3] {
            h.record(Some(i));
        }
        let second = config(serde_json::json!([rule(3), rule(1), rule(2), rule(2)]), "a");
        let carried = change(&book, &second, 2);
        assert_eq!(
            hits(&carried).iter().map(|h| h.1).collect::<Vec<_>>(),
            [3, 1, 2, 0]
        );
    }

    /// The hits and since when they are counted.
    fn counts(h: &RuleHits) -> Vec<(u64, u64)> {
        let counted = |c: &HitCount| (c.hits, c.since_ms.unwrap());
        let wire = h.wire();
        let rules = wire.rules.iter().map(|r| counted(&r.count));
        rules.chain([counted(&wire.fallback)]).collect()
    }

    #[test]
    fn only_conditions_and_target_make_another_rule() {
        let base = serde_json::json!({"port": 1, "to": "a"});
        let with = |key: &str, value: Value| {
            let mut rule = base.clone();
            rule[key] = value;
            rule
        };
        let kept = |rule: Value| {
            let dir = tempfile::tempdir().unwrap();
            let book = book(dir.path());
            let h = change(&book, &config(serde_json::json!([base]), "a"), 1);
            h.record(Some(0));
            h.record(None);
            let h = change(&book, &config(serde_json::json!([rule]), "a"), 2);
            assert_eq!(h.wire().fallback.hits, 1);
            h.wire().rules[0].count.hits == 1
        };
        assert!(kept(base.clone()));
        assert!(kept(with("name", "x".into())));
        assert!(kept(with("disabled", true.into())));
        assert!(!kept(with("port", 2.into())));
        assert!(!kept(with("to", "b".into())));
        assert!(!kept(with("resolve", true.into())));
    }

    #[test]
    fn a_rule_written_differently_is_the_same_one() {
        let rule = |text: &str| -> Value {
            serde_json::from_str(&format!(r#"{{{text}, "to": "a"}}"#)).unwrap()
        };
        let count = |before: Value, after: Value| {
            let dir = tempfile::tempdir().unwrap();
            let book = book(dir.path());
            let h = change(&book, &config(serde_json::json!([before]), "a"), 1);
            h.record(Some(0));
            let h = change(&book, &config(serde_json::json!([after]), "a"), 2);
            h.wire().rules[0].count.hits
        };
        for (one, other) in [
            (r#""domain": "localhost""#, r#""domain": ["localhost"]"#),
            (r#""domain": "Example.com""#, r#""domain": "example.com""#),
            (
                r#""domain_suffix": ".example.com""#,
                r#""domain_suffix": ["example.com"]"#,
            ),
            (r#""port": [80, 443]"#, r#""port": [443, 80, 443]"#),
            (r#""port_range": ":1023""#, r#""port_range": ["0:1023"]"#),
            (
                r#""ip_cidr": "192.0.2.1""#,
                r#""ip_cidr": ["192.0.2.1/32"]"#,
            ),
            (r#""ip_protocol": "tcp""#, r#""ip_protocol": [6]"#),
            (
                r#""port": 1"#,
                r#""action": "route", "resolve": false, "port": 1"#,
            ),
            (
                r#""port": 1, "network": "tcp""#,
                r#""all": [{"network": ["tcp"]}, {"port": [1]}]"#,
            ),
            (
                r#""any": [{"port": 1}, {"domain": "a.example"}]"#,
                r#""any": [{"domain": ["a.example"]}, {"port": 1}]"#,
            ),
            (r#""any": [{"port": 1}]"#, r#""port": 1"#),
            (
                r#""any": [{"port": 1}, {"domain": "a.example"}, {"port": [2, 1]}]"#,
                r#""any": [{"domain": "a.example"}, {"port": [1, 2]}]"#,
            ),
            (r#""any": [{"port": 1}, {"port": 2}]"#, r#""port": [1, 2]"#),
        ] {
            let (one, other) = (rule(one), rule(other));
            assert_eq!(count(one.clone(), other.clone()), 1, "{one} {other}");
            assert_eq!(count(other.clone(), one.clone()), 1, "{other} {one}");
        }
        for (one, other) in [
            (
                r#""domain": "a.example""#,
                r#""domain_suffix": "a.example""#,
            ),
            (r#""port": 1"#, r#""source_port": 1"#),
            (r#""port": 1"#, r#""port": [1, 2]"#),
            (r#""port": 1"#, r#""not": {"port": 1}"#),
            (
                r#""any": [{"all": [{"port": 1}, {"network": "tcp"}]}, {"port": 2}]"#,
                r#""any": [{"port": [1, 2]}, {"network": "tcp"}]"#,
            ),
            (
                r#""all": [{"port": 1}, {"network": "tcp"}]"#,
                r#""any": [{"port": 1}, {"network": "tcp"}]"#,
            ),
        ] {
            let (one, other) = (rule(one), rule(other));
            assert_eq!(count(one.clone(), other.clone()), 0, "{one} {other}");
        }
    }

    #[test]
    fn counts_survive_a_restart_and_a_rule_that_was_away() {
        let dir = tempfile::tempdir().unwrap();
        let rule = |port: u16| serde_json::json!({"port": port, "to": "a"});
        let both = config(serde_json::json!([rule(1), rule(2)]), "a");
        let one = config(serde_json::json!([rule(2)]), "b");
        let start = |config: &Config, now: u64| {
            let book = book(dir.path());
            let hits = change(&book, config, now);
            (book, hits)
        };
        let (first, h) = start(&both, 100);
        for i in [Some(0), Some(1), Some(1), None] {
            h.record(i);
        }
        first.save(200).unwrap();
        let (second, h) = start(&both, 1000);
        assert_eq!(counts(&h), [(1, 100), (2, 100), (1, 100)]);
        // Taken out and put back later: counted for as long as it was there.
        let h = change(&second, &one, 1100);
        assert_eq!(counts(&h), [(2, 100), (0, 1100)]);
        second.save(1200).unwrap();
        let (third, h) = start(&one, 1300);
        assert_eq!(counts(&h), [(2, 100), (0, 1100)]);
        let h = change(&third, &both, 1500);
        assert_eq!(counts(&h), [(1, 500), (2, 100), (1, 500)]);
        // Too long away: another one.
        change(&third, &one, 2000);
        third.save(2000 + KEPT_MS).unwrap();
        assert_eq!(third.kept.lock().unwrap().counters.len(), 5);
        third.save(2001 + KEPT_MS).unwrap();
        let left = third.kept.lock().unwrap().counters.len();
        assert_eq!(left, 3, "the rule, final and the local network");
    }

    #[test]
    fn a_file_that_cannot_be_read_starts_from_zero() {
        let dir = tempfile::tempdir().unwrap();
        let rules = config(serde_json::json!([{"port": 1, "to": "a"}]), "a");
        for content in [
            &b""[..],
            b"{",
            b"\0\0\0",
            br#"{"version": 1}"#,
            br#"{"version": 2, "rules": "other"}"#,
        ] {
            std::fs::write(dir.path().join(FILE), content).unwrap();
            let (book, problem) = Book::load(dir.path(), false);
            assert_eq!(problem.unwrap().store, StateStore::RuleHits);
            let h = change(&book, &rules, 5);
            assert_eq!(counts(&h), [(0, 5), (0, 5)]);
            h.record(Some(0));
            book.save(6).unwrap();
            let h = change(&self::book(dir.path()), &rules, 7);
            assert_eq!(counts(&h), [(1, 5), (0, 5)]);
        }
    }

    #[test]
    fn nothing_is_written_while_nothing_changed_or_another_writes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let rules = config(serde_json::json!([{"port": 1, "to": "a"}]), "a");
        let old = book(dir.path());
        let h = change(&old, &rules, 1);
        h.record(Some(0));
        old.save(2).unwrap();
        std::fs::remove_file(&path).unwrap();
        old.save(3).unwrap();
        assert!(!path.exists());
        // The next process starts before the last flows are counted here.
        h.record(Some(0));
        old.save(4).unwrap();
        let (new, _) = Book::load(dir.path(), true);
        let next = change(&new, &rules, 5);
        new.save(5).unwrap();
        h.record(Some(0));
        old.detach(6).unwrap();
        h.record(Some(0));
        old.save(7).unwrap();
        assert_eq!(new.attach(), None);
        next.record(Some(0));
        assert_eq!(counts(&next), [(4, 1), (0, 1)]);
        new.save(9).unwrap();
        assert_eq!(counts(&change(&book(dir.path()), &rules, 10))[0], (4, 1));
    }
}
