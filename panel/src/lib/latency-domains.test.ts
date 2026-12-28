import { describe, expect, it } from 'vitest';
import type { Flow, LatencyResult, RuleSetStatus } from './api/schema.gen';
import { addressOf } from './flows';
import { flowsPerGroup, latencyStages, latencyText, latencyTitle, latencyTone } from './nodes';
import { ruleSetView } from './rulesets';

const ok = (ms: number): LatencyResult => ({
  outbound: 'a',
  url: 'https://www.gstatic.com/generate_204',
  tested_at_ms: 0,
  cold_ms: ms * 5,
  unified_ms: ms,
  status: 204,
});

describe('latency', () => {
  it('shows milliseconds, with 0 as a real result', () => {
    expect(latencyText(ok(0))).toBe('<1 ms');
    expect(latencyText(ok(68))).toBe('68 ms');
    expect(latencyText(undefined)).toBe('—');
  });

  it('shows the unified latency, or the new connection without one', () => {
    expect(latencyText(ok(61))).toBe('61 ms');
    expect(latencyText({ ...ok(61), unified_ms: null })).toBe('305 ms');
  });

  it('colours only by speed: fast, usable, slow or failed', () => {
    expect(latencyTone(ok(0))).toBe('ok');
    expect(latencyTone(ok(299))).toBe('ok');
    expect(latencyTone(ok(300))).toBe('reject');
    expect(latencyTone(ok(799))).toBe('reject');
    expect(latencyTone(ok(800))).toBe('danger');
    expect(latencyTone(undefined)).toBe('muted');
  });

  it('puts the new connection and its stages in the tooltip', () => {
    const r: LatencyResult = {
      ...ok(61),
      cold_ms: 324,
      segments: { resolve_ms: 0, connect_ms: 202, handshake_ms: 61, request_ms: 61 },
    };
    const title = latencyTitle(r, 60_000);
    expect(title).toContain('统一延迟 61 ms · 新建连接 324 ms');
    expect(title).toContain('解析 0 · 建连 202 · 握手 61 · 请求 61 ms');
    // A failed test has the stages it completed.
    expect(latencyStages({ ...r, segments: { resolve_ms: 3, connect_ms: 40 } })).toBe('解析 3 · 建连 40 ms');
    expect(latencyStages({ ...r, segments: null })).toBe('');
  });

  it('names failures in Chinese and keeps the detail for the tooltip', () => {
    const failed: LatencyResult = {
      ...ok(0),
      cold_ms: null,
      unified_ms: null,
      error: { kind: 'timeout', message: 'no response' },
    };
    expect(latencyText(failed)).toBe('超时');
    expect(latencyTone(failed)).toBe('danger');
    expect(latencyText({ ...failed, status: 503, error: { kind: 'status', message: 'HTTP 503' } })).toBe(
      '状态码 503',
    );
    const now = 10 * 60_000;
    expect(latencyTitle(failed, now)).toContain('gstatic.com');
    expect(latencyTitle(failed, now)).toContain('no response');
  });
});

describe('flows', () => {
  const flow = (over: Partial<Flow>): Flow => ({
    id: 1,
    destination: '203.0.113.24:443',
    generation: 1,
    inbound: 'tun-in',
    network: 'tcp',
    source: '198.18.0.1:5000',
    route: { outbound: 'a', reason: 'final' },
    ...over,
  });

  it('knows the address behind a name', () => {
    const reverse = flow({ domain: 'static.example.org', domain_source: 'reverse' });
    expect(addressOf(reverse)).toBe('203.0.113.24');
    const request = flow({
      destination: 'api.example.com:443',
      domain: 'api.example.com',
      domain_source: 'request',
    });
    expect(addressOf(request)).toBeNull();
  });

  it('counts flows per selector group from the route, nested groups too', () => {
    const counts = flowsPerGroup([
      flow({
        route: {
          outbound: 'tokyo',
          reason: '',
          selectors: [
            { group: 'proxy', member: 'asia' },
            { group: 'asia', member: 'tokyo' },
          ],
        },
      }),
      flow({ route: { outbound: 'tokyo', reason: '', selectors: [{ group: 'asia', member: 'tokyo' }] } }),
      flow({}),
    ]);
    expect(counts).toEqual({ proxy: 1, asia: 2 });
  });
});

describe('rule sets', () => {
  const now = 100 * 3600_000;
  const remote = (over: Partial<RuleSetStatus>): RuleSetStatus => ({
    name: 'r',
    type: 'remote',
    format: 'binary',
    source: 'https://rules.example.com/r.srs',
    entries: 12_480,
    ...over,
  });

  it('reads the state of local and remote sets', () => {
    expect(ruleSetView(remote({ type: 'local', updated_at_ms: now - 3600_000 }), now)).toMatchObject({
      kind: '本地',
      entries: '12,480 条',
      status: '文件修改于 1 小时前',
    });
    expect(
      ruleSetView(
        remote({ result: 'updated', updated_at_ms: now - 120_000, next_update_ms: now + 3600_000 }),
        now,
      ),
    ).toMatchObject({ tone: 'ok', status: '更新于 2 分钟前', next: '下次检查 1 小时后' });
    const failed = ruleSetView(
      remote({ result: 'failed', error: 'HTTP 404', next_update_ms: now + 60_000 }),
      now,
    );
    expect(failed.tone).toBe('danger');
    expect(failed.status).toBe('更新失败：HTTP 404，现在按空规则集运行');
    expect(ruleSetView(remote({ entries: 0 }), now)).toMatchObject({
      entries: '—',
      status: '还没下载',
      next: '正在检查',
    });
  });
});
