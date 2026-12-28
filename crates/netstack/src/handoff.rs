//! Queues between the stack's event-loop thread and async tasks.
//!
//! Both directions use the standard library's bounded channel, which is a
//! lock-free array queue, plus a wake-up that is skipped when the other side
//! is already awake:
//!
//! - [`inbox`]: loop to task, one per flow. The task registers its waker in
//!   an [`AtomicWaker`]; the loop pushes a whole batch and wakes once. The
//!   array starts small, since there are as many as flows and most only
//!   ever queue a few items.
//!   [`inbox_unbounded`] is the same without a capacity, for flows whose
//!   queued data is bounded by other means (a TCP receive window).
//! - [`mailbox`]: tasks to loop, shared by all flows of a loop. The first
//!   message after the loop drained wakes its poller or async task;
//!   further messages see the wake pending and skip the system call.
//!
//! `benches/handoff.rs` measures what crossing threads this way costs.
use futures_util::task::AtomicWaker;
use std::{
    cell::Cell,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering, fence},
        mpsc::{self, Receiver, Sender, SyncSender, TryRecvError, TrySendError},
    },
    task::{Context, Poll, Waker},
};

/// Why an item was not queued; the item is handed back.
#[derive(Debug, Eq, PartialEq)]
pub enum PushError<T> {
    /// The queue is at capacity.
    Full(T),
    /// The receiving side is gone.
    Closed(T),
}
impl<T> PushError<T> {
    /// Recovers the item.
    pub fn into_inner(self) -> T {
        match self {
            Self::Full(item) | Self::Closed(item) => item,
        }
    }
}
impl<T> From<TrySendError<T>> for PushError<T> {
    fn from(e: TrySendError<T>) -> Self {
        match e {
            TrySendError::Full(item) => Self::Full(item),
            TrySendError::Disconnected(item) => Self::Closed(item),
        }
    }
}

/// Items an inbox has room for before it takes its whole capacity.
const FIRST: usize = 8;

#[derive(Debug)]
struct InboxShared<T> {
    waker: AtomicWaker,
    /// The queue at full capacity, for the receiver to go on with when the
    /// first one ends.
    larger: Mutex<Option<Receiver<T>>>,
}

/// The loop's end of an [`inbox`].
#[derive(Debug)]
pub struct InboxSender<T> {
    /// Always `Some` until dropped; taken in `Drop` so the channel
    /// disconnects before the receiver is woken.
    tx: Option<Tx<T>>,
    /// The capacity, until the queue has it.
    larger: Option<usize>,
    shared: Arc<InboxShared<T>>,
}
/// The task's end of an [`inbox`].
#[derive(Debug)]
pub struct InboxReceiver<T> {
    rx: Receiver<T>,
    shared: Arc<InboxShared<T>>,
}

/// A bounded loop-to-task queue holding up to `capacity` items (at least 1),
/// and once, while it grows to that, a few more.
pub fn inbox<T>(capacity: usize) -> (InboxSender<T>, InboxReceiver<T>) {
    let (tx, rx) = mpsc::sync_channel(capacity.clamp(1, FIRST));
    let (mut tx, rx) = inbox_with(Tx::Bounded(tx), rx);
    tx.larger = (capacity > FIRST).then_some(capacity);
    (tx, rx)
}
/// An [`inbox`] without a capacity. It allocates as items arrive instead of
/// up front, so the number of queued items must be bounded elsewhere.
pub fn inbox_unbounded<T>() -> (InboxSender<T>, InboxReceiver<T>) {
    let (tx, rx) = mpsc::channel();
    inbox_with(Tx::Unbounded(tx), rx)
}
fn inbox_with<T>(tx: Tx<T>, rx: Receiver<T>) -> (InboxSender<T>, InboxReceiver<T>) {
    let shared = Arc::new(InboxShared {
        waker: AtomicWaker::new(),
        larger: Mutex::new(None),
    });
    (
        InboxSender {
            tx: Some(tx),
            larger: None,
            shared: shared.clone(),
        },
        InboxReceiver { rx, shared },
    )
}
impl<T> InboxShared<T> {
    fn larger(&self) -> MutexGuard<'_, Option<Receiver<T>>> {
        self.larger.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
impl<T> InboxSender<T> {
    /// Queues an item without waking the receiver; call
    /// [`InboxSender::wake`] once after a batch.
    pub fn push(&mut self, item: T) -> Result<(), PushError<T>> {
        match &self.tx {
            Some(Tx::Bounded(tx)) => match tx.try_send(item) {
                Ok(()) => Ok(()),
                Err(TrySendError::Full(item)) => self.grow(item),
                Err(TrySendError::Disconnected(item)) => Err(PushError::Closed(item)),
            },
            Some(Tx::Unbounded(tx)) => tx.send(item).map_err(|e| PushError::Closed(e.0)),
            None => Err(PushError::Closed(item)),
        }
    }
    /// Queues `item` in a queue with the whole capacity, once.
    #[cold]
    fn grow(&mut self, item: T) -> Result<(), PushError<T>> {
        let Some(capacity) = self.larger.take() else {
            return Err(PushError::Full(item));
        };
        let (tx, rx) = mpsc::sync_channel(capacity);
        let sent = tx.try_send(item);
        *self.shared.larger() = Some(rx);
        // Ends the first queue, once the other can be found.
        self.tx = Some(Tx::Bounded(tx));
        sent.map_err(Into::into)
    }
    /// Wakes the receiving task if it is waiting.
    pub fn wake(&self) {
        self.shared.waker.wake();
    }
}
impl<T> Drop for InboxSender<T> {
    fn drop(&mut self) {
        // Disconnect first: a receiver woken while the channel is still
        // connected would find it empty, register again and never learn
        // that the sender is gone.
        drop(self.tx.take());
        self.shared.waker.wake();
    }
}
impl<T> InboxReceiver<T> {
    /// Takes the next item, `None` once the sender is gone and the queue is
    /// empty.
    pub fn poll_recv(&mut self, cx: &mut Context<'_>) -> Poll<Option<T>> {
        match self.rx.try_recv() {
            Ok(item) => return Poll::Ready(Some(item)),
            Err(TryRecvError::Disconnected) if self.next_queue() => return self.poll_recv(cx),
            Err(TryRecvError::Disconnected) => return Poll::Ready(None),
            Err(TryRecvError::Empty) => {}
        }
        self.shared.waker.register(cx.waker());
        // An item pushed between the first check and the registration did
        // not see the waker, so look again.
        match self.rx.try_recv() {
            Ok(item) => Poll::Ready(Some(item)),
            Err(TryRecvError::Disconnected) if self.next_queue() => self.poll_recv(cx),
            Err(TryRecvError::Disconnected) => Poll::Ready(None),
            Err(TryRecvError::Empty) => Poll::Pending,
        }
    }
    /// Takes the next item if one is queued.
    pub fn try_recv(&mut self) -> Option<T> {
        match self.rx.try_recv() {
            Ok(item) => Some(item),
            Err(TryRecvError::Disconnected) if self.next_queue() => self.try_recv(),
            Err(_) => None,
        }
    }
    /// Goes on with the larger queue, if this one ended for it.
    #[cold]
    fn next_queue(&mut self) -> bool {
        let larger = self.shared.larger().take();
        larger.is_some_and(|larger| {
            self.rx = larger;
            true
        })
    }
}

/// How a mailbox signals a stack running on a poller or an async task.
pub trait LoopWake: std::fmt::Debug + Send + Sync {
    /// Arrange for the stack to drain its mailboxes.
    fn notify(&self);
}

impl LoopWake for crate::poller::Waker {
    fn notify(&self) {
        let _ = self.wake();
    }
}

impl LoopWake for AtomicWaker {
    fn notify(&self) {
        self.wake();
    }
}

#[derive(Debug)]
struct MailboxShared {
    waker: Arc<dyn LoopWake>,
    /// A wake-up is pending: the loop has not started draining since.
    notified: AtomicBool,
    /// Senders that found the queue full, woken when the loop drains.
    blocked: Mutex<Vec<Waker>>,
    has_blocked: AtomicBool,
}

#[derive(Debug)]
enum Tx<T> {
    Bounded(SyncSender<T>),
    Unbounded(Sender<T>),
}
impl<T> Clone for Tx<T> {
    fn clone(&self) -> Self {
        match self {
            Self::Bounded(tx) => Self::Bounded(tx.clone()),
            Self::Unbounded(tx) => Self::Unbounded(tx.clone()),
        }
    }
}

/// A task's end of a [`mailbox`]; clone it for every task.
#[derive(Debug)]
pub struct MailboxSender<T> {
    tx: Tx<T>,
    shared: Arc<MailboxShared>,
}
impl<T> Clone for MailboxSender<T> {
    fn clone(&self) -> Self {
        Self {
            tx: self.tx.clone(),
            shared: self.shared.clone(),
        }
    }
}
/// The loop's end of a [`mailbox`].
#[derive(Debug)]
pub struct MailboxReceiver<T> {
    // A bounded turn can leave messages behind after consuming the wake.
    // Only the loop accesses this bit.
    may_have_more: Cell<bool>,
    rx: Receiver<T>,
    shared: Arc<MailboxShared>,
}

/// A bounded task-to-loop queue that wakes the loop's poller through
/// `waker`. Several mailboxes may share one waker.
pub fn mailbox<T>(
    capacity: usize,
    waker: Arc<dyn LoopWake>,
) -> (MailboxSender<T>, MailboxReceiver<T>) {
    let (tx, rx) = mpsc::sync_channel(capacity.max(1));
    mailbox_with(Tx::Bounded(tx), rx, waker)
}
/// An unbounded [`mailbox`], for messages that must never be refused, such
/// as answers sent from `Drop`. Their number must be bounded elsewhere.
pub fn mailbox_unbounded<T>(waker: Arc<dyn LoopWake>) -> (MailboxSender<T>, MailboxReceiver<T>) {
    let (tx, rx) = mpsc::channel();
    mailbox_with(Tx::Unbounded(tx), rx, waker)
}
fn mailbox_with<T>(
    tx: Tx<T>,
    rx: Receiver<T>,
    waker: Arc<dyn LoopWake>,
) -> (MailboxSender<T>, MailboxReceiver<T>) {
    let shared = Arc::new(MailboxShared {
        waker,
        notified: AtomicBool::new(false),
        blocked: Mutex::new(Vec::new()),
        has_blocked: AtomicBool::new(false),
    });
    (
        MailboxSender {
            tx,
            shared: shared.clone(),
        },
        MailboxReceiver {
            rx,
            shared,
            may_have_more: Cell::new(false),
        },
    )
}
impl<T> MailboxSender<T> {
    /// Queues an item and wakes the loop unless a wake-up is already
    /// pending.
    pub fn try_send(&self, item: T) -> Result<(), PushError<T>> {
        match &self.tx {
            Tx::Bounded(tx) => tx.try_send(item)?,
            Tx::Unbounded(tx) => tx.send(item).map_err(|e| PushError::Closed(e.0))?,
        }
        // Pairs with the fence in `begin_drain`: either this sees the flag
        // cleared and wakes, or the loop's drain sees the item.
        fence(Ordering::SeqCst);
        if !self.shared.notified.swap(true, Ordering::SeqCst) {
            // A failed wake leaves `notified` set; the loop still drains on
            // its next iteration, so nothing is lost but latency.
            self.shared.waker.notify();
        }
        Ok(())
    }
    /// Like [`MailboxSender::try_send`], but when the queue is full the
    /// task's waker is registered to be woken after the loop drains, and the
    /// item is handed back in [`PushError::Full`].
    pub fn send_or_register(&self, item: T, cx: &mut Context<'_>) -> Result<(), PushError<T>> {
        match self.try_send(item) {
            Err(PushError::Full(item)) => {
                self.shared
                    .blocked
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(cx.waker().clone());
                self.shared.has_blocked.store(true, Ordering::SeqCst);
                // Pairs with the fence in `release_blocked`: the loop may
                // have drained before the registration.
                fence(Ordering::SeqCst);
                self.try_send(item)
            }
            other => other,
        }
    }
    /// Wakes the loop unconditionally, for example to make it re-check
    /// state outside the queue.
    pub fn wake(&self) {
        self.shared.notified.store(true, Ordering::SeqCst);
        self.shared.waker.notify();
    }
}
impl<T> MailboxReceiver<T> {
    /// Skip the drain fences for idle protocols. A sender that has not
    /// published its notification yet will still wake the loop. A prior
    /// drain that ran out of budget needs no new notification.
    pub(crate) fn pending(&self) -> bool {
        self.may_have_more.get() || self.shared.notified.load(Ordering::SeqCst)
    }
    /// Marks the pending wake-up as consumed. Call before draining, so a
    /// message sent during the drain wakes the loop again.
    pub fn begin_drain(&self) {
        self.shared.notified.store(false, Ordering::SeqCst);
        fence(Ordering::SeqCst);
    }
    /// Takes the next item if one is queued.
    pub fn try_recv(&self) -> Option<T> {
        let item = self.rx.try_recv().ok();
        self.may_have_more.set(item.is_some());
        item
    }
    /// Wakes senders that found the queue full. Call after draining.
    pub fn release_blocked(&self) {
        fence(Ordering::SeqCst);
        if self.shared.has_blocked.swap(false, Ordering::SeqCst) {
            let wakers = std::mem::take(
                &mut *self
                    .shared
                    .blocked
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()),
            );
            for waker in wakers {
                waker.wake();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::atomic::AtomicUsize, task::Wake, thread};

    struct Count(AtomicUsize);
    impl Wake for Count {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn an_inbox_grows_to_its_capacity_in_order() {
        let (mut tx, mut rx) = inbox::<usize>(20);
        for item in 0..FIRST + 20 {
            tx.push(item).unwrap();
        }
        assert_eq!(tx.push(0), Err(PushError::Full(0)));
        for item in 0..FIRST + 20 {
            assert_eq!(rx.try_recv(), Some(item));
        }
        assert_eq!(rx.try_recv(), None);
        tx.push(7).unwrap();
        drop(tx);
        let mut cx = Context::from_waker(Waker::noop());
        assert_eq!(rx.poll_recv(&mut cx), Poll::Ready(Some(7)));
        assert_eq!(rx.poll_recv(&mut cx), Poll::Ready(None));
    }

    #[test]
    fn dropping_the_sender_wakes_a_registered_receiver_into_the_end() {
        let (tx, mut rx) = inbox::<u32>(4);
        let count = Arc::new(Count(AtomicUsize::new(0)));
        let waker = Waker::from(count.clone());
        let mut cx = Context::from_waker(&waker);
        assert!(rx.poll_recv(&mut cx).is_pending());
        drop(tx);
        assert_eq!(count.0.load(Ordering::SeqCst), 1);
        assert_eq!(rx.poll_recv(&mut cx), Poll::Ready(None));
    }

    #[test]
    fn close_is_never_missed_across_threads() {
        // The receiver re-polls only when woken; a lost wake-up hangs here.
        for _ in 0..2000 {
            let (mut tx, mut rx) = inbox::<u32>(4);
            let receiver = thread::spawn(move || {
                let thread = thread::current();
                struct Unpark(thread::Thread);
                impl Wake for Unpark {
                    fn wake(self: Arc<Self>) {
                        self.0.unpark();
                    }
                }
                let waker = Waker::from(Arc::new(Unpark(thread)));
                let mut cx = Context::from_waker(&waker);
                let mut got = 0;
                loop {
                    match rx.poll_recv(&mut cx) {
                        Poll::Ready(Some(_)) => got += 1,
                        Poll::Ready(None) => return got,
                        Poll::Pending => {
                            let start = std::time::Instant::now();
                            thread::park_timeout(std::time::Duration::from_secs(1));
                            assert!(
                                start.elapsed() < std::time::Duration::from_secs(1),
                                "lost wake-up"
                            );
                        }
                    }
                }
            });
            tx.push(1).unwrap();
            tx.wake();
            drop(tx);
            assert_eq!(receiver.join().unwrap(), 1);
        }
    }

    #[test]
    fn a_partial_drain_needs_no_further_wake() {
        let (_poller, waker) = crate::poller::Poller::new().unwrap();
        let (tx, rx) = mailbox(2, waker);
        assert!(!rx.pending());
        tx.try_send(1).unwrap();
        tx.try_send(2).unwrap();
        assert!(rx.pending());
        rx.begin_drain();
        assert_eq!(rx.try_recv(), Some(1));
        rx.release_blocked();
        assert!(rx.pending());
        rx.begin_drain();
        assert_eq!(rx.try_recv(), Some(2));
        assert_eq!(rx.try_recv(), None);
        rx.release_blocked();
        assert!(!rx.pending());
        tx.wake();
        assert!(rx.pending());
    }

    #[test]
    fn mailbox_wakes_once_per_drain() {
        let (_poller, waker) = crate::poller::Poller::new().unwrap();
        let (tx, rx) = mailbox::<u32>(2, waker);
        tx.try_send(1).unwrap();
        assert!(tx.shared.notified.load(Ordering::SeqCst));
        tx.try_send(2).unwrap();
        assert!(matches!(tx.try_send(3), Err(PushError::Full(3))));
        rx.begin_drain();
        assert_eq!(
            (rx.try_recv(), rx.try_recv(), rx.try_recv()),
            (Some(1), Some(2), None)
        );
        assert!(!tx.shared.notified.load(Ordering::SeqCst));
        // A full sender is woken after the loop drains.
        tx.try_send(4).unwrap();
        tx.try_send(5).unwrap();
        let count = Arc::new(Count(AtomicUsize::new(0)));
        let w = Waker::from(count.clone());
        assert!(matches!(
            tx.send_or_register(6, &mut Context::from_waker(&w)),
            Err(PushError::Full(6))
        ));
        rx.begin_drain();
        while rx.try_recv().is_some() {}
        rx.release_blocked();
        assert_eq!(count.0.load(Ordering::SeqCst), 1);
    }
}
