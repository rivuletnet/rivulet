//! Owned byte ranges with disjoint, zero-copy splits and bounded storage reuse.
use bytes::BytesMut;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    mem,
    ops::{Bound, Deref, RangeBounds},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicUsize, Ordering},
    },
};

/// Pool accounting in storage bytes. Overflow allocations are outside the pool.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PoolStats {
    /// Bytes backing one or more outstanding pooled buffers.
    pub used: usize,
    /// Retained bytes immediately available for reuse.
    pub idle: usize,
}
const SHARDS: usize = 16;
// Large buffers often cross threads between a socket and the userspace
// stack. Their size class needs one free list that both sides can reuse.
const SHARED_CLASS_MIN: usize = 16 << 10;
const SMALL_IDLE_SHARED_CLASS_MIN: usize = 8 << 10;
static NEXT_SHARD: AtomicUsize = AtomicUsize::new(0);
thread_local! {
    static SHARD: usize = NEXT_SHARD.fetch_add(1, Ordering::Relaxed) % SHARDS;
}

type Free = BTreeMap<usize, Vec<BytesMut>>;

// Keep the locks of active workers off each other's cache lines.
#[repr(align(128))]
#[derive(Debug, Default)]
struct Shard(Mutex<Free>);

/// Shared power-of-two size classes, bounded across both active and idle slabs.
#[derive(Clone)]
pub struct BufPool {
    shared: Arc<Shared>,
}

#[derive(Debug)]
struct Shared {
    limit: usize,
    idle_limit: usize,
    shards: [Shard; SHARDS],
    /// The budget is shared even though the free lists prefer their local worker.
    allocated: AtomicUsize,
    idle: AtomicUsize,
    /// The lowest idle byte count since the last trim.
    /// Changes to these counts are made while holding the affected shard.
    low_idle: AtomicUsize,
    /// Bytes of live overflow buffers (see [`BufPool::heap_bytes`]).
    heap: AtomicUsize,
}
impl Shared {
    fn local(&self, class: usize) -> MutexGuard<'_, Free> {
        let share = class >= SHARED_CLASS_MIN
            || (class >= SMALL_IDLE_SHARED_CLASS_MIN && self.idle_limit < self.limit);
        let shard = if share {
            class.trailing_zeros() as usize % SHARDS
        } else {
            SHARD.try_with(|&shard| shard).unwrap_or(0)
        };
        self.shards[shard].0.lock().unwrap()
    }

    // Full-budget lookups, snapshots and trims take every shard in this order.
    // The fast path never holds a shard while waiting for another.
    fn all(&self) -> [MutexGuard<'_, Free>; SHARDS] {
        self.shards.each_ref().map(|shard| shard.0.lock().unwrap())
    }

    fn take_idle(&self, free: &mut Free, class: usize) -> Option<BytesMut> {
        let data = free.get_mut(&class)?.pop()?;
        let idle = self.idle.fetch_sub(class, Ordering::Relaxed) - class;
        if idle < self.low_idle.load(Ordering::Relaxed) {
            self.low_idle.fetch_min(idle, Ordering::Relaxed);
        }
        Some(data)
    }

    fn reserve(&self, class: usize) -> bool {
        self.allocated
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |allocated| {
                (class <= self.limit - allocated).then(|| allocated + class)
            })
            .is_ok()
    }

    fn allocate(&self, class: usize) -> Option<BytesMut> {
        if class > self.limit {
            return None;
        }
        let mut local = self.local(class);
        if let Some(data) = self.take_idle(&mut local, class) {
            return Some(data);
        }
        let reserved = self.reserve(class);
        drop(local);
        if !reserved {
            // A full pool can still reuse a matching slab returned on any
            // worker. Recheck the budget too, in case a trim just freed room.
            let mut shards = self.all();
            if let Some(data) = shards
                .iter_mut()
                .find_map(|free| self.take_idle(free, class))
            {
                return Some(data);
            }
            if !self.reserve(class) {
                return None;
            }
        }
        Some(BytesMut::zeroed(class))
    }

    fn stats(&self) -> PoolStats {
        let _shards = self.all();
        let idle = self.idle.load(Ordering::Relaxed);
        PoolStats {
            used: self.allocated.load(Ordering::Relaxed) - idle,
            idle,
        }
    }

    // Free the largest classes first across all workers, keeping the same
    // global idle floor as the single free list. Drop bytes outside the locks.
    fn release(&self, keep: usize, only_cold: bool) -> usize {
        let mut shards = self.all();
        let idle = self.idle.load(Ordering::Relaxed);
        let available = if only_cold {
            self.low_idle.load(Ordering::Relaxed)
        } else {
            idle
        };
        let releasable = available.saturating_sub(keep);
        let mut excess = releasable;
        let mut released = Vec::new();
        if excess != 0 {
            let classes: BTreeSet<_> = shards
                .iter()
                .flat_map(|free| free.range(..=excess).map(|(&class, _)| class))
                .collect();
            for class in classes.into_iter().rev() {
                for free in &mut shards {
                    if let Some(blocks) = free.get_mut(&class) {
                        while class <= excess {
                            let Some(block) = blocks.pop() else { break };
                            excess -= class;
                            released.push(block);
                        }
                    }
                }
            }
        }
        for free in &mut shards {
            free.retain(|_, blocks| !blocks.is_empty());
        }
        let bytes = releasable - excess;
        self.allocated.fetch_sub(bytes, Ordering::Relaxed);
        self.idle.store(idle - bytes, Ordering::Relaxed);
        self.low_idle.store(idle - bytes, Ordering::Relaxed);
        drop(shards);
        drop(released);
        bytes
    }

    fn recycle(&self, data: BytesMut) {
        let class = data.len();
        let mut local = self.local(class);
        if self.idle_limit == self.limit {
            self.idle.fetch_add(class, Ordering::Relaxed);
        } else if self
            .idle
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |idle| {
                (class <= self.idle_limit - idle).then(|| idle + class)
            })
            .is_err()
        {
            self.allocated.fetch_sub(class, Ordering::Relaxed);
            return;
        }
        local.entry(class).or_default().push(data);
    }
}
impl BufPool {
    /// Sets the maximum total bytes managed by this pool.
    pub fn new(limit: usize) -> Self {
        Self::with_limits(limit, limit)
    }
    /// Also bounds how many idle bytes the pool retains between uses.
    pub fn with_limits(limit: usize, idle_limit: usize) -> Self {
        Self {
            shared: Arc::new(Shared {
                limit,
                idle_limit: idle_limit.min(limit),
                shards: Default::default(),
                allocated: AtomicUsize::new(0),
                idle: AtomicUsize::new(0),
                low_idle: AtomicUsize::new(0),
                heap: AtomicUsize::new(0),
            }),
        }
    }
    /// Reserves payload capacity and room for protocol framing.
    /// Panics if the total requested size cannot be represented.
    pub fn allocate(&self, headroom: usize, payload: usize, tailroom: usize) -> Buf {
        let size = allocation_size(headroom, payload, tailroom);
        self.allocate_from_pool(headroom, size, tailroom)
            .unwrap_or_else(|| {
                let data = BytesMut::zeroed(size);
                self.shared.heap.fetch_add(size, Ordering::Relaxed);
                Buf {
                    data,
                    start: headroom,
                    end: headroom,
                    reserved_tail: tailroom,
                    owner: Owner::Heap {
                        _lease: Arc::new(HeapLease {
                            size,
                            pool: self.clone(),
                        }),
                    },
                }
            })
    }

    /// Like [`Self::allocate`], but returns `None` if the pool cannot supply
    /// the block within its budget. Panics if the total size overflows.
    pub fn try_allocate(&self, headroom: usize, payload: usize, tailroom: usize) -> Option<Buf> {
        self.allocate_from_pool(
            headroom,
            allocation_size(headroom, payload, tailroom),
            tailroom,
        )
    }

    fn allocate_from_pool(&self, headroom: usize, size: usize, tailroom: usize) -> Option<Buf> {
        let class = size.checked_next_power_of_two().unwrap_or(size);
        Some(Buf {
            data: self.shared.allocate(class)?,
            start: headroom,
            end: headroom,
            reserved_tail: tailroom,
            owner: Owner::Pool(self.clone()),
        })
    }
    /// Returns a consistent snapshot across size classes.
    pub fn stats(&self) -> PoolStats {
        self.shared.stats()
    }
    /// Bytes of overflow buffers, allocated outside the pool once it was
    /// full and not yet freed.
    pub fn heap_bytes(&self) -> usize {
        self.shared.heap.load(Ordering::Relaxed)
    }
    /// Frees the idle blocks that stayed idle since the previous call,
    /// keeping at least `keep` idle bytes. Called at a slow, steady pace,
    /// it gives back what a burst left behind while traffic goes on, and
    /// leaves alone what the traffic keeps taking. Returns the bytes freed.
    pub fn trim(&self, keep: usize) -> usize {
        self.shared.release(keep, true)
    }
    /// Frees idle blocks beyond `keep` bytes, for when nothing has moved
    /// for a while. Returns the bytes freed.
    pub fn shrink(&self, keep: usize) -> usize {
        self.shared.release(keep, false)
    }
    fn recycle(&self, data: BytesMut) {
        self.shared.recycle(data);
    }
}

fn allocation_size(headroom: usize, payload: usize, tailroom: usize) -> usize {
    headroom
        .checked_add(payload)
        .and_then(|n| n.checked_add(tailroom))
        .expect("buffer size overflow")
}

// Keep a handle at the allocation's beginning until all disjoint views are gone.
#[derive(Debug)]
struct SplitSlab {
    root: BytesMut,
    size: usize,
    pool: BufPool,
}
impl Drop for SplitSlab {
    fn drop(&mut self) {
        let mut root = mem::take(&mut self.root);
        assert!(root.try_reclaim(self.size));
        root.resize(self.size, 0);
        self.pool.recycle(root);
    }
}
/// Counts an overflow allocation until its last view is dropped.
#[derive(Debug)]
struct HeapLease {
    size: usize,
    pool: BufPool,
}
impl Drop for HeapLease {
    fn drop(&mut self) {
        self.pool
            .shared
            .heap
            .fetch_sub(self.size, Ordering::Relaxed);
    }
}
#[derive(Clone, Debug)]
enum Owner {
    Heap { _lease: Arc<HeapLease> },
    Pool(BufPool),
    Split { _lease: Arc<SplitSlab> },
}
/// [`Buf::gather`] copies pieces below this fraction of their allocation,
/// into buffers of this size.
const GATHERED_BELOW: usize = 8;
const GATHERED: usize = 4 << 10;

/// An exclusively mutable region with reserved framing space on either side.
pub struct Buf {
    data: BytesMut,
    start: usize,
    end: usize,
    /// Bytes at the end of `data` kept free for trailers (for example an AEAD
    /// tag): excluded from [`Buf::spare_mut`] but available to `append`.
    reserved_tail: usize,
    owner: Owner,
}
impl Buf {
    /// The currently initialized payload, excluding reserved space.
    pub fn as_slice(&self) -> &[u8] {
        &self.data[self.start..self.end]
    }
    /// Bytes in the allocation this view keeps alive. Split views of the
    /// same buffer each report the full allocation, including on the heap.
    pub fn storage_len(&self) -> usize {
        match &self.owner {
            Owner::Pool(_) => self.data.len(),
            Owner::Split { _lease } => _lease.size,
            Owner::Heap { _lease } => _lease.size,
        }
    }
    /// The payload, writable in place, for transformations that keep its
    /// length, such as decrypting or unmasking received data where it was
    /// read instead of copying it into another buffer. To change the length,
    /// use [`Buf::advance`], [`Buf::truncate`] or the append and prepend
    /// methods. The buffer is exclusively owned, including after
    /// [`Buf::split_to`] (each view covers disjoint storage), so the access
    /// never affects another buffer.
    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        &mut self.data[self.start..self.end]
    }
    /// Bytes writable before the payload.
    pub fn headroom(&self) -> usize {
        self.start
    }
    /// Bytes writable after the payload.
    pub fn tailroom(&self) -> usize {
        self.data.len() - self.end
    }
    fn prefix(&mut self, n: usize) -> Option<&mut [u8]> {
        let old = self.start;
        self.start = old.checked_sub(n)?;
        Some(&mut self.data[self.start..old])
    }
    fn suffix(&mut self, n: usize) -> Option<&mut [u8]> {
        let old = self.end;
        let end = old.checked_add(n)?;
        let slot = self.data.get_mut(old..end)?;
        self.end = end;
        Some(slot)
    }
    /// Writes a prefix in reserved space. Returns false if it cannot fit.
    pub fn prepend(&mut self, bytes: &[u8]) -> bool {
        let Some(slot) = self.prefix(bytes.len()) else {
            return false;
        };
        slot.copy_from_slice(bytes);
        true
    }
    /// Writes a suffix in reserved space. Returns false if it cannot fit.
    pub fn append(&mut self, bytes: &[u8]) -> bool {
        let Some(slot) = self.suffix(bytes.len()) else {
            return false;
        };
        slot.copy_from_slice(bytes);
        true
    }
    /// Exposes a zeroed prefix for encoding directly into headroom.
    /// Returns None without consuming room if the requested prefix cannot fit.
    pub fn prepend_zeroed(&mut self, n: usize) -> Option<&mut [u8]> {
        let slot = self.prefix(n)?;
        slot.fill(0);
        Some(slot)
    }
    /// Exposes a zeroed suffix for encoding directly into tailroom.
    /// Returns None without consuming room if the requested suffix cannot fit.
    pub fn append_zeroed(&mut self, n: usize) -> Option<&mut [u8]> {
        let slot = self.suffix(n)?;
        slot.fill(0);
        Some(slot)
    }
    fn spare_end(&self) -> usize {
        (self.data.len() - self.reserved_tail).max(self.end)
    }
    /// Writable payload space after the payload, for reading straight from a
    /// socket or device. Excludes the tailroom reserved at allocation for
    /// trailers, so a read can never consume it; trailers go in with
    /// [`Buf::append`] or [`Buf::append_zeroed`]. Its contents are unspecified
    /// (a reused buffer keeps old bytes). Follow with [`Buf::commit`] to extend
    /// the payload over the bytes written.
    pub fn spare_mut(&mut self) -> &mut [u8] {
        let (end, limit) = (self.end, self.spare_end());
        &mut self.data[end..limit]
    }
    /// Extends the payload over the first `n` bytes of [`Buf::spare_mut`].
    /// Panics if `n` exceeds the length of [`Buf::spare_mut`].
    pub fn commit(&mut self, n: usize) {
        assert!(n <= self.spare_end() - self.end);
        self.end += n;
    }
    /// Shortens the payload to `len` bytes and returns the rest to the tailroom.
    /// Does nothing if the payload is already shorter.
    pub fn truncate(&mut self, len: usize) {
        if len < self.end - self.start {
            self.end = self.start + len;
        }
    }
    /// Discards a payload prefix and makes its space available for prepending.
    pub fn advance(&mut self, n: usize) {
        assert!(n <= self.end - self.start);
        self.start += n;
    }
    /// Transfers the first n payload bytes and the headroom into a disjoint view.
    /// Panics when n exceeds the payload length.
    pub fn split_to(&mut self, n: usize) -> Self {
        assert!(n <= self.end - self.start);
        if let Owner::Pool(pool) = &self.owner {
            let size = self.data.len();
            let views = self.data.split_off(0);
            let root = mem::replace(&mut self.data, views);
            self.owner = Owner::Split {
                _lease: Arc::new(SplitSlab {
                    root,
                    size,
                    pool: pool.clone(),
                }),
            };
        }
        let at = self.start + n;
        let prefix = Self {
            data: self.data.split_to(at),
            start: self.start,
            end: at,
            reserved_tail: 0,
            owner: self.owner.clone(),
        };
        self.start = 0;
        self.end -= at;
        prefix
    }
    /// Adds a received piece to the queue of a reader that is behind.
    ///
    /// A view keeps its whole allocation alive, so a peer sending tiny pieces
    /// could make a queue hold hundreds of times what it counts. Pieces much
    /// smaller than their allocation are gathered into shared buffers.
    pub fn gather(queue: &mut VecDeque<Self>, piece: Self, pool: &BufPool) {
        let len = piece.as_slice().len();
        if len >= piece.storage_len() / GATHERED_BELOW {
            queue.push_back(piece);
            return;
        }
        let Some(last) = queue.back_mut() else {
            queue.push_back(piece);
            return;
        };
        if !last.append(piece.as_slice()) {
            let mut buf = pool.allocate(0, len.max(GATHERED), 0);
            buf.append(piece.as_slice());
            queue.push_back(buf);
        }
    }
    /// Converts the payload into a read-only form that is cheap to clone and
    /// slice, for data that must be kept (for example until a peer acknowledges
    /// it) while also being written out.
    ///
    /// The storage returns to its pool only when the last [`SharedBuf`] view of
    /// it is dropped. Headroom and tailroom become unreachable.
    pub fn freeze(self) -> SharedBuf {
        let (start, end) = (self.start, self.end);
        SharedBuf {
            storage: Arc::new(self),
            start,
            end,
        }
    }
}

/// A read-only, reference-counted view of a frozen [`Buf`] payload.
///
/// Clones and [`SharedBuf::slice`]s share the storage without copying. The
/// underlying buffer goes back to its [`BufPool`] when the last view is dropped.
#[derive(Clone)]
pub struct SharedBuf {
    storage: Arc<Buf>,
    start: usize,
    end: usize,
}
impl SharedBuf {
    /// The viewed bytes.
    pub fn as_slice(&self) -> &[u8] {
        &self.storage.data[self.start..self.end]
    }
    /// Number of viewed bytes.
    pub fn len(&self) -> usize {
        self.end - self.start
    }
    /// Whether the view is empty.
    pub fn is_empty(&self) -> bool {
        self.start == self.end
    }
    /// Returns a view of a sub-range of this view, sharing the storage.
    /// Panics if the range is decreasing or out of bounds.
    pub fn slice(&self, range: impl RangeBounds<usize>) -> Self {
        let len = self.len();
        let from = match range.start_bound() {
            Bound::Included(&n) => n,
            Bound::Excluded(&n) => n.checked_add(1).expect("range start overflow"),
            Bound::Unbounded => 0,
        };
        let to = match range.end_bound() {
            Bound::Included(&n) => n.checked_add(1).expect("range end overflow"),
            Bound::Excluded(&n) => n,
            Bound::Unbounded => len,
        };
        assert!(
            from <= to && to <= len,
            "slice {from}..{to} out of 0..{len}"
        );
        Self {
            storage: self.storage.clone(),
            start: self.start + from,
            end: self.start + to,
        }
    }
    /// Removes the first `n` bytes from this view and returns them as a
    /// separate view. Panics when `n` exceeds the length.
    pub fn split_to(&mut self, n: usize) -> Self {
        let prefix = self.slice(..n);
        self.start += n;
        prefix
    }
    /// Drops the first `n` bytes from this view. Panics when `n` exceeds the
    /// length.
    pub fn advance(&mut self, n: usize) {
        assert!(n <= self.len(), "advance {n} past {}", self.len());
        self.start += n;
    }
}
impl Deref for SharedBuf {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        self.as_slice()
    }
}
impl AsRef<[u8]> for SharedBuf {
    fn as_ref(&self) -> &[u8] {
        self.as_slice()
    }
}
impl std::fmt::Debug for SharedBuf {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SharedBuf")
            .field("len", &self.len())
            .field("refs", &Arc::strong_count(&self.storage))
            .finish()
    }
}
impl Drop for Buf {
    fn drop(&mut self) {
        let data = mem::take(&mut self.data);
        if let Owner::Pool(pool) = &self.owner {
            pool.recycle(data);
        }
        // Split views release their bytes before the last SplitSlab is reclaimed.
    }
}

impl std::fmt::Debug for BufPool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BufPool")
            .field("limit", &self.shared.limit)
            .field("stats", &self.stats())
            .finish()
    }
}
impl std::fmt::Debug for Buf {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Buf")
            .field("len", &self.as_slice().len())
            .field("headroom", &self.headroom())
            .field("tailroom", &self.tailroom())
            .finish()
    }
}

/// Framing space a receiver reserves in each buffer it allocates, so the peer
/// sender can encode its headers and trailers in place without moving payload.
///
/// The engine builds it from the opposite sender's
/// [`SendStream::headroom`](crate::stream::SendStream::headroom) and
/// [`SendStream::tailroom`](crate::stream::SendStream::tailroom) (or the
/// datagram equivalents). The default reserves nothing.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
#[non_exhaustive]
pub struct AllocHint {
    /// Bytes to reserve before the payload.
    pub headroom: usize,
    /// Bytes to reserve after the payload.
    pub tailroom: usize,
}
impl AllocHint {
    /// Requests the given framing space on each side of the payload.
    pub const fn new(headroom: usize, tailroom: usize) -> Self {
        Self { headroom, tailroom }
    }
}
