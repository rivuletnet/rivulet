import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import type { Conclusion, ConclusionEnded, Event, NetworkIdentity } from './api/schema.gen';
import {
  applyConclusion,
  detail,
  headline,
  line,
  metaText,
  panelPlaces,
  places,
  tone,
  when,
  type Names,
} from './conclusions';
import { networkName } from './networks';

/** The cross-client sample (`apps/fixtures/conclusions`). */
const fixture = <T>(name: string): T =>
  JSON.parse(readFileSync(resolve(process.cwd(), '../apps/fixtures/conclusions', name), 'utf8')) as T;
const holding = fixture<Conclusion[]>('conclusions.list.json');
const ended = fixture<ConclusionEnded[]>('conclusion_ended.json');
const networks = fixture<NetworkIdentity[]>('network.list.json');
const expected =
  fixture<{ key: string; places: string[]; tone: string; notify: boolean; ended?: boolean }[]>(
    'expected.json',
  );
const names: Names = {
  network: (id) => {
    const n = networks.find((x) => x.id === id);
    return n ? networkName(n) : id;
  },
};

describe('conclusions', () => {
  it('places and colours the sample as the expected table says', () => {
    const all = [...holding.map((c) => [c, false] as const), ...ended.map((c) => [c, true] as const)];
    expect(all.length).toBe(expected.length);
    for (const want of expected) {
      const [c, isEnded] = all.find(([x, e]) => x.key === want.key && e === !!want.ended) ?? [];
      expect(c, want.key).toBeDefined();
      if (!c) continue;
      expect(places(c, isEnded), want.key).toEqual(want.places);
      expect(tone(c, isEnded), want.key).toBe(want.tone);
      // The overview: the top card is 待处理, the layers the two groups by colour.
      const panel = want.places.map((p) =>
        p === 'card'
          ? 'attention'
          : p === 'recent'
            ? 'recent'
            : want.tone === 'orange'
              ? 'reasons'
              : 'handled',
      );
      expect(panelPlaces(c, isEnded), want.key).toEqual(panel);
    }
  });

  it('words the sample from the text table', () => {
    const byKey = (k: string) => holding.find((c) => c.key.startsWith(k)) as Conclusion;
    const down = byKey('node_down:node:company-naive');
    expect(headline(down, names)).toBe('company-naive 连不上');
    expect(detail(down, names)).toBe('1 分内 8 次握手失败');
    const slow = byKey('local_network_slow');
    expect(line(slow, names)).toBe('蜂窝 变慢 · 建连 380 ms，平时 30 ms');
    expect(line(byKey('ipv6_unreachable'), names)).toBe('IPv6 不通，改走 IPv4');
    expect(line(byKey('mtu_blackhole:network'), names)).toBe('大包不通，缩小分段');
    const nodeSlow = byKey('node_slow');
    expect(line(nodeSlow, names)).toBe('company-naive 变慢 · 到节点 420 ms，平时 90 ms');
    // Failing more without being slower, the kernel names the variant.
    const failing: Conclusion = {
      ...nodeSlow,
      text: 'conclusion.node_slow/failing_more',
      args: { outbound: 'company-naive', states: 'failing_more', failure_rate: '0.4' },
    };
    expect(line(failing, names)).toBe('company-naive 失败变多 · 40% 失败');
    expect(line(byKey('service_down'), names)).toBe('example.com 失败变多 · 经 2 个出口 42% 失败');
    expect(line(byKey('subscription_quota_low'), names)).toBe(
      '订阅 sub-b 流量快用完 · 剩 5.00 GB · 已用 95.0 GB',
    );
    expect(headline(byKey('capture_external'), names)).toBe('系统代理 被别的程序改了');
    expect(line(byKey('suspect_dns'), names)).toBe('DNS 答案可疑 · 3 个名字，重新分流');
    for (const c of [...holding, ...ended]) {
      expect(line(c, names), c.key).not.toMatch(/\{|undefined/);
    }
  });

  it('writes when a conclusion held as 最近 does', () => {
    const at = (h: number, m: number) => new Date(2026, 11, 18, h, m).getTime();
    const c = { ...holding[0], since_ms: at(10, 16) } as Conclusion;
    expect(when(c)).toBe('10:16–');
    expect(when({ ...c, since_ms: at(9, 40), ended: 'recovered', ended_ms: at(9, 58) })).toBe('09:40–09:58');
  });

  it('writes the line under a conclusion from the text table', () => {
    const c = { ...holding[0], since_ms: new Date(2026, 11, 18, 11, 44).getTime() } as Conclusion;
    expect(metaText(c)).toBe('从 11:44 起 · 这个节点 · 依据 8 次');
    expect(metaText({ ...c, evidence: { ...c.evidence, count: 0 } })).toBe('从 11:44 起 · 这个节点');
  });

  it('follows the events: started, updated in place, ended', () => {
    const [a, b] = holding.filter((c) => c.level === 'tells_why') as [Conclusion, Conclusion];
    let items: Conclusion[] = [];
    items = applyConclusion(items, { kind: 'conclusion_started', data: a } as Event);
    items = applyConclusion(items, { kind: 'conclusion_started', data: b } as Event);
    expect(items).toHaveLength(2);
    items = applyConclusion(items, {
      kind: 'conclusion_updated',
      data: { ...a, evidence: { ...a.evidence, count: 99 } },
    } as Event);
    expect(items.find((c) => c.key === a.key)?.evidence.count).toBe(99);
    items = applyConclusion(items, {
      kind: 'conclusion_ended',
      data: { ...b, ended: 'recovered', ended_ms: 1 },
    } as Event);
    expect(items.map((c) => c.key)).toEqual([a.key]);
    const other = { kind: 'rule_set_updated', data: 'ads' } as Event;
    expect(applyConclusion(items, other)).toBe(items);
  });
});
