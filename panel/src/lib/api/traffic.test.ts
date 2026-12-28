import { describe, expect, it } from 'vitest';
import type { TrafficPoint } from './schema.gen';
import { hourlyToday, localMidnight, rate, todayTotals } from './traffic';

const point = (
  time_ms: number,
  interval_ms: number,
  down: number,
  up: number,
  partial = false,
): TrafficPoint => ({
  time_ms,
  interval_ms,
  downloaded_bytes: down,
  uploaded_bytes: up,
  partial,
});

describe('traffic', () => {
  const now = new Date(2026, 10, 27, 15, 7, 30).getTime();
  const midnight = localMidnight(now);

  it('turns byte counts into rates', () => {
    expect(rate(point(0, 1000, 5000, 100), now)).toEqual({ t: 0, down: 5000, up: 100 });
    expect(rate(point(0, 60_000, 60_000, 600), now)).toMatchObject({ down: 1000, up: 10 });
  });

  it('divides a running interval by the time it has run', () => {
    const start = now - 30_000;
    expect(rate(point(start, 60_000, 30_000, 0, true), now).down).toBe(1000);
  });

  it('adds up today from local midnight, the running quarter included', () => {
    const q = 15 * 60_000;
    const quarters = [
      point(midnight - q, q, 1_000_000, 1), // yesterday
      point(midnight, q, 2_000_000, 2),
      point(midnight + 60 * q, q, 3_000_000, 3, true),
    ];
    expect(todayTotals(quarters, now)).toEqual({ down: 5_000_000, up: 5 });
  });

  it('groups quarter hours into local hours, the current one divided by its elapsed time', () => {
    const q = 15 * 60_000;
    const hour15 = new Date(2026, 10, 27, 15).getTime();
    const quarters = [
      point(midnight, q, 3_600_000, 0),
      point(midnight + q, q, 3_600_000, 0),
      point(hour15, q, 450_000, 0, true),
    ];
    const hours = hourlyToday(quarters, now);
    expect(hours.map((h) => new Date(h.t).getHours())).toEqual([0, 15]);
    expect(hours[0]?.down).toBe(2000);
    // 7.5 minutes into the hour.
    expect(hours[1]?.down).toBe(1000);
  });
});
