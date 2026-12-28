//! Watching the background while a measurement runs: a thread reads the
//! system once a second, and each round (or repetition) is judged by the
//! readings that fall inside it.

use super::load::{self, Interval};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

/// How often the background is read.
pub const PERIOD: Duration = Duration::from_secs(1);

/// One reading: the interval that ended at `at`.
#[derive(Clone, Debug)]
pub struct Point {
    /// End of the interval.
    pub at: Instant,
    /// Length of the interval.
    pub length: Duration,
    /// What other processes used meanwhile.
    pub interval: Interval,
}

/// The readings that fall inside a window.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WindowStats {
    /// Readings inside.
    pub n: usize,
    /// Mean share of all CPUs used by other processes.
    pub mean: f64,
    /// Largest one-second share.
    pub max: f64,
    /// Mean share stolen by the host, where reported.
    pub steal: Option<f64>,
    /// The busiest other processes in the busiest reading.
    pub busiest: Vec<(String, f64)>,
}

/// Summarizes the points whose interval mostly lies within `from..to`.
pub fn window(points: &[Point], from: Instant, to: Instant) -> WindowStats {
    let inside: Vec<&Point> = points
        .iter()
        .filter(|p| {
            let mid = p.at.checked_sub(p.length / 2).unwrap_or(p.at);
            mid >= from && mid <= to
        })
        .collect();
    if inside.is_empty() {
        return WindowStats::default();
    }
    let n = inside.len();
    let mean = inside.iter().map(|p| p.interval.background).sum::<f64>() / n as f64;
    let peak = inside
        .iter()
        .max_by(|a, b| a.interval.background.total_cmp(&b.interval.background))
        .expect("not empty");
    let steals: Vec<f64> = inside.iter().filter_map(|p| p.interval.steal).collect();
    WindowStats {
        n,
        mean,
        max: peak.interval.background,
        steal: (!steals.is_empty()).then(|| steals.iter().sum::<f64>() / steals.len() as f64),
        busiest: peak.interval.busiest.clone(),
    }
}

/// The running monitor; stops when dropped.
#[derive(Debug)]
pub struct Monitor {
    points: Arc<Mutex<Vec<Point>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Monitor {
    /// Starts reading once per [`PERIOD`].
    pub fn start() -> Self {
        let points = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let (points, stop) = (points.clone(), stop.clone());
            std::thread::Builder::new()
                .name("ruler-monitor".into())
                .spawn(move || {
                    let mut last = load::snapshot().ok().map(|s| (Instant::now(), s));
                    while !stop.load(Ordering::Relaxed) {
                        // Short naps, so dropping the monitor is quick.
                        let until = Instant::now() + PERIOD;
                        while Instant::now() < until && !stop.load(Ordering::Relaxed) {
                            std::thread::sleep(Duration::from_millis(50));
                        }
                        let Ok(now) = load::snapshot() else { continue };
                        let at = Instant::now();
                        if let Some((then, before)) = &last {
                            points.lock().expect("lock").push(Point {
                                at,
                                length: at - *then,
                                interval: load::interval(before, &now),
                            });
                        }
                        last = Some((at, now));
                    }
                })
                .ok()
        };
        Self {
            points,
            stop,
            thread,
        }
    }

    /// The readings of `from..to` so far.
    pub fn window(&self, from: Instant, to: Instant) -> WindowStats {
        window(&self.points.lock().expect("lock"), from, to)
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(at: Instant, background: f64) -> Point {
        Point {
            at,
            length: PERIOD,
            interval: Interval {
                background,
                steal: Some(0.01),
                busiest: vec![("cc1".into(), background * 8.0)],
            },
        }
    }

    #[test]
    fn windows_take_the_readings_inside() {
        let t0 = Instant::now();
        let points: Vec<Point> = (1..=10)
            .map(|i| point(t0 + PERIOD * i, if i > 5 { 0.5 } else { 0.0 }))
            .collect();
        let quiet = window(&points, t0, t0 + PERIOD * 5);
        assert_eq!(quiet.n, 5);
        assert_eq!(quiet.mean, 0.0);
        let busy = window(&points, t0 + PERIOD * 5, t0 + PERIOD * 10);
        assert_eq!(busy.n, 5);
        assert!((busy.mean - 0.5).abs() < 1e-9);
        assert_eq!(busy.max, 0.5);
        assert_eq!(busy.busiest[0].0, "cc1");
        assert_eq!(busy.steal, Some(0.01));
        assert_eq!(window(&points, t0, t0).n, 0);
    }

    #[test]
    fn the_monitor_reads_once_a_second() {
        let m = Monitor::start();
        let from = Instant::now();
        std::thread::sleep(Duration::from_millis(2300));
        let w = m.window(from, Instant::now());
        assert!(w.n >= 1, "{w:?}");
        assert!((0.0..=1.0).contains(&w.mean));
    }
}
