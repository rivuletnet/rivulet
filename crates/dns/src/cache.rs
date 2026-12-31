//! Answer cache shared by all servers, keyed per server, with in-flight merging.
mod answer;
use crate::{
    group::GroupReport,
    message::{self, Question},
    upstream::Upstream,
};
use answer::Answer;
use hickory_proto::{
    op::Message,
    rr::{Name, RecordType},
    serialize::binary::BinDecodable,
};
use ipnet::IpNet;
use rivulet_core::{
    error::{FlowError, FlowErrorKind},
    tag::Tag,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::watch, time::Instant};

/// Cache-wide limits.
#[derive(Clone, Copy, Debug)]
pub struct CacheOptions {
    /// Upper bound on the estimated memory of stored answers, in bytes.
    pub capacity: usize,
    /// TTL given to records of an answer served after it expired.
    pub stale_ttl: u32,
}
impl Default for CacheOptions {
    fn default() -> Self {
        Self {
            capacity: 4 << 20,
            stale_ttl: 1,
        }
    }
}

/// How an answer was obtained, for explanations.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CacheStatus {
    /// Queried upstream; no usable entry existed.
    Miss,
    /// Served from an unexpired entry.
    Hit,
    /// Served from an expired entry; a background refresh was started or is running.
    Stale,
    /// Joined an identical query already in flight.
    Merged,
}

/// Counters for observing the cache.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
pub struct CacheStats {
    /// Stored entries.
    pub entries: usize,
    /// Estimated memory of stored entries, in bytes.
    pub bytes: usize,
    /// Queries currently in flight upstream.
    pub in_flight: usize,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct Key {
    // Instance identities are local to one engine. They separate in-flight
    // requests too, even when a reload replaces a node under the same name.
    proxy: Option<u64>,
    network_dns: bool,
    // Uncompressed labels preserve arbitrary DNS names without retaining
    // the inline storage of a decoded Name.
    name: Box<[u8]>,
    kind: RecordType,
    node_lookup: bool,
    server: Tag,
    subnet: Option<IpNet>,
}

fn pack_name(name: &Name) -> Box<[u8]> {
    let mut bytes = Vec::with_capacity(name.len() + 1);
    for label in name.iter() {
        bytes.push(label.len() as u8);
        bytes.extend_from_slice(label);
    }
    bytes.push(0);
    bytes.into_boxed_slice()
}

struct Entry {
    answer_server: Option<Tag>,
    message: Arc<Answer>,
    stored: Instant,
    expires: Instant,
    size: usize,
    tick: u64,
    /// Stored while the network was unverified ([`Cache::set_unverified`]).
    provisional: bool,
}

/// Longest an answer obtained on an unverified network is kept.
pub const PROVISIONAL_TTL: u32 = 1;

// What followers of an in-flight query receive.
type Shared = Result<
    (
        Arc<Message>,
        Option<Arc<GroupReport>>,
        Option<Arc<crate::AnswerPath>>,
    ),
    (
        FlowErrorKind,
        Arc<str>,
        Option<Arc<rivulet_core::reason::Reason>>,
    ),
>;

#[derive(Default)]
struct State {
    names: answer::Names,
    // Both indexes share a compact key. Move it on LRU hits.
    // Box the entry so spare hash buckets only cost two pointers.
    entries: HashMap<Arc<Key>, Box<Entry>>,
    lru: BTreeMap<u64, Arc<Key>>,
    tick: u64,
    bytes: usize,
    // Queries in flight, with the id of the task that owns each marker.
    in_flight: HashMap<Key, (u64, watch::Receiver<Option<Shared>>)>,
    next_task: u64,
    // Advanced by every flush, so answers of queries started before it are not stored.
    epoch: u64,
    // Queries on an earlier platform path may no longer be delivered, even if already complete.
    network_epoch: u64,
    // Answers stored now are provisional.
    unverified: bool,
    // When each server last gave an address, one entry per configured server.
    served: HashMap<Tag, Instant>,
}
impl State {
    fn finish(&mut self, key: &Key, task: u64) {
        if self.in_flight.get(key).is_some_and(|(id, _)| *id == task) {
            self.in_flight.remove(key);
        }
    }
}
impl State {
    fn clear(&mut self) {
        // A full cache can leave a large bucket array even after a
        // network change. Return it with the answers.
        self.entries = HashMap::new();
        self.names = answer::Names::default();
        self.lru.clear();
        self.bytes = 0;
        self.in_flight.clear();
        self.served.clear();
        self.epoch += 1;
    }
    fn touch(&mut self, key: &Key) {
        self.tick += 1;
        let tick = self.tick;
        if let Some(entry) = self.entries.get_mut(key) {
            let stored = self.lru.remove(&entry.tick).expect("indexed cache entry");
            entry.tick = tick;
            self.lru.insert(tick, stored);
        }
    }
    fn remove(&mut self, key: &Key) {
        if let Some(entry) = self.entries.remove(key) {
            self.lru.remove(&entry.tick);
            self.bytes -= entry.size;
        }
    }
    fn insert(&mut self, key: Key, mut entry: Entry, capacity: usize) {
        self.remove(&key);
        if entry.size > capacity {
            return;
        }
        self.tick += 1;
        entry.tick = self.tick;
        self.bytes += entry.size;
        let key = Arc::new(key);
        self.lru.insert(self.tick, key.clone());
        self.entries.insert(key, Box::new(entry));
        while self.bytes > capacity {
            let Some((_, oldest)) = self.lru.pop_first() else {
                break;
            };
            if let Some(e) = self.entries.remove(&oldest) {
                self.bytes -= e.size;
            }
        }
    }
}

/// Answer cache shared by all servers. Cloning shares the storage.
///
/// Entries are keyed by question, server tag and client subnet, so servers
/// never see each other's answers. The engine keeps one cache across
/// configuration snapshots, calling [`Cache::flush_server`] for servers whose
/// configuration changed and [`Cache::flush`] on network changes.
#[derive(Clone)]
pub struct Cache {
    state: Arc<Mutex<State>>,
    options: CacheOptions,
}
impl std::fmt::Debug for Cache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cache")
            .field("options", &self.options)
            .field("stats", &self.stats())
            .finish()
    }
}
impl Default for Cache {
    fn default() -> Self {
        Self::new(CacheOptions::default())
    }
}

/// A cache entry in a form another process can load ([`Cache::export`],
/// [`Cache::import`]), for an upgrade that keeps the cache.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExportedAnswer {
    /// Answer from the implicit network resolver, independent of configured server tags.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub network_dns: bool,
    /// The answer was obtained for a node transport address.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub node_lookup: bool,
    /// Winning member of a cached group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer_server: Option<Tag>,
    /// The question's name, lowercase and fully qualified.
    pub name: String,
    /// The question's record type.
    pub record_type: u16,
    /// The server that answered.
    pub server: String,
    /// The client subnet the answer is for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subnet: Option<String>,
    /// The answer in wire format.
    pub message: Vec<u8>,
    /// How long ago it was stored, in milliseconds.
    pub age_ms: u64,
    /// Milliseconds until it expires; negative when it already has.
    pub expires_in_ms: i64,
    /// Stored while the network was unverified.
    #[serde(default)]
    pub provisional: bool,
}

/// A served answer with how it was obtained.
#[derive(Clone, Debug)]
pub struct Cached {
    /// Path of the live exchange, when the resolver chose one at runtime.
    pub path: Option<Arc<crate::AnswerPath>>,
    /// Actual answering member of a group.
    pub answer_server: Option<Tag>,
    /// The answer, with TTLs adjusted to the time served.
    pub message: Message,
    /// Cache involvement.
    pub status: CacheStatus,
    /// Member results, when a server group produced the answer upstream.
    pub group: Option<Arc<GroupReport>>,
}

impl Cache {
    /// Approximate retained bytes, including both indexes. Hash tables
    /// reserve one control byte per bucket and leave about 1/8 free.
    pub fn estimated_bytes(&self) -> usize {
        let state = self.state.lock().unwrap();
        let buckets = state.entries.capacity() * 8 / 7;
        let arc = 2 * size_of::<usize>();
        let fixed =
            2 * arc + size_of::<Key>() + size_of::<Entry>() + size_of::<(u64, Arc<Key>)>() * 3 / 2;
        state.names.bytes()
            + buckets * (size_of::<(Arc<Key>, Box<Entry>)>() + 1)
            + state
                .entries
                .iter()
                .map(|(k, e)| fixed + k.name.len() + e.message.bytes())
                .sum::<usize>()
    }

    /// Creates an empty cache.
    pub fn new(options: CacheOptions) -> Self {
        Self {
            state: Arc::default(),
            options,
        }
    }
    /// Discards every entry of one server.
    pub fn flush_server(&self, server: &Tag) {
        let mut state = self.state.lock().unwrap();
        let keys: Vec<_> = state
            .entries
            .keys()
            .filter(|k| k.proxy.is_none() && !k.network_dns && &k.server == server)
            .cloned()
            .collect();
        for key in keys {
            state.remove(&key);
        }
        state
            .in_flight
            .retain(|k, _| k.proxy.is_some() || &k.server != server);
        state.epoch += 1;
    }
    /// Whether `server` itself gave an address for some name within
    /// [`SERVES`].
    pub(crate) fn serves(&self, server: &Tag) -> bool {
        let state = self.state.lock().unwrap();
        state
            .served
            .get(server)
            .is_some_and(|at| at.elapsed() < crate::SERVES)
    }
    /// Discards every entry.
    pub fn flush(&self) {
        self.state.lock().unwrap().clear();
    }

    /// Publishes a change of physical network atomically with the removal of
    /// cached answers. Also invalidates completed exchanges not yet delivered.
    pub fn update_network(&self, changed: impl FnOnce() -> bool) {
        let mut state = self.state.lock().unwrap();
        if changed() {
            state.network_epoch = state.network_epoch.wrapping_add(1);
            state.clear();
        }
    }
    /// Marks the network unverified, or verified again. While it is
    /// unverified (after a network change, or while connections through
    /// proxy nodes fail, as behind a Wi-Fi login page that answers every
    /// name with its own address), answers are kept at most
    /// [`PROVISIONAL_TTL`] seconds and never served stale. Once verified,
    /// every answer stored meanwhile is dropped, and queries still in
    /// flight from then are not stored.
    pub fn set_unverified(&self, unverified: bool) {
        let mut state = self.state.lock().unwrap();
        if state.unverified == unverified {
            return;
        }
        state.unverified = unverified;
        if !unverified {
            let keys: Vec<_> = state
                .entries
                .iter()
                .filter(|(_, e)| e.provisional)
                .map(|(k, _)| k.clone())
                .collect();
            for key in keys {
                state.remove(&key);
            }
            state.epoch += 1;
        }
    }
    /// Every entry, oldest first by use, for [`Cache::import`] in another
    /// process.
    pub fn export(&self) -> Vec<ExportedAnswer> {
        let state = self.state.lock().unwrap();
        let now = Instant::now();
        state
            .lru
            .values()
            .filter(|key| key.proxy.is_none())
            .filter_map(|key| {
                let entry = state.entries.get(key)?;
                let name = Name::from_bytes(&key.name).ok()?;
                let expires_in_ms = if entry.expires >= now {
                    i64::try_from(entry.expires.duration_since(now).as_millis()).unwrap_or(i64::MAX)
                } else {
                    -i64::try_from(now.duration_since(entry.expires).as_millis())
                        .unwrap_or(i64::MAX)
                };
                Some(ExportedAnswer {
                    network_dns: key.network_dns,
                    node_lookup: key.node_lookup,
                    answer_server: entry.answer_server.clone(),
                    name: name.to_ascii(),
                    record_type: u16::from(key.kind),
                    server: key.server.to_string(),
                    subnet: key.subnet.map(|n| n.to_string()),
                    message: match entry.message.as_ref() {
                        Answer::Wire(wire) => wire.to_vec(),
                        packed => packed.expand(&name).ok()?.to_vec().ok()?,
                    },
                    age_ms: u64::try_from(now.duration_since(entry.stored).as_millis())
                        .unwrap_or(u64::MAX),
                    expires_in_ms,
                    provisional: entry.provisional,
                })
            })
            .collect()
    }

    /// Adds entries another process exported, keeping their ages. Entries
    /// that do not parse are skipped. Returns how many were added.
    pub fn import(&self, answers: Vec<ExportedAnswer>) -> usize {
        let mut state = self.state.lock().unwrap();
        let now = Instant::now();
        let mut added = 0;
        for answer in answers {
            let (Ok(name), Ok(server), Ok(message)) = (
                hickory_proto::rr::Name::from_ascii(&answer.name),
                Tag::new(&answer.server),
                Message::from_vec(&answer.message),
            ) else {
                continue;
            };
            let subnet = match answer.subnet.as_deref().map(str::parse::<IpNet>) {
                None => None,
                Some(Ok(net)) => Some(net),
                Some(Err(_)) => continue,
            };
            let mut question = Question::new(
                &name,
                hickory_proto::rr::RecordType::from(answer.record_type),
            );
            question.node_lookup = answer.node_lookup;
            let stored = now
                .checked_sub(Duration::from_millis(answer.age_ms))
                .unwrap_or(now);
            let expires = if answer.expires_in_ms >= 0 {
                now + Duration::from_millis(answer.expires_in_ms.unsigned_abs())
            } else {
                now.checked_sub(Duration::from_millis(answer.expires_in_ms.unsigned_abs()))
                    .unwrap_or(now)
            };
            let size = answer.message.len() + question.name().len() + ENTRY_OVERHEAD;
            let key = Key {
                proxy: None,
                network_dns: answer.network_dns,
                name: pack_name(question.name()),
                kind: question.query_type(),
                node_lookup: question.node_lookup,
                server,
                subnet,
            };
            let packed = Arc::new(Answer::pack(
                &mut state.names,
                &message,
                question.name(),
                question.query_type(),
                answer.message,
            ));
            state.insert(
                key,
                Entry {
                    message: packed,
                    answer_server: answer.answer_server,
                    stored,
                    expires,
                    size,
                    tick: 0,
                    provisional: answer.provisional,
                },
                self.options.capacity,
            );
            added += 1;
        }
        added
    }

    /// Current counters.
    pub fn stats(&self) -> CacheStats {
        let state = self.state.lock().unwrap();
        CacheStats {
            entries: state.entries.len(),
            bytes: state.bytes,
            in_flight: state.in_flight.len(),
        }
    }

    /// Answers a question for a server through the cache.
    pub async fn query(
        &self,
        server: &Arc<dyn Upstream>,
        question: &Question,
    ) -> Result<Cached, FlowError> {
        self.query_scoped(server, question, false, question.node_lookup, None)
            .await
    }
    pub(crate) async fn query_scoped(
        &self,
        server: &Arc<dyn Upstream>,
        question: &Question,
        network_dns: bool,
        node_lookup: bool,
        proxy: Option<u64>,
    ) -> Result<Cached, FlowError> {
        let info = server.info();
        let policy = info.cache;
        let key = Key {
            proxy,
            network_dns,
            name: pack_name(question.name()),
            kind: question.query_type(),
            node_lookup,
            server: info.tag.clone(),
            subnet: info.client_subnet,
        };
        let (mut receiver, status, network_epoch) = {
            let mut state = self.state.lock().unwrap();
            let now = Instant::now();
            if let Some(entry) = state.entries.get(&key) {
                if entry.expires > now {
                    let answer = entry.message.clone();
                    let elapsed = now.duration_since(entry.stored).as_secs();
                    let answer_server = entry.answer_server.clone();
                    state.touch(&key);
                    drop(state);
                    let mut message = answer.expand(question.name())?;
                    message::age(
                        &mut message,
                        u32::try_from(elapsed).unwrap_or(u32::MAX),
                        policy.min_ttl,
                        policy.max_ttl,
                    );

                    return Ok(Cached {
                        message,
                        path: None,
                        status: CacheStatus::Hit,
                        group: None,
                        answer_server,
                    });
                }
                // RFC 8767: stale answers are served only for a bounded time.
                if policy.serve_stale
                    && !entry.provisional
                    && now.duration_since(entry.expires) <= policy.max_stale
                {
                    let answer = entry.message.clone();
                    let answer_server = entry.answer_server.clone();
                    state.touch(&key);
                    if !state.in_flight.contains_key(&key) {
                        let receiver = self.start(&mut state, key, question, server.clone());
                        drop(receiver);
                    }
                    drop(state);
                    let mut message = answer.expand(question.name())?;
                    message::set_ttl(&mut message, self.options.stale_ttl);
                    return Ok(Cached {
                        message,
                        path: None,
                        status: CacheStatus::Stale,
                        group: None,
                        answer_server,
                    });
                }
                state.remove(&key);
            }
            let (receiver, status) = match state.in_flight.get(&key) {
                Some((_, receiver)) => (receiver.clone(), CacheStatus::Merged),
                None => (
                    self.start(&mut state, key, question, server.clone()),
                    CacheStatus::Miss,
                ),
            };
            (receiver, status, state.network_epoch)
        };
        let shared = receiver
            .wait_for(Option::is_some)
            .await
            .map_err(|_| FlowError::new(FlowErrorKind::Cancelled, "query task ended"))?
            .clone()
            .expect("waited for a value");
        if self.state.lock().unwrap().network_epoch != network_epoch {
            return Err(FlowError::new(
                FlowErrorKind::Cancelled,
                "physical network changed during DNS lookup",
            ));
        }
        match shared {
            Ok((message, group, path)) => {
                let mut message = (*message).clone();
                message::age(&mut message, 0, policy.min_ttl, policy.max_ttl);
                // Clients must not keep a provisional answer longer either.
                if self.state.lock().unwrap().unverified {
                    message::set_ttl(&mut message, PROVISIONAL_TTL);
                }
                Ok(Cached {
                    message,
                    status,
                    path,
                    answer_server: group
                        .as_deref()
                        .and_then(GroupReport::answer_server)
                        .cloned(),
                    group,
                })
            }
            Err((kind, text, reason)) => {
                let mut error = FlowError::new(kind, text.to_string());
                if let Some(reason) = reason {
                    error = error.with_reason((*reason).clone());
                }
                Err(error)
            }
        }
    }

    // Spawns the upstream query so it completes, and fills the cache, even if
    // every waiting caller goes away.
    fn start(
        &self,
        state: &mut State,
        key: Key,
        question: &Question,
        server: Arc<dyn Upstream>,
    ) -> watch::Receiver<Option<Shared>> {
        let (sender, receiver) = watch::channel(None);
        let task = state.next_task;
        state.next_task += 1;
        let epoch = state.epoch;
        state
            .in_flight
            .insert(key.clone(), (task, receiver.clone()));
        let cache = self.clone();
        let mut question = question.clone();
        question.node_lookup = key.node_lookup;
        crate::router::spawn_query(async move {
            // Remove the in-flight marker even if the exchange panics.
            struct Done(Cache, Option<Key>, u64);
            impl Drop for Done {
                fn drop(&mut self) {
                    if let Some(key) = self.1.take() {
                        self.0.state.lock().unwrap().finish(&key, self.2);
                    }
                }
            }
            let mut done = Done(cache, Some(key), task);
            let exchange = server.exchange(&question).await;
            let group = exchange.group.map(Arc::new);
            let shared = match exchange.result {
                Ok(message) => {
                    let message = Arc::new(message);
                    let key = done.1.take().expect("key present");
                    let cache = &done.0;
                    let mut state = cache.state.lock().unwrap();
                    state.finish(&key, task);
                    if state.epoch == epoch {
                        if message::leads_somewhere(&message) {
                            state.served.insert(key.server.clone(), Instant::now());
                        }
                        cache.store(
                            &mut state,
                            key,
                            &message,
                            question.name(),
                            server.info().cache,
                            group
                                .as_deref()
                                .and_then(GroupReport::answer_server)
                                .cloned(),
                        );
                    }
                    Ok((message, group, exchange.path))
                }
                Err(e) => Err((
                    e.kind,
                    Arc::from(e.to_string()),
                    e.reason().cloned().map(Arc::new),
                )),
            };
            sender.send_replace(Some(shared));
            drop(done);
        });
        receiver
    }

    fn store(
        &self,
        state: &mut State,
        key: Key,
        message: &Arc<Message>,
        name: &Name,
        policy: crate::settings::CachePolicy,
        answer_server: Option<Tag>,
    ) {
        if !policy.enabled {
            return;
        }
        let Some(ttl) = message::cache_ttl(message, key.kind) else {
            return;
        };
        let mut ttl = ttl
            .max(policy.min_ttl)
            .min(policy.max_ttl.unwrap_or(u32::MAX));
        if state.unverified {
            ttl = ttl.min(PROVISIONAL_TTL);
        }
        if ttl == 0 {
            return;
        }
        let now = Instant::now();
        let provisional;
        let message = if state.unverified {
            let mut capped = (**message).clone();
            message::set_ttl(&mut capped, PROVISIONAL_TTL);
            provisional = Arc::new(capped);
            &provisional
        } else {
            message
        };
        let Ok(wire) = message.to_vec() else {
            return;
        };
        let size = wire.len() + name.len() + ENTRY_OVERHEAD;
        let packed = Arc::new(Answer::pack(
            &mut state.names,
            message,
            name,
            key.kind,
            wire,
        ));
        state.insert(
            key,
            Entry {
                answer_server,
                message: packed,
                stored: now,
                expires: now + Duration::from_secs(ttl.into()),
                size,
                tick: 0,
                provisional: state.unverified,
            },
            self.options.capacity,
        );
    }
}

/// Keep the existing admission budget independent of the in-memory codec.
const ENTRY_OVERHEAD: usize = 256;
