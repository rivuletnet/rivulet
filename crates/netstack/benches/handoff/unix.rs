use mio::{Events, Poll, Token, Waker};
use rivulet_core::datagram::Datagram;
use rivulet_netstack::handoff::{self, InboxReceiver, MailboxSender, PushError};
use rustix::time::{ClockId, clock_gettime};
use std::{
    collections::VecDeque,
    future::poll_fn,
    hint::black_box,
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};

const WORDS: usize = size_of::<Datagram>().div_ceil(8);
type Item = [u64; WORDS];

fn cpu_now() -> Duration {
    let t = clock_gettime(ClockId::ProcessCPUTime);
    Duration::new(t.tv_sec as u64, t.tv_nsec as u32)
}

#[derive(Clone, Copy, Debug)]
enum Flavor {
    /// A multi-thread runtime with one worker.
    MultiThread,
    /// A current-thread runtime on its own thread.
    CurrentThread,
}

/// Runs `task` on a runtime of the given flavor; returns a join handle.
fn run_task<F>(flavor: Flavor, task: F) -> thread::JoinHandle<()>
where
    F: Future<Output = ()> + Send + 'static,
{
    thread::spawn(move || {
        let rt = match flavor {
            Flavor::MultiThread => tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .build(),
            Flavor::CurrentThread => tokio::runtime::Builder::new_current_thread().build(),
        }
        .unwrap();
        match flavor {
            Flavor::MultiThread => rt.block_on(async { tokio::spawn(task).await.unwrap() }),
            Flavor::CurrentThread => rt.block_on(task),
        }
    })
}

struct Measure {
    wall: Instant,
    cpu: Duration,
}
impl Measure {
    fn start() -> Self {
        Self {
            wall: Instant::now(),
            cpu: cpu_now(),
        }
    }
    /// Wall and CPU nanoseconds per unit.
    fn per(&self, units: usize) -> (f64, f64) {
        let wall = self.wall.elapsed().as_secs_f64() * 1e9 / units as f64;
        let cpu = (cpu_now() - self.cpu).as_secs_f64() * 1e9 / units as f64;
        (wall, cpu)
    }
}

/// The task side of ping-pong: gathers `batch` items and returns them.
async fn echo(mut rx: InboxReceiver<Item>, tx: MailboxSender<Item>, batch: usize) {
    let mut held = Vec::with_capacity(batch);
    loop {
        while held.len() < batch {
            match poll_fn(|cx| rx.poll_recv(cx)).await {
                Some(item) => held.push(item),
                None => return,
            }
        }
        for item in held.drain(..) {
            if tx.try_send(item).is_err() {
                return;
            }
        }
    }
}

/// Round trips of `batch` items. Returns (wall, CPU) per round trip.
fn ping_pong(flavor: Flavor, batch: usize, rounds: usize) -> (f64, f64) {
    let mut poll = Poll::new().unwrap();
    let waker = Arc::new(Waker::new(poll.registry(), Token(0)).unwrap());
    let (mut in_tx, in_rx) = handoff::inbox::<Item>(batch * 2);
    let (out_tx, out_rx) = handoff::mailbox::<Item>(batch * 2, waker);
    let task = run_task(flavor, echo(in_rx, out_tx, batch));
    let mut events = Events::with_capacity(4);
    let mut round = |measure: bool| {
        for i in 0..batch {
            in_tx.push([i as u64; WORDS]).unwrap();
        }
        in_tx.wake();
        let mut got = 0;
        loop {
            out_rx.begin_drain();
            while let Some(item) = out_rx.try_recv() {
                black_box(item);
                got += 1;
            }
            if got == batch {
                break;
            }
            poll.poll(&mut events, None).unwrap();
        }
        black_box(measure);
    };
    for _ in 0..rounds / 10 + 1 {
        round(false);
    }
    let m = Measure::start();
    for _ in 0..rounds {
        round(true);
    }
    let result = m.per(rounds);
    drop(in_tx);
    task.join().unwrap();
    result
}

/// Pushes `total` items in batches, waking once per batch, while the task
/// drains. Returns (wall, CPU) per item.
fn stream(flavor: Flavor, batch: usize, total: usize) -> (f64, f64) {
    let (mut in_tx, mut in_rx) = handoff::inbox::<Item>(4096);
    let (done_tx, done_rx) = mpsc::channel();
    let task = run_task(flavor, async move {
        let mut n = 0;
        while let Some(item) = poll_fn(|cx| in_rx.poll_recv(cx)).await {
            black_box(item);
            n += 1;
        }
        done_tx.send(n).unwrap();
    });
    let m = Measure::start();
    let mut sent = 0;
    while sent < total {
        for _ in 0..batch.min(total - sent) {
            let mut item = [sent as u64; WORDS];
            loop {
                match in_tx.push(item) {
                    Ok(()) => break,
                    Err(PushError::Full(back)) => {
                        // The loop would go on with other work; here it waits.
                        item = back;
                        in_tx.wake();
                        thread::yield_now();
                    }
                    Err(PushError::Closed(_)) => unreachable!(),
                }
            }
            sent += 1;
        }
        in_tx.wake();
    }
    drop(in_tx);
    assert_eq!(done_rx.recv().unwrap(), total);
    let result = m.per(total);
    task.join().unwrap();
    result
}

/// tokio's own unbounded channel from the loop thread, for comparison.
fn stream_tokio_mpsc(flavor: Flavor, total: usize) -> (f64, f64) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Item>();
    let (done_tx, done_rx) = mpsc::channel();
    let task = run_task(flavor, async move {
        let mut n = 0;
        while let Some(item) = rx.recv().await {
            black_box(item);
            n += 1;
        }
        done_tx.send(n).unwrap();
    });
    let m = Measure::start();
    for i in 0..total {
        tx.send([i as u64; WORDS]).unwrap();
    }
    drop(tx);
    assert_eq!(done_rx.recv().unwrap(), total);
    let result = m.per(total);
    task.join().unwrap();
    result
}

/// Many tasks to the loop through the mailbox. Returns (wall, CPU) per item.
fn mailbox_stream(flavor: Flavor, total: usize) -> (f64, f64) {
    let mut poll = Poll::new().unwrap();
    let waker = Arc::new(Waker::new(poll.registry(), Token(0)).unwrap());
    let (tx, rx) = handoff::mailbox::<Item>(4096, waker);
    let m = Measure::start();
    let task = run_task(flavor, async move {
        for i in 0..total {
            let mut item = [i as u64; WORDS];
            loop {
                match poll_fn(|cx| std::task::Poll::Ready(tx.send_or_register(item, cx))).await {
                    Ok(()) => break,
                    Err(PushError::Full(back)) => {
                        item = back;
                        tokio::task::yield_now().await;
                    }
                    Err(PushError::Closed(_)) => return,
                }
            }
        }
    });
    let mut events = Events::with_capacity(4);
    let mut got = 0;
    while got < total {
        rx.begin_drain();
        while let Some(item) = rx.try_recv() {
            black_box(item);
            got += 1;
        }
        rx.release_blocked();
        if got < total {
            poll.poll(&mut events, Some(Duration::from_millis(10)))
                .unwrap();
        }
    }
    let result = m.per(total);
    task.join().unwrap();
    result
}

/// The same queue with both ends on one thread, in batches.
fn same_thread_inbox(total: usize) -> f64 {
    let (mut tx, mut rx) = handoff::inbox::<Item>(64);
    let m = Measure::start();
    let mut n = 0;
    while n < total {
        for i in 0..64 {
            tx.push([i; WORDS]).unwrap();
        }
        while let Some(item) = rx.try_recv() {
            black_box(item);
            n += 1;
        }
    }
    m.per(n).0
}

fn same_thread_vecdeque(total: usize) -> f64 {
    let mut q = VecDeque::with_capacity(64);
    let m = Measure::start();
    let mut n = 0;
    while n < total {
        for i in 0..64 {
            q.push_back(black_box([i; WORDS]));
        }
        while let Some(item) = q.pop_front() {
            black_box(item);
            n += 1;
        }
    }
    m.per(n).0
}

pub fn main() {
    let full = std::env::args().any(|a| a == "--bench");
    let (rounds, total) = if full {
        (20_000, 2_000_000)
    } else {
        (20, 2_000)
    };
    println!("item size {} bytes", size_of::<Item>());
    println!("\nping-pong: one round trip of a batch (two cross-thread wake-ups)");
    println!(
        "{:<14} {:>6} {:>12} {:>12} {:>14}",
        "runtime", "batch", "wall ns/rt", "cpu ns/rt", "wall ns/item"
    );
    for flavor in [Flavor::MultiThread, Flavor::CurrentThread] {
        for batch in [1, 8, 32, 64, 256] {
            let (wall, cpu) = ping_pong(flavor, batch, rounds);
            println!(
                "{:<14} {:>6} {:>12.0} {:>12.0} {:>14.1}",
                format!("{flavor:?}"),
                batch,
                wall,
                cpu,
                wall / batch as f64
            );
        }
    }
    println!("\nstream loop -> task, one wake per batch");
    println!(
        "{:<14} {:>6} {:>14} {:>14}",
        "runtime", "batch", "wall ns/item", "cpu ns/item"
    );
    for flavor in [Flavor::MultiThread, Flavor::CurrentThread] {
        for batch in [1, 8, 64] {
            let (wall, cpu) = stream(flavor, batch, total);
            println!(
                "{:<14} {:>6} {:>14.1} {:>14.1}",
                format!("{flavor:?}"),
                batch,
                wall,
                cpu
            );
        }
        let (wall, cpu) = stream_tokio_mpsc(flavor, total);
        println!(
            "{:<14} {:>6} {:>14.1} {:>14.1}",
            format!("{flavor:?}"),
            "tokio",
            wall,
            cpu
        );
    }
    println!("\nstream task -> loop through the mailbox");
    for flavor in [Flavor::MultiThread, Flavor::CurrentThread] {
        let (wall, cpu) = mailbox_stream(flavor, total);
        println!("{:<14} {:>14.1} {:>14.1}", format!("{flavor:?}"), wall, cpu);
    }
    println!(
        "\nsame thread, ns/item: inbox {:.1}, VecDeque {:.1}",
        same_thread_inbox(total),
        same_thread_vecdeque(total)
    );
}
