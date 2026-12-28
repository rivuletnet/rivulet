import { flushSync, mount, unmount, type Component } from 'svelte';
import { afterEach, describe, expect, it } from 'vitest';
import type { Explanation } from '../explain';
import ConfigDiff from './ConfigDiff.svelte';
import RouteTrace from './RouteTrace.svelte';
import Segmented from './Segmented.svelte';
import { slots } from '../api/traffic';
import TrafficChart from './TrafficChart.svelte';

let mounted: Record<string, unknown>[] = [];
function render(component: unknown, props: Record<string, unknown>) {
  const target = document.createElement('div');
  document.body.appendChild(target);
  const c = mount(component as Component<Record<string, unknown>>, { target, props });
  mounted.push(c);
  flushSync();
  return target;
}
afterEach(() => {
  for (const c of mounted) unmount(c);
  mounted = [];
  document.body.innerHTML = '';
});

describe('TrafficChart', () => {
  const now = new Date(2026, 10, 27, 15, 30, 0).getTime();
  const points = Array.from({ length: 60 }, (_, i) => ({
    t: now - (60 - i) * 1000,
    down: (i + 1) * 100_000,
    up: (i + 1) * 10_000,
  }));

  it('places a minute into 60 slots, newest on the right, gaps left empty', () => {
    const s = slots(points.slice(10), 'minute', now);
    expect(s).toHaveLength(60);
    expect(s.at(-1)?.point?.t).toBe(points.at(-1)?.t);
    expect(s[0]?.point).toBeNull();
  });

  it('places today into 24 hourly slots', () => {
    const s = slots([{ t: new Date(2026, 10, 27, 3).getTime(), down: 1, up: 1 }], 'day', now);
    expect(s).toHaveLength(24);
    expect(s[3]?.point).not.toBeNull();
    expect(s.filter((x) => x.point)).toHaveLength(1);
  });

  it('places a second stamped off the second by counting back from the newest', () => {
    // The kernel stamps each second when it samples it, a few milliseconds late here, so
    // some stamps fall into the next second.
    const late = [0, 7, 2, 9, 4, 12, 1, 6];
    const base = 1_000_995;
    const pts = Array.from({ length: 60 }, (_, i) => ({
      t: base + i * 1000 + (late[i % 8] ?? 0),
      down: i + 1,
      up: 0,
    }));
    expect(slots(pts, 'minute', 1_060_000).map((s) => s.point?.down)).toEqual(pts.map((p) => p.down));
    // No second for a while: the bars move along.
    const later = slots(pts, 'minute', 1_064_100);
    expect(later[59]?.point).toBeNull();
    expect(later[56]?.point?.down).toBe(60);
  });

  it('draws download above the zero line and upload in its band, each on its own scale', () => {
    const el = render(TrafficChart, { points, range: 'minute', now });
    expect(el.querySelector('.zero')).not.toBeNull();
    expect(el.querySelector('.ends')?.textContent).toContain('−60 秒');
  });

  it('shows the time and both speeds for the bar under the keyboard focus', () => {
    const el = render(TrafficChart, { points, range: 'minute', now });
    const plot = el.querySelector<HTMLElement>('[role="slider"]');
    plot?.dispatchEvent(new FocusEvent('focus'));
    plot?.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowLeft', bubbles: true }));
    flushSync();
    const tip = el.querySelector('.tip');
    expect(tip?.textContent).toContain('5.90 MB/s');
    expect(tip?.textContent).toContain('590 KB/s'); // each speed in its own unit
    expect(tip?.textContent).toContain('1 秒前');
  });
});

describe('Segmented', () => {
  it('selects with clicks and arrow keys', () => {
    const picked: string[] = [];
    const el = render(Segmented, {
      label: '模式',
      value: 'rule',
      options: [
        { value: 'rule', label: '规则' },
        { value: 'global', label: '全局' },
      ],
      onchange: (v: string) => picked.push(v),
    });
    const buttons = el.querySelectorAll<HTMLButtonElement>('[role="radio"]');
    expect(buttons[0]?.getAttribute('aria-checked')).toBe('true');
    buttons[0]?.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true }));
    flushSync();
    expect(picked).toEqual(['global']);
    expect(buttons[1]?.getAttribute('aria-checked')).toBe('true');
  });
});

describe('ConfigDiff', () => {
  it('shows changed lines with context and line numbers', () => {
    const before = Array.from({ length: 12 }, (_, i) => `line ${i + 1}`).join('\n');
    const after = before.replace('line 6', 'line six');
    const el = render(ConfigDiff, { before, after, context: 1 });
    expect(el.querySelectorAll('.line.add')).toHaveLength(1);
    expect(el.querySelectorAll('.line.del')).toHaveLength(1);
    expect(el.querySelector('.skip')?.textContent).toContain('4 行未改动');
    expect(el.querySelector('.line.add .ln:nth-child(2)')?.textContent).toBe('6');
  });
});

describe('RouteTrace', () => {
  const explanation: Explanation = {
    destination: 'api.example.com:443',
    network: 'tcp',
    inbound: null,
    generation: 1,
    rows: [
      { index: 0, name: '局域网', result: 'missed', why: '目标不是私有地址' },
      { index: 1, name: '广告', result: 'missed', why: '不在规则集 ads 里' },
      { index: 2, name: 'AI 服务', result: 'matched', why: '域名后缀 example.com 命中' },
    ],
    matched: { index: 2, name: 'AI 服务', result: 'matched', why: '' },
    verdict: { kind: 'route', outbound: '东京 01', chain: ['节点选择', '东京 01'] },
    resolution: null,
  };
  const outbounds = [
    {
      name: '东京 01',
      type: 'naive',
      kind: 'node' as const,
      role: 'node' as const,
      label: 'Naive',
      address: null,
      members: [],
      default: null,
      policy: null,
    },
    {
      name: '节点选择',
      type: 'selector',
      kind: 'group' as const,
      role: 'group' as const,
      label: '选择组',
      address: null,
      members: ['东京 01'],
      default: null,
      policy: 'disconnect' as const,
    },
  ];

  it('lists every rule and the outbound chain', () => {
    const el = render(RouteTrace, { explanation, outbounds });
    expect([...el.querySelectorAll('li .name')].map((n) => n.textContent)).toEqual([
      '局域网',
      '广告',
      'AI 服务',
    ]);
    expect([...el.querySelectorAll('.chip')].map((n) => n.textContent?.trim())).toEqual([
      '规则 AI 服务',
      '节点选择',
      '东京 01 · Naive',
    ]);
    expect(el.textContent).toContain('域名交给节点解析');
  });

  it('offers to resolve when the explanation stops at a rule that needs addresses', () => {
    let ran = 0;
    const pending: Explanation = {
      ...explanation,
      rows: [{ index: 0, name: '内网', result: 'pending', why: '要解析域名才能判断' }],
      matched: null,
      verdict: { kind: 'pending', need: 'resolve' },
    };
    const el = render(RouteTrace, {
      explanation: pending,
      outbounds,
      resolve: { run: () => ran++, allowed: true, busy: false },
    });
    const button = [...el.querySelectorAll('button')].find((b) => b.textContent?.includes('真的解析一次'));
    expect(el.textContent?.replace(/\s+/g, '')).toContain('算作测试流量');
    button?.click();
    expect(ran).toBe(1);
    const denied = render(RouteTrace, {
      explanation: pending,
      outbounds,
      resolve: { run: () => ran++, allowed: false, busy: false },
    });
    expect(
      [...denied.querySelectorAll('button')].find((b) => b.textContent?.includes('真的解析'))?.disabled,
    ).toBe(true);
  });

  it('folds the rules that missed when compact, until asked', () => {
    const el = render(RouteTrace, { explanation, outbounds, compact: true });
    expect(el.querySelectorAll('li')).toHaveLength(1);
    const unfold = el.querySelector<HTMLButtonElement>('.unfold');
    expect(unfold?.textContent).toContain('前面 2 条规则没有命中');
    unfold?.click();
    flushSync();
    expect(el.querySelectorAll('li')).toHaveLength(3);
  });
});
