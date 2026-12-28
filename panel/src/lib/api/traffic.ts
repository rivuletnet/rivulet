// Turns the kernel's traffic samples (byte counts per interval) into the rates the
// panel draws, and adds up "today" in the browser's time zone.
import type { TrafficPoint } from './schema.gen';

/** Average rates over one interval, bytes per second. */
export interface RatePoint {
  /** Start of the interval, Unix milliseconds. */
  t: number;
  down: number;
  up: number;
}

/** One point per second for a minute, per minute for an hour, per hour for today. */
export type TrafficRange = 'minute' | 'hour' | 'day';

export const RANGE_STEP_MS: Record<TrafficRange, number> = {
  minute: 1_000,
  hour: 60_000,
  day: 3_600_000,
};

export interface DayTotals {
  down: number;
  up: number;
}

/**
 * The rates of a sample. A running interval (`partial`) is divided by the time it has run
 * so far, so the newest bar does not dip just because the interval is not over.
 */
export function rate(p: TrafficPoint, now: number): RatePoint {
  const ms = p.partial ? Math.max(1000, Math.min(p.interval_ms, now - p.time_ms)) : p.interval_ms;
  const per = ms > 0 ? 1000 / ms : 0;
  return { t: p.time_ms, down: p.downloaded_bytes * per, up: p.uploaded_bytes * per };
}

export function localMidnight(now: number): number {
  const d = new Date(now);
  return new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();
}

/** Bytes since local midnight, from quarter-hour points (the running one included). */
export function todayTotals(quarters: TrafficPoint[], now: number): DayTotals {
  const midnight = localMidnight(now);
  let down = 0;
  let up = 0;
  for (const p of quarters) {
    if (p.time_ms < midnight || p.time_ms > now) continue;
    down += p.downloaded_bytes;
    up += p.uploaded_bytes;
  }
  return { down, up };
}

/**
 * Hourly rates for today, local time, from quarter-hour points. Every hour boundary in
 * every time zone falls on a quarter hour, so each point belongs to exactly one hour. The
 * current hour is divided by the time it has run.
 */
export function hourlyToday(quarters: TrafficPoint[], now: number): RatePoint[] {
  const midnight = localMidnight(now);
  const d = new Date(midnight);
  const hourStart = (h: number) => new Date(d.getFullYear(), d.getMonth(), d.getDate(), h).getTime();
  const out: RatePoint[] = [];
  for (let h = 0; h < 24; h++) {
    const start = hourStart(h);
    const end = hourStart(h + 1);
    if (start > now) break;
    let down = 0;
    let up = 0;
    let seen = false;
    for (const p of quarters) {
      if (p.time_ms >= start && p.time_ms < end) {
        down += p.downloaded_bytes;
        up += p.uploaded_bytes;
        seen = true;
      }
    }
    if (!seen) continue;
    const secs = Math.max(1, (Math.min(end, now) - start) / 1000);
    out.push({ t: start, down: down / secs, up: up / secs });
  }
  return out;
}

/**
 * A point's fastest second, bytes per second. A second without the kernel's figure is its
 * own speed; a coarser point without it (saved before the kernel counted it) is at least its
 * average.
 */
export function peakRates(p: TrafficPoint): { down: number; up: number } {
  const per = 1000 / Math.max(1, p.interval_ms);
  return {
    down: p.peak_download_rate ?? p.downloaded_bytes * per,
    up: p.peak_upload_rate ?? p.uploaded_bytes * per,
  };
}

/** The fastest second among `points`, bytes per second. */
export function peak(points: TrafficPoint[]): { down: number; up: number } {
  let down = 0;
  let up = 0;
  for (const p of points) {
    const r = peakRates(p);
    down = Math.max(down, r.down);
    up = Math.max(up, r.up);
  }
  return { down, up };
}

export interface Slot {
  /** Start of the interval this slot covers. */
  t: number;
  point: RatePoint | null;
}

/**
 * Places points into fixed slots ending at the current one, so bars keep their position as
 * time moves: the last 60 seconds or minutes (newest on the right), the 24 hours of today.
 * Missing intervals stay empty. For the minute, `now` is the last finished second.
 */
export function slots(points: RatePoint[], range: TrafficRange, now: number): Slot[] {
  const step = RANGE_STEP_MS[range];
  if (range === 'day') {
    const byHour = new Map(points.map((p) => [new Date(p.t).getHours(), p]));
    const d = new Date(now);
    const midnight = localMidnight(now);
    return Array.from({ length: 24 }, (_, h) => {
      const t = new Date(d.getFullYear(), d.getMonth(), d.getDate(), h).getTime();
      const p = byHour.get(h);
      return { t, point: p && p.t >= midnight ? p : null };
    });
  }
  const newest = points.reduce<RatePoint | null>((a, p) => (!a || p.t > a.t ? p : a), null);
  if (range === 'minute' && newest) {
    // The kernel stamps a second when it samples, not on the second, so a stamp's second
    // can skip one or repeat one. Seconds are counted back from the newest instead, which
    // stands in the last slot until a second goes by without one.
    const late = now > newest.t + 2 * step ? Math.floor((now - newest.t - step) / step) : 0;
    const last = Math.floor(newest.t / step) * step + late * step;
    const out: Slot[] = Array.from({ length: 60 }, (_, i) => ({ t: last - (59 - i) * step, point: null }));
    for (const p of points) {
      const back = late + Math.round((newest.t - p.t) / step);
      const s = out[59 - back];
      if (back >= 0 && s) s.point = p;
    }
    return out;
  }
  const current = Math.floor(now / step);
  const out: Slot[] = Array.from({ length: 60 }, (_, i) => ({ t: (current - 59 + i) * step, point: null }));
  for (const p of points) {
    const back = current - Math.floor(p.t / step);
    const s = out[59 - back];
    if (back >= 0 && s) s.point = p;
  }
  return out;
}
