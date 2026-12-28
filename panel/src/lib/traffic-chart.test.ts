import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import { layout, rangeStart, TRAFFIC_CHART, barHeight } from './traffic-chart';

const rate = (down: number, up: number) => ({ t: 0, down, up });

describe('traffic chart', () => {
  it('has the Apple apps’ constants', () => {
    const source = readFileSync(
      resolve(process.cwd(), '../apps/macos/Sources/RivuletKit/Logic/TrafficChart.swift'),
      'utf8',
    );
    // Clipping is the statistics chart's (`clip*`), a page the panel does not have.
    const swift = Object.fromEntries(
      [...source.matchAll(/public static let (\w+) = ([0-9.]+)/g)]
        .filter((m) => !(m[1] ?? '').startsWith('clip'))
        .map((m) => [m[1], Number(m[2])]),
    );
    expect({ ...TRAFFIC_CHART }).toEqual(swift);
  });

  it('puts download above the line and upload in its band on its own scale', () => {
    // 100 by 40: the line at 30, download's room 29, upload's 9.
    const l = layout([rate(4_000_000, 100_000), rate(2_000_000, 50_000)], 100, 40);
    expect(l.zeroY).toBe(30);
    expect(l.bars[0]?.down).toEqual({ x: 0, y: 0, width: 49, height: 29 });
    // Upload is far slower than download yet fills its band.
    expect(l.bars[0]?.up).toEqual({ x: 0, y: 31, width: 49, height: 9 });
    expect(l.bars[1]?.down?.height).toBe(14.5);
    expect(l.bars[1]?.up?.height).toBe(4.5);
  });

  it('keeps bars a pixel apart and draws nothing for empty slots', () => {
    const l = layout([rate(1, 1), null, rate(0, 0), rate(1, 0)], 40, 20);
    expect(l.bars.map((b) => b.slot)).toEqual([0, 3]);
    const first = l.bars[0]?.down;
    expect(first && first.x + first.width).toBe(9);
    expect(l.bars[1]?.down?.x).toBe(30);
    expect(l.bars[1]?.up).toBeNull();
  });

  it('draws a trickle a pixel tall', () => {
    const l = layout([rate(10_000_000, 1), rate(1, 1_000)], 20, 40);
    expect(l.bars[1]?.down?.height).toBe(TRAFFIC_CHART.minBar);
    expect(l.bars[0]?.up?.height).toBe(TRAFFIC_CHART.minBar);
    expect(barHeight(0, 1, 10)).toBe(0);
  });

  it('names where the range starts', () => {
    expect(['minute', 'hour', 'day'].map((r) => rangeStart(r as 'minute'))).toEqual([
      '−60 秒',
      '−1 小时',
      '0:00',
    ]);
  });
});
