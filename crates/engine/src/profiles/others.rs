//! Keeps the configurations that are not in use up to date while the engine
//! runs: what they follow and subscribe to is due by the same intervals and
//! retries as in the one in use, whose schedule looks after it
//! ([`crate::remote::schedule`]).
//!
//! What is due is read from their files and caches when it is looked at and
//! not kept: between two looks there is one time. On a phone no timer waits
//! for it; the schedule looks when it is awake for something else.
use crate::{engine::Inner, layers::now_ms, remote::at, subscriptions::Entry};
use rivulet_core::tag::Tag;
use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::Duration,
};

/// How long after a start the first look is, so that what is in use comes
/// first.
const SETTLE: Duration = Duration::from_secs(60);
/// How long until what could not even be asked for is tried again.
const RETRY: Duration = Duration::from_secs(3600);
/// Under memory pressure, leave time for the active configuration to settle.
/// A phone only rechecks when already awake after this interval.
const PRESSURE_RETRY: Duration = Duration::from_secs(120);
/// Nothing is due, or a look goes on.
const NEVER: u64 = u64::MAX;

#[derive(Debug)]
pub(crate) struct Others {
    /// The next look.
    next_ms: AtomicU64,
    /// The look after a start, which a timer waits for on a phone too: it
    /// was turned on just now.
    first_ms: u64,
    looking: Arc<tokio::sync::Mutex<()>>,
}

impl Others {
    pub fn new() -> Self {
        let first_ms = at(now_ms(), SETTLE);
        Self {
            next_ms: first_ms.into(),
            first_ms,
            looking: Arc::default(),
        }
    }

    /// The next look, if a timer is to wait for it.
    fn timer(&self, phone: bool) -> Option<u64> {
        let next = self.next_ms.load(Relaxed);
        let waits = next != NEVER && (!phone || next == self.first_ms);
        waits.then_some(next)
    }
}

/// What a configuration that is not in use gets from an address.
enum Source {
    Managed,
    Subscription(Tag),
}

impl Inner {
    /// The configurations changed, or which of them is in use.
    pub(super) fn others_changed(&self) {
        self.others.next_ms.store(0, Relaxed);
        self.remotes_changed.notify_one();
    }

    /// Updates in the background what is due. Returns when to look again,
    /// if a timer is to wait for that.
    pub(crate) fn schedule_others(self: &Arc<Self>, now: u64) -> Option<u64> {
        let next = self.others.next_ms.load(Relaxed);
        if next > now {
            return self.others.timer(self.env.options.platform.is_some());
        }
        // Whoever looks now wakes the schedule when done.
        let guard = self.others.looking.clone().try_lock_owned().ok()?;
        self.others.next_ms.store(NEVER, Relaxed);
        let inner = self.clone();
        tokio::spawn(async move {
            let next = inner.update_others(now).await.unwrap_or(NEVER);
            // They may have changed meanwhile.
            let _ = (inner.others.next_ms).compare_exchange(NEVER, next, Relaxed, Relaxed);
            drop(guard);
            inner.remotes_changed.notify_one();
        });
        None
    }

    /// Updates what is due by `now`, one after the other. Returns when the
    /// next is.
    async fn update_others(&self, now: u64) -> Option<u64> {
        let names = {
            let ctl = self.control.lock().await;
            let cat = self.catalog().ok()?;
            let current = cat.current(&ctl);
            let mut names = cat.listed(current).ok()?;
            names.retain(|name| name != current);
            names
        };
        // Completion wakes the scheduler. Returning an already due time
        // here would immediately start another pass, even on a phone.
        let retry = || Some(at(now.max(now_ms()), PRESSURE_RETRY));
        let mut next = None;
        for name in names {
            if self.pool_keeper.pressed() {
                return retry();
            }
            let Some(sources) = self.others_due(&name).await else {
                continue;
            };
            let mut updated = false;
            for (source, _) in sources.iter().filter(|(_, due)| *due <= now) {
                if self.is_retired() || self.env.root.is_cancelled() {
                    return None;
                }
                // Another configuration beside the one in use may not fit.
                if self.pool_keeper.pressed() {
                    return retry();
                }
                // A failure is kept with what failed, which says when to
                // try again, and is no trouble of the one in use.
                let phone = self.env.options.platform.is_some();
                let _ = match source {
                    Source::Managed => self.update_other(&name, phone).await.map(|_| ()),
                    Source::Subscription(tag) => self
                        .update_subscription_other(&name, tag.as_str())
                        .await
                        .map(|_| ()),
                };
                updated = true;
            }
            let sources = if updated {
                self.others_due(&name).await.unwrap_or_default()
            } else {
                sources
            };
            // What is still due could not even be asked for.
            let due = sources
                .into_iter()
                .map(|(_, due)| if due > now { due } else { at(now, RETRY) });
            next = next.into_iter().chain(due).min();
        }
        next
    }

    /// What the configuration `name` gets from an address, and when it is
    /// due; nothing for one that cannot be read.
    async fn others_due(&self, name: &str) -> Option<Vec<(Source, u64)>> {
        let stored = self.stored().ok()?;
        let file = stored.open(name).await.ok()?.file;
        let mut due = Vec::new();
        if let Some(entry) = &file.managed
            && super::stored::direct(entry.source().download.download_detour.as_ref()).is_ok()
        {
            due.push((Source::Managed, entry.due()));
        }
        for (tag, settings) in file.config.subscriptions() {
            let entry = Entry::new(settings.clone(), None, Some(stored.cache_dir), tag);
            if let Some(at) = entry.due_by_cache()
                && super::stored::direct(entry.detour()).is_ok()
            {
                due.push((Source::Subscription(tag.clone()), at));
            }
        }
        Some(due)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_due_subscription_under_pressure_does_not_wake_itself_again() {
        use crate::{Engine, EngineOptions, Registry};
        use std::fs;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let anchor = root.join("config.jsonc");
        fs::write(&anchor, r#"{"final":"direct"}"#).unwrap();
        fs::create_dir(root.join("profiles")).unwrap();
        fs::write(
            root.join("profiles/work.jsonc"),
            r#"{"final":"direct","subscriptions":[
                {"type":"remote","name":"feed","url":"http://localhost/nodes"}
            ]}"#,
        )
        .unwrap();
        let mut options = EngineOptions::new(root.join("state"), root.join("cache"));
        options.config_file = Some(anchor);
        options.config_dir = Some(root.to_owned());
        options.memory_limit = Some(1); // Always under pressure.
        let engine = Engine::start_from_file(Registry::new(), options)
            .await
            .unwrap();
        let inner = &engine.inner;
        assert!(matches!(
            inner.others_due("work").await.unwrap().as_slice(),
            [(Source::Subscription(_), 0)]
        ));
        let now = now_ms();
        let next = inner.update_others(now).await.unwrap();
        assert!(next >= at(now, PRESSURE_RETRY));
        inner.others.next_ms.store(next, Relaxed);
        assert_eq!(inner.schedule_others(now), Some(next));
        assert_eq!(inner.others.timer(true), None);
        engine.shutdown();
    }

    /// Only the look after the start has a timer there: it was just turned
    /// on, and later ones wait for something else to wake it.
    #[test]
    fn a_phone_is_not_woken_for_them() {
        let others = Others::new();
        let first = others.first_ms;
        for phone in [true, false] {
            assert_eq!(others.timer(phone), Some(first));
        }
        others.next_ms.store(first + 1, Relaxed);
        assert_eq!(others.timer(true), None);
        assert_eq!(others.timer(false), Some(first + 1));
        others.next_ms.store(NEVER, Relaxed);
        assert_eq!(others.timer(false), None);
    }
}
