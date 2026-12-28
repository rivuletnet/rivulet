import { describe, expect, it } from 'vitest';
import { asDestination, describeResolution, explain, missedWhy, ruleFromSummary } from './explain';

const config = {
  nodes: [{ type: 'naive', name: '东京 01', server: 'tokyo-01.example.com' }],
  groups: [{ name: '节点选择', members: ['东京 01'] }],
  rules: [
    { name: '局域网', ip_is_private: true, to: 'direct' },
    { name: '广告', rule_set: ['ads'], action: 'reject', method: 'drop' },
    { name: 'AI 服务', domain_suffix: ['example.com'], to: '节点选择' },
  ],
  final: 'direct',
};

describe('explain', () => {
  it('reads each rule, why it missed or matched, and the outbound chain', () => {
    const e = explain(
      {
        destination: 'api.example.com:443',
        network: 'tcp',
        generation: 42,
        trace: {
          events: [
            { event: 'rule', rule: 0, name: '局域网', result: 'missed', reason: 'resolve_disabled' },
            { event: 'rule', rule: 1, name: '广告', result: 'missed', reason: 'rule_set' },
            { event: 'rule', rule: 2, name: 'AI 服务', result: 'matched', reason: null },
          ],
          decision: { rule: 2, action: { route: '节点选择' } },
        },
        route: { outbound: '东京 01', chain: ['节点选择', '东京 01'], selectors: [] },
      },
      config,
    );
    expect(e.rows.map((r) => [r.name, r.result, r.why])).toEqual([
      ['局域网', 'missed', '目标是域名且规则不解析，IP 条件不成立'],
      ['广告', 'missed', '不在规则集 ads 里'],
      ['AI 服务', 'matched', '域名后缀 example.com 命中'],
    ]);
    expect(e.verdict).toEqual({ kind: 'route', outbound: '东京 01', chain: ['节点选择', '东京 01'] });
    expect(e.matched?.index).toBe(2);
  });

  it('adds a final row when no rule matched', () => {
    const e = explain(
      {
        destination: 'other.example.net:443',
        trace: { events: [], decision: { rule: null, action: { route: 'direct' } } },
        route: { outbound: 'direct', chain: ['direct'] },
      },
      config,
    );
    expect(e.rows.at(-1)).toMatchObject({ index: null, name: '最终', result: 'matched' });
  });

  it('labels an inferred LAN route separately from final and numbered rules', () => {
    const e = explain(
      {
        trace: {
          events: [{ event: 'rule', rule: 1, result: 'skipped', reason: 'LAN target not specified' }],
          decision: { rule: null, inferred: 'route.lan_direct', action: { route: 'direct' } },
        },
      },
      config,
    );
    expect(e.rows[0]).toMatchObject({ result: 'skipped', why: '没有写明这个局域网目标' });
    expect(e.matched).toMatchObject({
      index: null,
      inferred: 'route.lan_direct',
      why: '使用目标的默认去向 route.lan_direct',
    });
  });

  it('reports rejections and pending lookups', () => {
    const rejected = explain(
      {
        destination: 'ads.example.net:443',
        trace: {
          events: [{ event: 'rule', rule: 1, result: 'matched' }],
          decision: { rule: 1, action: { reject: 'drop' } },
        },
        route: null,
      },
      config,
    );
    expect(rejected.verdict).toEqual({ kind: 'reject', method: 'drop' });
    const pending = explain(
      {
        destination: 'a.example.org:443',
        trace: { events: [{ event: 'requested', rule: 0, need: 'resolve' }], decision: null },
        pending: 'resolve',
      },
      config,
    );
    expect(pending.rows[0]?.result).toBe('pending');
    expect(pending.verdict).toEqual({ kind: 'pending', need: 'resolve' });
  });

  it('describes a resolution the explanation made', () => {
    expect(
      describeResolution({
        name: 'www.example.com',
        result: { addresses: ['203.0.113.7'] },
        servers: ['remote-dns'],
        elapsed_ms: 24,
      }),
    ).toBe('www.example.com 解析为 203.0.113.7（remote-dns，24 ms）');
    expect(describeResolution({ name: 'x.example.com', result: 'no_records', servers: [] })).toBe(
      'x.example.com 解析后没有地址',
    );
    expect(describeResolution({ name: 'y.example.com', result: { failed: 'timeout' } })).toBe(
      'y.example.com 解析失败（timeout）',
    );
  });

  it('falls back to the configured name and a generic reason', () => {
    expect(missedWhy('mode', { mode: ['global'] })).toBe('当前模式不是全局');
    expect(missedWhy('something_new', undefined)).toBe('条件 something_new 不成立');
    expect(missedWhy('ip_protocol', { ip_protocol: ['gre', 50] })).toBe('IP 协议不是 GRE、50');
    // A condition failing inside a rule set names the set.
    expect(missedWhy('ip_cidr', { rule_set: 'blocked' })).toBe('不在规则集 blocked 里');
  });
});

describe('summaries and input', () => {
  it('reads the rule from a route summary', () => {
    expect(ruleFromSummary('rule 4 (AI 服务), 节点选择 selects 东京 01')).toBe('AI 服务');
    expect(ruleFromSummary('rule 3')).toBe('规则 3');
    expect(ruleFromSummary('final, 节点选择 selects 东京 01')).toBe('最终');
  });

  it('recognises destinations typed into the palette', () => {
    expect(asDestination('example.com')).toBe('example.com:443');
    expect(asDestination('https://example.com/path')).toBe('example.com:443');
    expect(asDestination('http://example.com')).toBe('example.com:80');
    expect(asDestination('example.com:8443')).toBe('example.com:8443');
    expect(asDestination('192.168.1.1:80')).toBe('192.168.1.1:80');
    expect(asDestination('节点')).toBeNull();
    expect(asDestination('nodes')).toBeNull();
  });
});

describe('rule names', () => {
  it('picks a name no rule has yet', async () => {
    const { uniqueRuleName } = await import('./config-model');
    const config = { rules: [{ name: '临时：a' }, { name: '临时：a 2' }] };
    expect(uniqueRuleName(config, '临时：b')).toBe('临时：b');
    expect(uniqueRuleName(config, '临时：a')).toBe('临时：a 3');
  });
});
