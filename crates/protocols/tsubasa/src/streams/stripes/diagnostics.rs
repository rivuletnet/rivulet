//! One window per stream session. Only count numbered packets accepted by
//! Received, before delivery. An original and a repair may share a packet.
use super::Packet;
use std::io::Write;
use std::time::{Duration, Instant};

const WINDOW: usize = 1024 * 1024;
const IDLE: Duration = Duration::from_millis(100);

#[derive(Default)]
pub(super) struct Stats {
    last: Option<Instant>,
    packets: usize,
    bytes: usize,
    originals: usize,
    repairs: usize,
    recovered: usize,
    stripes: usize,
    max_k: usize,
    max_missing: usize,
    solves: usize,
    solve_time: Duration,
    max_solve: Duration,
    background_solves: usize,
    max_inline_solve: Duration,
    max_batch_rows: usize,
    max_solve_missing: usize,
    max_groups: usize,
    max_rows: usize,
    pub group_rejects: usize,
    pub row_rejects: usize,
}

impl Stats {
    pub fn begin(&mut self, p: &Packet<'_>) {
        if self.last.is_some_and(|t| t.elapsed() >= IDLE) {
            self.flush();
        }
        self.packets += 1;
        self.bytes += p.numbered.len();
        self.originals += usize::from(p.member.is_some());
        self.repairs += usize::from(p.repair.is_some());
    }

    pub fn shape(&mut self, k: usize, missing: usize) {
        self.stripes += 1;
        self.max_k = self.max_k.max(k);
        self.max_missing = self.max_missing.max(missing);
    }

    pub fn solve(
        &mut self,
        elapsed: Duration,
        batch_rows: usize,
        k: usize,
        missing: usize,
        background: bool,
    ) {
        if background {
            self.background_solves += 1;
        } else {
            self.max_inline_solve = self.max_inline_solve.max(elapsed);
        }
        self.max_k = self.max_k.max(k);
        self.max_missing = self.max_missing.max(missing);
        self.solves += 1;
        self.solve_time += elapsed;
        self.max_solve = self.max_solve.max(elapsed);
        self.max_batch_rows = self.max_batch_rows.max(batch_rows);
        self.max_solve_missing = self.max_solve_missing.max(missing);
    }

    pub fn reserve_rows(&mut self, rows: usize) {
        self.max_rows = self.max_rows.max(rows);
    }

    pub fn end(&mut self, recovered: usize, groups: usize, rows: usize) {
        self.max_groups = self.max_groups.max(groups);
        self.reserve_rows(rows);
        self.recovered += recovered;
        if self.bytes >= WINDOW {
            self.flush();
        } else {
            self.last = Some(Instant::now());
        }
    }

    pub fn flush(&mut self) {
        if self.packets == 0 && self.solves == 0 {
            return;
        }
        let _ = writeln!(
            std::io::stderr().lock(),
            "TSUBASA_RX packets={} bytes={} originals={} repairs={} recovered={} \
             stripes={} max_k={} max_missing={} solves={} solve_us={} max_solve_us={} \
             max_batch_rows={} max_solve_missing={} max_groups={} max_rows={} \
             group_rejects={} row_rejects={} background_solves={} max_inline_solve_us={}",
            self.packets,
            self.bytes,
            self.originals,
            self.repairs,
            self.recovered,
            self.stripes,
            self.max_k,
            self.max_missing,
            self.solves,
            self.solve_time.as_micros(),
            self.max_solve.as_micros(),
            self.max_batch_rows,
            self.max_solve_missing,
            self.max_groups,
            self.max_rows,
            self.group_rejects,
            self.row_rejects,
            self.background_solves,
            self.max_inline_solve.as_micros(),
        );
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::streams::packet;

    #[test]
    fn independent_windows_count_one_solve_for_an_entire_batch() {
        let mut rx = super::super::Stripes {
            stats: Some(Box::default()),
            groups: Default::default(),
            job: None,
            slots: 0,
        };
        let a = [
            3, 2, 7, 1, 1, 2, 0, 0, 0, 0, 9, 0, 170, 108, 213, 58, 3, 201, 92, 203,
        ];
        let b = [
            4, 3, 7, 1, 1, 2, 0, 0, 0, 1, 9, 0, 92, 178, 158, 241, 134, 236, 119, 215,
        ];
        let tail = [2, 1, 1, 1, 1, 3, 3, b'd', b'e', b'f', 11, 1, 1];
        for bytes in [&a[..], &b, &tail] {
            rx.accept(&packet::parse(bytes).unwrap(), 1);
        }
        let stats = rx.stats.as_mut().unwrap();
        assert_eq!((stats.packets, stats.originals, stats.repairs), (3, 1, 2));
        assert_eq!((stats.stripes, stats.max_k, stats.max_missing), (1, 2, 2));
        assert_eq!(
            (stats.solves, stats.max_solve_missing, stats.recovered),
            (1, 1, 1)
        );
        assert_eq!(
            (stats.max_batch_rows, stats.max_rows, stats.max_groups),
            (4, 4, 1)
        );
        stats.bytes = WINDOW - 1;
        rx.accept(&packet::parse(&[5, 4, 6]).unwrap(), 1);
        let stats = rx.stats.as_ref().unwrap();
        assert_eq!((stats.packets, stats.solves, stats.max_rows), (0, 0, 0));
    }
}
