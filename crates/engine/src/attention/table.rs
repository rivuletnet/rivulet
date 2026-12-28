//! The table of problems that hold now: one item per kind and object, raised
//! once, updated in place, and quiet when it holds again soon after it ended.
use rivulet_control::types::{
    AttentionDnsFailing, AttentionDnsSlow, AttentionGroupDown, AttentionItem, AttentionKind,
    AttentionLevel, AttentionLocalNetworkFailing, AttentionLocalNetworkSlow, AttentionNodeDown,
    AttentionNodeSlow, AttentionServiceDown, AttentionSubscriptionQuota, ConclusionLevel,
};
use serde::{Deserialize, Serialize};

/// An item that holds again this soon after it ended is marked quiet: the
/// apps update their state without interrupting.
pub(crate) const COOLDOWN_MS: u64 = 10 * 60_000;
/// The same for one that only tells why, about which there is nothing to do:
/// a network that is slow every evening is told of on the first. A day and a
/// half reaches from the end of one evening into the next, but not from one
/// weekend to another.
pub(crate) const RETURNS_MS: u64 = 36 * 60 * 60_000;
/// Items kept at most; the earliest of the lowest level gives way.
pub(crate) const ITEMS: usize = 64;

/// New data with only other numbers is announced at most this often per
/// item; the table keeps the latest at once.
pub(crate) const UPDATE_MS: u64 = 60_000;

/// Whether `a` and `b` are of the same kind and object.
pub(crate) fn same(a: &AttentionKind, b: &AttentionKind) -> bool {
    a.name() == b.name() && a.object() == b.object()
}

/// Whether `key` is the key of `kind`'s kind and object.
pub(crate) fn is(kind: &AttentionKind, key: &str) -> bool {
    key.split_once(':') == Some((kind.name(), kind.object()))
}

/// How soon after its end `kind` is nothing new.
fn quiet_ms(kind: &AttentionKind) -> u64 {
    match crate::conclusions::attention_level(kind) {
        ConclusionLevel::TellsWhy => RETURNS_MS,
        _ => COOLDOWN_MS,
    }
}

/// How much an item of `kind` interrupts.
pub(crate) fn level(kind: &AttentionKind) -> AttentionLevel {
    use AttentionKind as K;
    match kind {
        K::NodeDown(_)
        | K::GroupDown(_)
        | K::CaptureExternal(_)
        | K::SubscriptionExpired(_)
        | K::SubscriptionUsedUp(_)
        | K::CaptivePortal(_) => AttentionLevel::Connectivity,
        K::RuleSetEmpty(_)
        | K::TailscaleNeedsLogin(_)
        | K::TailscaleNeedsApproval(_)
        | K::ManagedFailed(_)
        | K::SubscriptionExpiring(_)
        | K::ChangeLeft(_) => AttentionLevel::NeedsAction,
        K::SubscriptionQuotaLow(_) => AttentionLevel::HeadsUp,
        K::DeviceViewing(_) => AttentionLevel::Notice,
        K::LocalNetworkSlow(_)
        | K::LocalNetworkFailing(_)
        | K::DnsSlow(_)
        | K::DnsFailing(_)
        | K::ServiceDown(_)
        | K::NodeSlow(_)
        | K::FlowLimit(_)
        | K::StateNotSaved(_) => AttentionLevel::Diagnosis,
    }
}

/// Whether something has to happen for `kind` to show. The others are as
/// they are until that changes.
fn shows(kind: &AttentionKind) -> bool {
    use AttentionKind as K;
    match kind {
        K::NodeDown(_)
        | K::GroupDown(_)
        | K::LocalNetworkSlow(_)
        | K::LocalNetworkFailing(_)
        | K::DnsSlow(_)
        | K::DnsFailing(_)
        | K::ServiceDown(_)
        | K::NodeSlow(_)
        | K::FlowLimit(_)
        | K::StateNotSaved(_)
        | K::DeviceViewing(_) => true,
        K::CaptureExternal(_)
        | K::SubscriptionExpired(_)
        | K::SubscriptionUsedUp(_)
        | K::CaptivePortal(_)
        | K::RuleSetEmpty(_)
        | K::TailscaleNeedsLogin(_)
        | K::TailscaleNeedsApproval(_)
        | K::ManagedFailed(_)
        | K::SubscriptionExpiring(_)
        | K::SubscriptionQuotaLow(_)
        | K::ChangeLeft(_) => false,
    }
}

/// `kind` without its counts: what changes in it besides numbers.
fn shape(kind: &AttentionKind) -> AttentionKind {
    match kind.clone() {
        AttentionKind::NodeDown(n) => AttentionKind::NodeDown(AttentionNodeDown {
            failures: 0,
            window_ms: 0,
            ..n
        }),
        AttentionKind::GroupDown(g) => AttentionKind::GroupDown(AttentionGroupDown {
            members: 0,
            failed_members: 0,
            ..g
        }),
        // Whether cellular is better is news; its number is not.
        AttentionKind::LocalNetworkSlow(l) => {
            AttentionKind::LocalNetworkSlow(AttentionLocalNetworkSlow {
                median_ms: l.median_ms.map(|_| 0),
                reference_median_ms: l.reference_median_ms.map(|_| 0),
                cellular_median_ms: l.cellular_median_ms.map(|_| 0),
                loss_rate: l.loss_rate.map(|_| 0.0),
                ..l
            })
        }
        AttentionKind::DnsSlow(d) => AttentionKind::DnsSlow(AttentionDnsSlow {
            median_ms: 0,
            reference_median_ms: 0,
            ..d
        }),
        AttentionKind::DnsFailing(d) => AttentionKind::DnsFailing(AttentionDnsFailing {
            failure_rate: 0.0,
            ..d
        }),
        AttentionKind::LocalNetworkFailing(l) => {
            AttentionKind::LocalNetworkFailing(AttentionLocalNetworkFailing {
                failure_rate: 0.0,
                ..l
            })
        }
        AttentionKind::ServiceDown(s) => AttentionKind::ServiceDown(AttentionServiceDown {
            failure_rate: 0.0,
            ..s
        }),
        AttentionKind::NodeSlow(n) => AttentionKind::NodeSlow(Box::new(AttentionNodeSlow {
            median_ms: n.median_ms.map(|_| 0),
            reference_median_ms: n.reference_median_ms.map(|_| 0),
            failure_rate: n.failure_rate.map(|_| 0.0),
            loss_rate: n.loss_rate.map(|_| 0.0),
            ..*n
        })),
        AttentionKind::SubscriptionQuotaLow(q) => {
            AttentionKind::SubscriptionQuotaLow(AttentionSubscriptionQuota { used_bytes: 0, ..q })
        }
        AttentionKind::SubscriptionUsedUp(q) => {
            AttentionKind::SubscriptionUsedUp(AttentionSubscriptionQuota { used_bytes: 0, ..q })
        }
        other => other,
    }
}

/// A problem that holds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Item {
    #[serde(flatten)]
    pub kind: AttentionKind,
    pub level: AttentionLevel,
    /// When it started to hold (Unix milliseconds).
    pub since_ms: u64,
    /// When new data was last announced.
    pub updated_ms: u64,
    /// It held again soon after it ended, or its expiry was told of before:
    /// shown, not announced.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub quiet: bool,
    /// The configuration hash of the instance it is about: a reload that
    /// replaces the instance ends it. Not for the apps.
    #[serde(default)]
    pub hash: u64,
    /// When it was last seen to be wrong. A node or group no attempt failed
    /// through for [`super::IDLE_MS`] is not in use. Not for the apps.
    #[serde(default)]
    pub seen_ms: u64,
}

impl Item {
    /// The kind and the object, such as `node_down:hk`.
    pub fn key(&self) -> String {
        self.kind.key()
    }

    /// As the control interface gives it.
    pub fn public(&self) -> AttentionItem {
        AttentionItem {
            key: self.key(),
            level: self.level,
            since_ms: self.since_ms,
            updated_ms: self.updated_ms,
            quiet: self.quiet,
            conclusion_level: crate::conclusions::attention_level(&self.kind),
            buttons: crate::conclusions::attention_buttons(&self.kind),
            text: crate::conclusions::sentence(&self.kind),
            kind: self.kind.clone(),
        }
    }
}

/// A key's FNV-1a hash: the same in every process and build, small to
/// keep for each key that ended.
pub(crate) fn fingerprint(key: &str) -> u64 {
    key.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// What raising a kind did.
#[derive(Debug, PartialEq)]
pub(crate) enum Raised {
    /// A new item, after `evicted` gave way to it.
    Added { evicted: Option<Item> },
    /// New data to announce.
    Updated,
    /// Nothing to announce.
    Unchanged,
}

/// The items that hold and when recently ended ones ended.
#[derive(Debug, Default)]
pub(crate) struct Table {
    items: Vec<Item>,
    /// Keys that ended within [`RETURNS_MS`], by [`fingerprint`], with when;
    /// the latest [`ITEMS`].
    ended: Vec<(u64, u64)>,
    /// The expiries told of, by [`expiry`]; the latest [`ITEMS`].
    told: Vec<u64>,
}

/// The fingerprint of the expiry `kind` is about: one subscription at one
/// time, of which it is told once that it is near and once that it passed.
fn expiry(kind: &AttentionKind) -> Option<u64> {
    match kind {
        AttentionKind::SubscriptionExpiring(s) | AttentionKind::SubscriptionExpired(s) => {
            Some(fingerprint(&format!("{}@{}", kind.key(), s.expire_ms)))
        }
        _ => None,
    }
}

impl Table {
    /// The table read back at `now_ms`: `items` that hold, what `ended` and
    /// the expiries `told` of.
    pub fn restore(items: Vec<Item>, ended: Vec<(u64, u64)>, told: Vec<u64>, now_ms: u64) -> Self {
        let mut table = Table { items, ended, told };
        table.items.truncate(ITEMS);
        table.told.truncate(ITEMS);
        for at in 0..table.items.len() {
            let kind = table.items[at].kind.clone();
            table.tell(&kind);
        }
        table.prune(now_ms);
        table
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    pub fn ended(&self) -> &[(u64, u64)] {
        &self.ended
    }

    pub fn told(&self) -> &[u64] {
        &self.told
    }

    /// Whether the expiry `kind` is about was told of before; from now on
    /// it was.
    fn tell(&mut self, kind: &AttentionKind) -> bool {
        let Some(expiry) = expiry(kind) else {
            return false;
        };
        if self.told.contains(&expiry) {
            return true;
        }
        if self.told.len() >= ITEMS {
            self.told.remove(0);
        }
        self.told.push(expiry);
        false
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    #[cfg(test)]
    pub fn get(&self, key: &str) -> Option<&Item> {
        self.items.iter().find(|i| is(&i.kind, key))
    }

    fn prune(&mut self, now_ms: u64) {
        self.ended
            .retain(|(_, at)| at.saturating_add(RETURNS_MS) > now_ms);
    }

    /// `kind` holds for the instance `hash` at `now_ms`: a new item, or
    /// new data for the one there.
    pub fn raise(&mut self, kind: AttentionKind, hash: u64, now_ms: u64) -> Raised {
        if let Some(item) = self.items.iter_mut().find(|i| same(&i.kind, &kind)) {
            item.seen_ms = item.seen_ms.max(now_ms);
            if item.kind == kind {
                return Raised::Unchanged;
            }
            let announce = shape(&item.kind) != shape(&kind)
                || item.updated_ms.saturating_add(UPDATE_MS) <= now_ms;
            item.kind = kind.clone();
            if !announce {
                return Raised::Unchanged;
            }
            item.updated_ms = now_ms;
            self.tell(&kind);
            return Raised::Updated;
        }
        self.prune(now_ms);
        let ended = fingerprint(&kind.key());
        let told = self.tell(&kind);
        let quiet = told
            || self
                .ended
                .iter()
                .any(|(k, at)| *k == ended && at.saturating_add(quiet_ms(&kind)) > now_ms);
        // Make room first, so the list never grows past its bound.
        let evicted = if self.items.len() >= ITEMS {
            self.items
                .iter()
                .enumerate()
                .min_by_key(|(_, i)| (i.level, i.since_ms))
                .map(|(i, _)| i)
                .map(|i| self.items.remove(i))
        } else {
            None
        };
        self.items.push(Item {
            level: level(&kind),
            kind,
            since_ms: now_ms,
            updated_ms: now_ms,
            quiet,
            hash,
            seen_ms: now_ms,
        });
        Raised::Added { evicted }
    }

    /// An attempt through the object of `key` failed at `now_ms`.
    pub fn seen(&mut self, key: &str, now_ms: u64) {
        if let Some(item) = self.items.iter_mut().find(|i| is(&i.kind, key)) {
            item.seen_ms = item.seen_ms.max(now_ms);
        }
    }

    /// What `of` picks was last seen to be wrong at `at_ms`.
    pub fn last_seen(&mut self, of: impl Fn(&AttentionKind) -> bool, at_ms: u64) {
        for item in self.items.iter_mut().filter(|i| of(&i.kind)) {
            item.seen_ms = at_ms.max(item.since_ms);
        }
    }

    /// Ends the item `key`, if there is one: as it was when it was last
    /// seen to be wrong.
    pub fn resolve(&mut self, key: &str, now_ms: u64) -> Option<Item> {
        let i = self.items.iter().position(|i| is(&i.kind, key))?;
        let mut item = self.items.remove(i);
        if !shows(&item.kind) {
            item.seen_ms = now_ms.max(item.since_ms);
        }
        self.prune(now_ms);
        let ended = fingerprint(key);
        self.ended.retain(|(k, _)| *k != ended);
        if self.ended.len() >= ITEMS {
            self.ended.remove(0);
        }
        self.ended.push((ended, now_ms));
        Some(item)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_control::types::{AttentionSubscriptionExpiry, TimingStage};

    const MINUTE: u64 = 60_000;

    fn node_at(name: &str, failures: u32, stage: TimingStage) -> AttentionKind {
        AttentionKind::NodeDown(AttentionNodeDown {
            outbound: name.into(),
            group: Some("proxy".into()),
            stage,
            failures,
            window_ms: 10_000,
        })
    }

    fn node(name: &str, failures: u32) -> AttentionKind {
        node_at(name, failures, TimingStage::Connect)
    }

    fn added(raised: Raised) -> bool {
        matches!(raised, Raised::Added { .. })
    }

    #[test]
    fn one_item_per_key_updated_in_place() {
        let mut table = Table::default();
        assert_eq!(
            table.raise(node("a", 3), 7, MINUTE),
            Raised::Added { evicted: None }
        );
        assert_eq!(table.raise(node("a", 3), 7, 2 * MINUTE), Raised::Unchanged);
        assert_eq!(table.items()[0].updated_ms, MINUTE);
        assert_eq!(table.items()[0].seen_ms, 2 * MINUTE);
        assert_eq!(table.raise(node("a", 5), 7, 3 * MINUTE), Raised::Updated);
        assert_eq!(table.items().len(), 1);
        let item = &table.items()[0];
        assert_eq!(item.key(), "node_down:a");
        assert_eq!((item.since_ms, item.updated_ms), (MINUTE, 3 * MINUTE));
        assert_eq!(item.level, AttentionLevel::Connectivity);
        assert!(!item.quiet);
    }

    #[test]
    fn new_numbers_are_announced_at_most_once_a_minute() {
        let mut table = Table::default();
        table.raise(node("a", 3), 7, 0);
        // Counts alone: kept at once, announced after a minute.
        assert_eq!(table.raise(node("a", 4), 7, 1_000), Raised::Unchanged);
        assert_eq!(table.get("node_down:a").unwrap().kind, node("a", 4));
        assert_eq!(
            table.raise(node("a", 5), 7, UPDATE_MS - 1),
            Raised::Unchanged
        );
        assert_eq!(table.raise(node("a", 6), 7, UPDATE_MS), Raised::Updated);
        assert_eq!(table.get("node_down:a").unwrap().updated_ms, UPDATE_MS);
        // Another stage is announced at once.
        assert_eq!(
            table.raise(node_at("a", 6, TimingStage::Tls), 7, UPDATE_MS + 1),
            Raised::Updated
        );
    }

    #[test]
    fn an_expiry_is_told_of_when_near_and_when_passed() {
        let of = |expire_ms| AttentionSubscriptionExpiry {
            subscription: "a".into(),
            expire_ms,
            managed: false,
        };
        let day = 24 * 60 * MINUTE;
        let mut table = Table::default();
        table.raise(AttentionKind::SubscriptionExpiring(of(9 * day)), 0, 6 * day);
        assert!(!table.items()[0].quiet);
        // The provider says nothing of it for a day, then the same again.
        table.resolve("subscription_expiring:a", 7 * day).unwrap();
        table.raise(AttentionKind::SubscriptionExpiring(of(9 * day)), 0, 8 * day);
        assert!(table.items()[0].quiet);
        // It passes: news, and not again after a restart.
        table.resolve("subscription_expiring:a", 9 * day).unwrap();
        table.raise(AttentionKind::SubscriptionExpired(of(9 * day)), 0, 9 * day);
        assert!(!table.items()[0].quiet);
        table.resolve("subscription_expired:a", 9 * day).unwrap();
        let mut table = Table::restore(
            table.items().to_vec(),
            table.ended().to_vec(),
            table.told().to_vec(),
            9 * day,
        );
        table.raise(AttentionKind::SubscriptionExpired(of(9 * day)), 0, 10 * day);
        assert!(table.items()[0].quiet);
        // Renewed, and that one passes unseen: news.
        table.resolve("subscription_expired:a", 10 * day).unwrap();
        table.raise(
            AttentionKind::SubscriptionExpired(of(40 * day)),
            0,
            41 * day,
        );
        assert!(!table.items()[0].quiet);
        // What held when this was not kept yet was told of.
        let held = Table::restore(table.items().to_vec(), Vec::new(), Vec::new(), 41 * day);
        assert_eq!(held.told().len(), 1);
    }

    #[test]
    fn holding_again_within_the_cooldown_is_quiet() {
        let mut table = Table::default();
        table.raise(node("a", 3), 7, 0);
        table.resolve("node_down:a", MINUTE).unwrap();
        assert!(added(table.raise(
            node("a", 3),
            7,
            MINUTE + COOLDOWN_MS - 1
        )));
        assert!(table.items()[0].quiet);
        table.resolve("node_down:a", 20 * MINUTE).unwrap();
        assert!(added(table.raise(
            node("a", 3),
            7,
            20 * MINUTE + COOLDOWN_MS
        )));
        assert!(!table.items()[0].quiet);
        // Another key is not quiet.
        table.resolve("node_down:a", 40 * MINUTE).unwrap();
        assert!(added(table.raise(node("b", 3), 7, 41 * MINUTE)));
        assert!(!table.get("node_down:b").unwrap().quiet);
    }

    /// What tells why is told on the first of the evenings it comes back,
    /// and again after one without it.
    #[test]
    fn what_comes_back_every_evening_is_told_once() {
        const HOUR: u64 = 60 * MINUTE;
        let slow = |network: &str| {
            AttentionKind::LocalNetworkSlow(AttentionLocalNetworkSlow {
                network: network.into(),
                stage: None,
                median_ms: None,
                reference_median_ms: None,
                cellular_median_ms: None,
                loss_rate: Some(0.05),
            })
        };
        let mut table = Table::default();
        for day in 0..7 {
            // Sooner or later, for longer or shorter.
            let evening = (day * 24 + 20 + day % 3) * HOUR;
            // A node that stops working is told every time.
            table.raise(node("a", 3), 7, evening);
            assert!(!table.get("node_down:a").unwrap().quiet);
            table.resolve("node_down:a", evening + HOUR).unwrap();
            table.raise(slow("home"), 0, evening);
            let item = table.get("local_network_slow:home").unwrap();
            assert_eq!(item.quiet, day > 0, "evening {day}");
            // Kept over a restart.
            table = Table::restore(
                table.items().to_vec(),
                table.ended().to_vec(),
                Vec::new(),
                evening,
            );
            table
                .resolve("local_network_slow:home", evening + 2 * HOUR)
                .unwrap();
        }
        // On another network it is news, and so it is after an evening off.
        let next = 8 * 24 * HOUR;
        table.raise(slow("work"), 0, next);
        assert!(!table.get("local_network_slow:work").unwrap().quiet);
        table.raise(slow("home"), 0, next + 20 * HOUR);
        assert!(!table.get("local_network_slow:home").unwrap().quiet);
    }

    #[test]
    fn the_earliest_of_the_lowest_level_gives_way() {
        let mut table = Table::default();
        for i in 0..ITEMS as u64 {
            table.raise(node(&format!("n{i}"), 3), 1, i);
        }
        assert_eq!(table.items().len(), ITEMS);
        let Raised::Added {
            evicted: Some(evicted),
        } = table.raise(node("last", 3), 1, 100)
        else {
            panic!("nothing gave way");
        };
        assert_eq!(evicted.key(), "node_down:n0");
        assert_eq!(table.items().len(), ITEMS);
        assert!(table.get("node_down:n0").is_none());
        assert!(table.get("node_down:last").is_some());
    }

    #[test]
    fn items_round_trip_through_json() {
        let mut table = Table::default();
        table.raise(node("a", 3), 7, 1);
        table.raise(
            AttentionKind::GroupDown(AttentionGroupDown {
                group: "auto".into(),
                members: 3,
                failed_members: 3,
            }),
            9,
            2,
        );
        let json = serde_json::to_value(table.items()).unwrap();
        assert_eq!(json[0]["kind"], "node_down");
        assert_eq!(json[0]["data"]["stage"], "connect");
        assert_eq!(json[1]["data"]["failed_members"], 3);
        let back: Vec<Item> = serde_json::from_value(json).unwrap();
        assert_eq!(back, table.items());
        let public = serde_json::to_value(table.items()[1].public()).unwrap();
        assert_eq!(public["key"], "group_down:auto");
        assert_eq!(public["level"], "connectivity");
        assert_eq!(public["kind"], "group_down");
        assert!(public.get("hash").is_none());
    }
}
