import { describe, expect, it } from 'vitest';
import type { TrafficPoint } from '../api/schema.gen';
import { accumulate } from './app.svelte';

const second = (time_ms: number, down: number): TrafficPoint => ({
  time_ms,
  interval_ms: 1000,
  downloaded_bytes: down,
  uploaded_bytes: 0,
});

describe('accumulate', () => {
  const minute = 60_000;

  it('adds seconds to the running minute', () => {
    const start = [{ ...second(0, 0), interval_ms: minute, downloaded_bytes: 10, partial: true }];
    const next = accumulate(start, second(5_000, 5), minute, 60 * minute);
    expect(next).toHaveLength(1);
    expect(next[0]).toMatchObject({ time_ms: 0, downloaded_bytes: 15, partial: true });
  });

  it('starts a new interval and closes the previous one', () => {
    const start = [{ ...second(0, 0), interval_ms: minute, downloaded_bytes: 10, partial: true }];
    const next = accumulate(start, second(61_000, 7), minute, 60 * minute);
    expect(next.map((p) => [p.time_ms, p.downloaded_bytes, p.partial])).toEqual([
      [0, 10, false],
      [60_000, 7, true],
    ]);
  });

  it('ignores seconds older than the last interval and drops points past the window', () => {
    const start = [{ ...second(120_000, 0), interval_ms: minute, partial: true }];
    expect(accumulate(start, second(10_000, 1), minute, 60 * minute)).toBe(start);
    const old = [{ ...second(0, 1), interval_ms: minute }];
    expect(accumulate(old, second(3 * minute, 1), minute, 2 * minute).map((p) => p.time_ms)).toEqual([
      3 * minute,
    ]);
  });
});
