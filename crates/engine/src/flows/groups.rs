//! `flows.groups`: the kept flows counted by origin and target.
use rivulet_control::types::{
    Flow, FlowAxis, FlowGroup, FlowGroups, FlowGroupsQuery, FlowOrigin, FlowOriginKind, FlowState,
    FlowTarget, FlowTargetKind,
};
use std::collections::HashMap;

/// First-level groups returned when the query sets no limit.
const DEFAULT_LIMIT: u32 = 500;

/// What a group counts of one flow.
pub(crate) struct Item {
    pub origin: FlowOrigin,
    pub target: FlowTarget,
    /// The outbound routing chose; none for a rejected flow.
    pub outbound: Option<String>,
    pub state: FlowState,
    pub network_id: Option<String>,
    pub started_ms: u64,
    pub ended_ms: Option<u64>,
    pub failed: bool,
    pub uploaded_bytes: u64,
    pub downloaded_bytes: u64,
    pub upload_rate: u64,
    pub download_rate: u64,
}

impl Item {
    /// A closed or rejected record; none for one without an origin or a
    /// target (from an older kernel).
    pub fn of(flow: &Flow) -> Option<Self> {
        Some(Self {
            origin: flow.origin.clone()?,
            target: flow.target.clone()?,
            outbound: Some(flow.route.outbound.clone())
                .filter(|o| !o.is_empty() && flow.state != FlowState::Rejected),
            state: flow.state,
            network_id: flow.network_id.clone(),
            started_ms: flow.started_ms,
            ended_ms: flow.ended_ms,
            failed: flow
                .timing
                .as_ref()
                .is_some_and(|t| t.failed_stage.is_some()),
            uploaded_bytes: flow.uploaded_bytes,
            downloaded_bytes: flow.downloaded_bytes,
            upload_rate: 0,
            download_rate: 0,
        })
    }
    /// Whether the query counts the flow, at `now_ms`.
    pub fn wanted(&self, query: &FlowGroupsQuery, now_ms: u64) -> bool {
        let end = self.ended_ms.unwrap_or(now_ms);
        !(query.exclude_rivulet && self.origin.kind == FlowOriginKind::Rivulet)
            && query
                .network_id
                .as_ref()
                .is_none_or(|id| self.network_id.as_ref() == Some(id))
            && query.since_ms.is_none_or(|since| end >= since)
            && query.until_ms.is_none_or(|until| self.started_ms < until)
    }
    fn last_ms(&self) -> u64 {
        match self.state {
            FlowState::Closed | FlowState::Rejected => self.ended_ms.unwrap_or(self.started_ms),
            _ => self.started_ms,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum Key {
    Origin(FlowOriginKind, String),
    Target(FlowTargetKind, String),
}

/// How the flows to one host went.
#[derive(Default)]
struct Host {
    /// When the last one that got through began.
    through: Option<u64>,
    /// When those that failed began.
    failed: Vec<u64>,
}

impl Host {
    /// Whether it is in trouble, by the rule `FlowTiming::failed_stage`
    /// tells everyone who counts.
    fn in_trouble(&self) -> bool {
        let since = |at: &&u64| self.through.is_none_or(|through| **at > through);
        let failed = self.failed.iter().filter(since).count();
        failed > usize::from(self.through.is_some())
    }
}

/// A group being counted, with the flows of each outbound.
#[derive(Default)]
struct Tally {
    group: FlowGroup,
    hosts: HashMap<String, Host>,
    /// Flows and bytes by outbound.
    outbounds: HashMap<String, (u64, u64)>,
}

impl Tally {
    fn new(group: FlowGroup) -> Self {
        Self {
            group,
            hosts: HashMap::new(),
            outbounds: HashMap::new(),
        }
    }
    fn count(&mut self, item: &Item) {
        count(&mut self.group, item);
        let through = item.downloaded_bytes > 0 && item.state != FlowState::Rejected;
        if item.failed || through {
            let host = item.target.host.as_ref().unwrap_or(&item.target.key);
            if !self.hosts.contains_key(host) {
                self.hosts.insert(host.clone(), Host::default());
            }
            let host = self.hosts.get_mut(host).expect("just added");
            if item.failed {
                host.failed.push(item.started_ms);
            } else {
                host.through = host.through.max(Some(item.started_ms));
            }
        }
        if let Some(outbound) = &item.outbound {
            let (flows, bytes) = self.outbounds.entry(outbound.clone()).or_default();
            *flows += 1;
            *bytes += item.uploaded_bytes + item.downloaded_bytes;
        }
    }
    /// The group with its outbound summary.
    fn finish(self) -> FlowGroup {
        let mut group = self.group;
        group.failed_hosts = self.hosts.values().filter(|h| h.in_trouble()).count() as u64;
        group.other_outbounds =
            u32::try_from(self.outbounds.len().saturating_sub(1)).unwrap_or(u32::MAX);
        group.outbound = self
            .outbounds
            .into_iter()
            .max_by(|(a, x), (b, y)| x.cmp(y).then_with(|| b.cmp(a)))
            .map(|(name, _)| name);
        group
    }
}

/// A first-level group being counted, with its second level.
struct Counting {
    tally: Tally,
    inner: HashMap<Key, Tally>,
}

fn key(axis: FlowAxis, item: &Item) -> (Key, FlowGroup) {
    match axis {
        FlowAxis::Origin => (
            Key::Origin(item.origin.kind, item.origin.key.clone()),
            FlowGroup {
                origin: Some(item.origin.clone()),
                ..FlowGroup::default()
            },
        ),
        FlowAxis::Target => (
            Key::Target(item.target.kind, item.target.key.clone()),
            FlowGroup {
                target: Some(FlowTarget {
                    host: None,
                    ..item.target.clone()
                }),
                ..FlowGroup::default()
            },
        ),
    }
}

fn count(group: &mut FlowGroup, item: &Item) {
    group.flows += 1;
    match item.state {
        FlowState::Rejected => group.rejected += 1,
        FlowState::Closed => group.failed += u64::from(item.failed),
        _ => group.active += 1,
    }
    group.uploaded_bytes += item.uploaded_bytes;
    group.downloaded_bytes += item.downloaded_bytes;
    group.upload_rate += item.upload_rate;
    group.download_rate += item.download_rate;
    group.last_ms = group.last_ms.max(item.last_ms());
}

/// Most recent first, then by kind and key.
fn sort(groups: &mut [FlowGroup]) {
    let order = |g: &FlowGroup| {
        (
            std::cmp::Reverse(g.last_ms),
            g.origin.as_ref().map(|o| (o.kind, o.key.clone())),
            g.target.as_ref().map(|t| (t.kind, t.key.clone())),
        )
    };
    groups.sort_by_cached_key(order);
}

/// Groups the `items` the query wants by its axis, then by the other.
pub(crate) fn group(
    items: impl IntoIterator<Item = Item>,
    query: &FlowGroupsQuery,
    now_ms: u64,
) -> FlowGroups {
    let other = match query.by {
        FlowAxis::Origin => FlowAxis::Target,
        FlowAxis::Target => FlowAxis::Origin,
    };
    let mut first: HashMap<Key, Counting> = HashMap::new();
    for item in items {
        if !item.wanted(query, now_ms) {
            continue;
        }
        let (outer, empty) = key(query.by, &item);
        let counting = first.entry(outer).or_insert_with(|| Counting {
            tally: Tally::new(empty),
            inner: HashMap::new(),
        });
        counting.tally.count(&item);
        let (inner, empty) = key(other, &item);
        counting
            .inner
            .entry(inner)
            .or_insert_with(|| Tally::new(empty))
            .count(&item);
    }
    let total = first.len() as u64;
    let mut groups: Vec<FlowGroup> = first
        .into_values()
        .map(|c| {
            let mut group = c.tally.finish();
            group.groups = c.inner.into_values().map(Tally::finish).collect();
            sort(&mut group.groups);
            group
        })
        .collect();
    sort(&mut groups);
    groups.truncate(query.limit.unwrap_or(DEFAULT_LIMIT) as usize);
    FlowGroups {
        by: query.by,
        groups,
        total,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(app: &str, name: Option<&str>, outbound: Option<&str>, bytes: u64) -> Item {
        Item {
            origin: FlowOrigin {
                kind: FlowOriginKind::App,
                key: app.into(),
                name: name.map(Into::into),
            },
            target: FlowTarget {
                kind: FlowTargetKind::Domain,
                key: "example.com".into(),
                host: None,
                name: None,
                site: None,
            },
            outbound: outbound.map(Into::into),
            state: if outbound.is_some() {
                FlowState::Closed
            } else {
                FlowState::Rejected
            },
            network_id: None,
            started_ms: 1,
            ended_ms: Some(2),
            failed: false,
            uploaded_bytes: 0,
            downloaded_bytes: bytes,
            upload_rate: 0,
            download_rate: 0,
        }
    }

    /// A host that is tried again and again is one, and one that works again
    /// is none.
    #[test]
    fn groups_count_the_hosts_in_trouble() {
        let flow = |host: &str, started_ms: u64, failed: bool| {
            let mut item = item("browser", None, Some("tokyo"), u64::from(!failed));
            item.target.host = Some(host.into());
            (item.started_ms, item.failed) = (started_ms, failed);
            item
        };
        let mut items = vec![
            flow("example.com", 1, false),
            // Once is nothing for one that works, and what it got over is not either.
            flow("example.com", 2, true),
            flow("back.example.com", 1, true),
            flow("back.example.com", 2, true),
            flow("back.example.com", 3, false),
            // Worked, and does not any more.
            flow("gone.example.com", 1, false),
            flow("gone.example.com", 2, true),
            flow("gone.example.com", 3, true),
        ];
        items.extend((0..13).map(|i| flow("collector.example.com", i, true)));
        let groups = group(items, &FlowGroupsQuery::default(), 20);
        let app = &groups.groups[0];
        assert_eq!((app.failed, app.failed_hosts), (18, 2));
        assert_eq!(app.groups[0].failed_hosts, 2);
    }

    /// Each group names the outbound most of its flows went to and counts
    /// the others; refusals go to none, and an origin is one group
    /// whatever name it was shown with.
    #[test]
    fn groups_name_their_main_outbound() {
        let items = [
            item("org.example.app", Some("Example"), Some("tokyo"), 10),
            item("org.example.app", None, Some("tokyo"), 10),
            item("org.example.app", Some("Example"), Some("direct"), 500),
            item("org.example.app", Some("Example"), None, 0),
            // Equal flows: the more bytes, then the first name.
            item("tie", None, Some("b"), 5),
            item("tie", None, Some("a"), 5),
            item("refused", None, None, 0),
        ];
        let groups = group(items, &FlowGroupsQuery::default(), 10);
        let by = |key: &str| {
            groups
                .groups
                .iter()
                .find(|g| g.origin.as_ref().unwrap().key == key)
                .unwrap()
        };
        assert_eq!(groups.total, 3);
        let app = by("org.example.app");
        assert_eq!(app.flows, 4);
        assert_eq!(
            (app.outbound.as_deref(), app.other_outbounds),
            (Some("tokyo"), 1)
        );
        // The second level is summed the same way.
        assert_eq!(
            (
                app.groups[0].outbound.as_deref(),
                app.groups[0].other_outbounds
            ),
            (Some("tokyo"), 1)
        );
        let tie = by("tie");
        assert_eq!(
            (tie.outbound.as_deref(), tie.other_outbounds),
            (Some("a"), 1)
        );
        let refused = by("refused");
        assert_eq!(
            (refused.outbound.as_deref(), refused.other_outbounds),
            (None, 0)
        );
    }
}
