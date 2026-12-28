import { describe, expect, it } from 'vitest';
import type { ManagedStatus, ProcessStep, SubscriptionStatus } from './api/schema.gen';
import {
  alignEffects,
  configuredSteps,
  effectText,
  host,
  managedFailureText,
  managedSkipped,
  newStep,
  plan,
  quota,
  shortError,
  stepOf,
  stepProblem,
  stepRow,
  subscriptionView,
} from './sources';

const now = new Date(2026, 11, 11, 12, 0, 0).getTime();

describe('subscriptions', () => {
  it('reads a subscription in a few words', () => {
    const s: SubscriptionStatus = {
      name: 'airport',
      type: 'remote',
      nodes: 42,
      skipped: [
        { reason: 'unsupported_type', count: 3, example: 'ssr://…' } as SubscriptionStatus['skipped'][number],
      ],
      updated_ms: now - 3 * 3600_000,
      next_update_ms: now + 9 * 3600_000,
      userinfo: { upload: 0, download: 50 * 1024 ** 3, total: 200 * 1024 ** 3, expire: null },
    };
    const v = subscriptionView(s, now);
    expect(v.kind).toBe('远程');
    expect(v.nodes).toBe('42 个节点 · 跳过 3');
    expect(v.status).toBe('更新于 3 小时前');
    expect(v.tone).toBe('ok');
    expect(v.next).toBe('下次 9 小时后');
    expect(v.skipped).toEqual([{ text: '协议不支持 3', example: 'ssr://…' }]);
    expect(v.quota?.used).toBe(0.25);
    expect(v.quota?.text).toBe('剩余 150 GB');
    expect(v.plan).toBe('剩余 150 GB / 200 GB');
    // An expiry without an allowance is told too.
    const ends = { ...s, userinfo: { expire: new Date(2026, 11, 31, 12).getTime() / 1000 } };
    expect(subscriptionView(ends, now)).toMatchObject({ quota: null, plan: '2026-12-31 到期' });

    // A check that brought nothing new counts.
    const checked = { ...s, checked_ms: now - 3600_000 };
    expect(subscriptionView(checked, now).status).toBe('更新于 1 小时前');

    const failed = subscriptionView({ ...s, category: 'timeout', error: 'timed out' }, now);
    expect(failed.status).toBe('更新失败：超时');
    expect(failed.tone).toBe('danger');
    const refused = {
      ...s,
      code: 'download.refused' as const,
      error: 'HTTP 401',
      updated_ms: now - 6 * 86_400_000,
    };
    expect(subscriptionView(refused, now)).toMatchObject({
      tone: 'muted',
      status: '服务器拒绝了请求，仍在用 6 天前的内容',
    });
    expect(subscriptionView({ ...refused, updated_ms: null }, now).tone).toBe('danger');
    expect(subscriptionView({ ...s, type: 'local', updated_ms: null }, now)).toMatchObject({
      kind: '本地',
      status: '还没下载',
      tone: 'muted',
      next: null,
    });
  });

  it('shortens errors and quotas', () => {
    expect(shortError(null)).toBe('原因不明');
    expect(shortError('a very long error message here')).toBe('a very long erro…');
    expect(quota({ total: 0 })).toBeNull();
    expect(quota({ total: 10, download: 20 })?.used).toBe(1);
    expect(
      plan({
        total: 200 * 1024 ** 3,
        download: 50 * 1024 ** 3,
        expire: new Date(2026, 11, 31, 12).getTime() / 1000,
      }),
    ).toBe('剩余 150 GB / 200 GB · 2026-12-31 到期');
    expect(plan({ upload: 1 })).toBeNull();
    expect(host('https://sub.example.com/link?token=x')).toBe('sub.example.com');
    expect(host('not a url')).toBe('not a url');
  });
});

describe('managed configuration', () => {
  it('reads failures and skipped items', () => {
    expect(
      managedFailureText({ category: 'connect', error: 'refused', next_attempt_ms: now + 25 * 60_000 }, now),
    ).toBe('更新失败：连不上 · 25 分钟后重试');
    const m = {
      source: 'https://example.com/clash.yaml',
      report: {
        items: [
          { location: 'proxies[3]', status: 'skipped' },
          { location: 'proxies[3]', status: 'skipped' },
          { location: 'rules[1]', status: 'converted' },
        ],
        geo_rules: [{ location: 'rules[9]' }],
      },
    } as unknown as ManagedStatus;
    expect(managedSkipped(m)).toBe(2);
    expect(managedSkipped({ source: 'x' } as ManagedStatus)).toBe(0);
  });
});

describe('cleaning steps', () => {
  it('round-trips steps through rows', () => {
    const steps: ProcessStep[] = [
      { include: '香港|日本' },
      { exclude: '过期' },
      { rename: [{ pattern: '^\\S+ ', replace: '' }] },
      { dedupe: true },
      { sort: 'name' },
    ];
    for (const s of steps) expect(stepOf(stepRow(s))).toEqual(s);
  });

  it('asks for a pattern', () => {
    expect(stepProblem(newStep('include'))).toBe('缺正则');
    expect(stepProblem(newStep('rename'))).toBe('缺正则');
    expect(stepProblem({ ...newStep('rename'), renames: [] })).toBe('缺正则');
    expect(stepProblem(newStep('dedupe'))).toBeNull();
    expect(stepProblem({ ...newStep('exclude'), pattern: 'x' })).toBeNull();
  });

  it('finds the configured steps', () => {
    const config = { subscriptions: [{ name: 'a', process: [{ dedupe: true }] }, { name: 'b' }] };
    expect(configuredSteps(config, 'a')).toEqual([{ dedupe: true }]);
    expect(configuredSteps(config, 'b')).toEqual([]);
    expect(configuredSteps(null, 'a')).toEqual([]);
  });

  it('describes effects and lines them up with unchanged steps only', () => {
    expect(effectText({ exclude: 4 })).toBe('去掉 4');
    expect(effectText({ rename: { changed: [{ before: 'a', after: 'b' }], errors: 1 } })).toBe(
      '改名 1 · 跳过 1',
    );
    expect(effectText({ sort: { moved: 3, order: 'name' } })).toBe('移动 3');
    const saved: ProcessStep[] = [{ exclude: 'x' }, { dedupe: true }];
    const effects = [{ exclude: 2 }, { dedupe: 1 }];
    expect(alignEffects(saved, saved, effects)).toEqual(effects);
    expect(alignEffects(saved, [{ exclude: 'y' }, { dedupe: true }], effects)).toEqual([null, null]);
    expect(alignEffects(saved, [...saved, { sort: 'name' }], effects)).toEqual([...effects, null]);
  });
});
