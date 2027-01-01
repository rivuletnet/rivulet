import { tr } from './locale';
// The traffic chart every client draws the same way (`RivuletKit/Logic/TrafficChart.swift`;
// `traffic-chart.test.ts` checks the constants against it): dense bars a pixel apart, no
// corners and no tracks behind them. Download stands above a thin zero line and takes most of
// the height; upload hangs below it in a narrow band on its own scale, so the chart shows what
// each direction is doing while the numbers compare their sizes. The newest bar drawn is
// solid, the others a little lighter. Lengths are CSS pixels.
import type { RatePoint, TrafficRange } from './api/traffic';

export const TRAFFIC_CHART = {
  /** The download's share of the chart's height, above the zero line; upload has the rest. */
  downShare: 0.75,
  /** The least height of a bar that moved anything at all. */
  minBar: 1.0,
  /** Space between two bars. */
  gap: 1.0,
  /** Space between the zero line and the bars on either side. */
  lineGap: 1.0,
  /** The zero line's thickness, in `--text-4` at this opacity. */
  lineWidth: 0.5,
  lineOpacity: 0.5,
  /** Every bar but the newest. */
  olderOpacity: 0.85,
  /** Every bar but the one pointed at, while one is. */
  dimmedOpacity: 0.35,
} as const;

export interface Rect {
  x: number;
  y: number;
  width: number;
  height: number;
}

/** One slot's bars; a direction that moved nothing has none. */
export interface Bar {
  slot: number;
  down: Rect | null;
  up: Rect | null;
}

export interface Layout {
  bars: Bar[];
  /** Where the zero line runs, from the top. */
  zeroY: number;
  /** What fills each direction's room: the range's fastest slot. */
  downTop: number;
  upTop: number;
}

const C = TRAFFIC_CHART;

/** The largest value, which fills its direction's room; 1 when nothing moved. */
export function top(values: number[]): number {
  const m = Math.max(0, ...values);
  return m > 0 ? m : 1;
}

/** A bar as tall as its share of the room, and at least `minBar` when anything moved. */
export function barHeight(value: number, max: number, room: number, scale = 2): number {
  if (!(value > 0) || room <= 0) return 0;
  const h = Math.round((value / max) * room * scale) / scale;
  return Math.min(room, Math.max(C.minBar, h));
}

/** The bars of `slots` in a `width` by `height` chart, edges on the device's pixels (`scale`
 * per CSS pixel). */
export function layout(slots: (RatePoint | null)[], width: number, height: number, scale = 2): Layout {
  const px = (v: number) => Math.round(v * scale) / scale;
  const n = Math.max(slots.length, 1);
  const slot = width / n;
  const zeroY = px(height * C.downShare);
  const downRoom = Math.max(0, zeroY - C.lineGap);
  const upRoom = Math.max(0, height - zeroY - C.lineGap);
  const downTop = top(slots.map((p) => p?.down ?? 0));
  const upTop = top(slots.map((p) => p?.up ?? 0));
  const bars: Bar[] = [];
  slots.forEach((p, i) => {
    if (!p) return;
    const x = px(i * slot);
    const w = Math.max(1 / scale, px((i + 1) * slot) - C.gap - x);
    const dh = barHeight(p.down, downTop, downRoom, scale);
    const uh = barHeight(p.up, upTop, upRoom, scale);
    if (dh === 0 && uh === 0) return;
    bars.push({
      slot: i,
      down: dh > 0 ? { x, y: zeroY - C.lineGap - dh, width: w, height: dh } : null,
      up: uh > 0 ? { x, y: zeroY + C.lineGap, width: w, height: uh } : null,
    });
  });
  return { bars, zeroY, downTop, upTop };
}

/** Under the chart's left edge; the right one is `现在`. */
export function rangeStart(range: TrafficRange): string {
  return range === 'minute'
    ? tr('−60 秒', '−60 s', '−60 с')
    : range === 'hour'
      ? tr('−1 小时', '−1 hr', '−1 ч')
      : '0:00';
}
