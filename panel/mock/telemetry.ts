// Simulated traffic for the mock kernel, deterministic in time: the same second always
// has the same rate, so history and live samples agree.

const MB = 1_000_000;

/** A stable pseudo-random number in [0, 1) for an integer. */
export function hash(n: number): number {
  let x = Math.imul((n | 0) ^ 0x9e3779b9, 0x85ebca6b);
  x = Math.imul(x ^ (x >>> 13), 0xc2b2ae35);
  x ^= x >>> 16;
  return (x >>> 0) / 4294967296;
}

/** Simulated global rates (bytes per second) for one Unix second. */
export function rateAt(sec: number): { down: number; up: number } {
  const burst = hash(Math.floor(sec / 17)) > 0.72 ? 7 * MB * Math.sin(((sec % 17) / 17) * Math.PI) : 0;
  const down =
    9 * MB + 5 * MB * Math.sin(sec / 23) + 2.5 * MB * Math.sin(sec / 7.3 + 1) + 4 * MB * (hash(sec) - 0.5);
  const up = 0.7 * MB + 0.35 * MB * Math.sin(sec / 19 + 2) + 0.5 * MB * (hash(sec + 7919) - 0.5);
  return { down: Math.max(0.35 * MB, down + burst), up: Math.max(0.08 * MB, up + burst * 0.06) };
}

/**
 * Average rates for a coarser interval. Hours of the day follow a daily curve: quiet at
 * night, busiest in the evening, far below the busy-second rates.
 */
export function averageAt(t: number, step: number): { down: number; up: number } {
  const n = Math.floor(t / step);
  const hour = new Date(t).getHours();
  const daily = step >= 15 * 60_000 ? 0.02 + 0.1 * Math.max(0, Math.sin(((hour - 6) / 24) * 2 * Math.PI)) : 1;
  return {
    down: (6 * MB + 4 * MB * Math.sin(n / 5) + 5 * MB * hash(n * 31)) * daily,
    up: (0.5 * MB + 0.3 * MB * Math.sin(n / 4 + 1) + 0.4 * MB * hash(n * 37)) * daily,
  };
}

/** A flow's rates for one second: most flows nearly idle, a few carry most traffic. */
export function flowRateAt(id: number, sec: number): { down: number; up: number } {
  const kind = hash(id * 101);
  const base = kind > 0.9 ? 6 * MB : kind > 0.7 ? 0.9 * MB : kind > 0.35 ? 40_000 : 1_500;
  if (hash(id * 11 + Math.floor(sec / 9)) < 0.15) return { down: 0, up: 0 };
  const down = base * (0.55 + 0.9 * hash(id * 7 + sec));
  return { down, up: down * (0.015 + 0.05 * hash(id * 3)) };
}
