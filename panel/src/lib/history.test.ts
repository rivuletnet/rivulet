import { describe, expect, it } from 'vitest';
import type { HistoryChange, HistoryChanges, HistoryEntry, HistoryOverlay, Plan } from './api/schema.gen';
import {
  actorLabel,
  byActor,
  describeOps,
  describePlan,
  overlayTitle,
  versions,
  withAccount,
} from './history';

const empty: Plan = {
  components: [],
  affected: [],
  route_rules_changed: false,
  route_settings_changed: false,
  dns_rules_changed: false,
  dns_settings_changed: false,
};

const same: HistoryChanges = {
  items: [],
  rules_moved: false,
  route_rules_changed: false,
  route_settings_changed: false,
  dns_rules_changed: false,
  dns_settings_changed: false,
  subscriptions_changed: false,
  latency_test_changed: false,
  control_changed: false,
};

function entry(generation: number, extra: Partial<HistoryEntry> = {}): HistoryEntry {
  return { applied_at_ms: generation * 1000, changes: same, generation, actor: 'admin', ...extra };
}

const some = (
  kind: HistoryChange['kind'],
  change: HistoryChange['change'],
  ...names: string[]
): HistoryChange => ({
  kind,
  change,
  count: names.length,
  names,
  ...(kind === 'rule' ? { rules: names.map((name) => ({ name, count: 0 })) } : {}),
});
const rule = (change: HistoryChange['change'], ...names: string[]): Partial<HistoryEntry> => ({
  changes: { ...same, items: [some('rule', change, ...names)], route_rules_changed: true },
});
const overlay = (id: number, note: string): HistoryOverlay => ({ id, note, count: 0, ops: [] });

describe('describePlan', () => {
  it('lists component and policy changes', () => {
    expect(
      describePlan({
        ...empty,
        components: [{ kind: 'outbound', name: '香港 03', change: 'added' }],
        dns_settings_changed: true,
      }),
    ).toBe('新增出站 香港 03、修改 DNS 设置');
  });
  it('summarises patch operations', () => {
    expect(describeOps([{ op: 'set', section: 'rules' }])).toBe('替换规则');
    expect(describeOps([{ op: 'remove', section: 'nodes', name: 'x' }])).toBe('删除节点 x');
    expect(describeOps([{ op: 'remove_section', section: 'final' }])).toBe('删除默认出口');
    expect(describeOps([{ op: 'rename', section: 'nodes', name: 'x', to: 'y' }])).toBe('节点 x 改名为 y');
  });
});

describe('versions', () => {
  it('names what was done by its source, and notes invalidated modifications', () => {
    const direct = overlay(1, '临时直连');
    const port = overlay(3, '备用端口');
    const list = versions(
      [
        entry(1, { source: 'startup', actor: 'startup', ...rule('added', 'a') }),
        entry(2, { source: 'overlay_added', overlays: [direct] }),
        entry(3, { source: 'overlay_expired', actor: null, overlays: [] }),
        entry(4, {
          source: 'overlay_added',
          overlays: [port],
          applied_at_ms: new Date(2026, 2, 4, 15, 6, 7).getTime(),
        }),
        entry(5, {
          source: 'write',
          overlays: [],
          ...rule('added', 'b'),
          invalidated: [{ id: 3, reason: 'gone' }],
        }),
        entry(6, { source: 'rollback', restored: 4, ...rule('removed', 'b') }),
        entry(7, { source: 'rollback', restored: 99 }),
        entry(8, { source: 'startup_changed', actor: 'startup', ...rule('added', 'c') }),
      ],
      'admin',
    );
    expect(list.map((v) => [v.kind, v.what, v.who, v.detail])).toEqual([
      ['change', '启动时的配置', '启动', undefined],
      ['overlay', '临时修改：临时直连', '你', undefined],
      ['expiry', '临时修改到期：临时直连', '自动', undefined],
      ['overlay', '临时修改：备用端口', '你', undefined],
      ['change', '写进配置文件；1 条临时修改因此失效', '你', '改了 b 的规则'],
      ['rollback', '回到 2026/3/4 15:06:07 的配置', '你', '去掉 b 的规则'],
      ['rollback', '回到较早的一版', '你', undefined],
      ['change', '启动时发现配置改过', '启动', '改了 c 的规则'],
    ]);
  });

  it('leaves out restarts that found the configuration unchanged', () => {
    const list = versions(
      [
        entry(1, { source: 'startup', actor: 'startup' }),
        entry(2, { source: 'startup', actor: 'startup' }),
        entry(3, { source: 'startup_changed', actor: 'startup' }),
      ],
      'admin',
    );
    expect(list.map((v) => v.generation)).toEqual([1, 3]);
  });

  it('names what the changes do not itemize', () => {
    const list = versions(
      [
        entry(1, { source: 'startup', actor: 'startup' }),
        entry(2, { source: 'device', changed: ['device'] }),
        entry(3, { source: 'startup_changed', actor: 'startup', changed: ['base_dir'] }),
      ],
      'admin',
    );
    expect(list.map((v) => [v.what, v.detail])).toEqual([
      ['启动时的配置', undefined],
      ['本机设置', '本机设置变了'],
      ['启动时发现配置改过', '规则集目录变了'],
    ]);
  });

  it('counts what changed, and names one alone and the rules', () => {
    const detail = (changes: Partial<HistoryChanges>) =>
      versions([entry(1), entry(2, { source: 'apply', changes: { ...same, ...changes } })], 'admin')[1]
        ?.detail;
    const nodes = { ...some('node', 'added', 'n1', 'n2'), count: 320 };
    expect(
      detail({
        items: [nodes, some('group', 'added', 'g2'), some('rule_set', 'modified', 'cn')],
        route_settings_changed: true,
        final: 'g',
      }),
    ).toBe('新增 320 个节点、新增选择组 g2、修改规则集 cn、默认去向改为 g');
    expect(
      detail({
        items: [some('rule', 'enabled', 'b'), some('rule', 'disabled', 'a')],
        route_rules_changed: true,
      }),
    ).toBe('启用 b 的规则、停用 a 的规则');
    expect(detail({ rule_notes: [{ first: 1, last: 1 }] })).toBe('改了第 2 条规则的注释');
    expect(detail({ rule_notes: [{ first: 1, last: 3 }] })).toBe('改了第 2 至 4 条规则的小标题');
    expect(detail({ rule_notes: [{ first: 1, last: 3, below: true }] })).toBe(
      '改了第 2 至 4 条规则下面的注释',
    );
    expect(detail({ rules_moved: true, route_rules_changed: true })).toBe('规则顺序变了');
    expect(detail({ route_rules_changed: true })).toBe('修改路由规则');
    expect(detail({ subscriptions_changed: true })).toBe('修改订阅');
  });

  it('says which rule, how many nodes came, and which configuration came into use', () => {
    const site = { name: '临时：ycombinator.com', to: 'direct', count: 1 };
    const source = { ...some('subscription', 'added', '远山网络'), nodes: 6 };
    const list = versions(
      [
        entry(1),
        entry(2, {
          source: 'takeover',
          changes: {
            ...same,
            items: [source, { kind: 'rule', change: 'added', count: 1, names: [], rules: [site] }],
            route_rules_changed: true,
            subscriptions_changed: true,
          },
        }),
        entry(3, { source: 'profile_switch', profile: '小舟云', switched: true }),
      ],
      'admin',
    );
    expect(list.slice(1).map((v) => [v.what, v.detail])).toEqual([
      ['改成自定义', '加了「远山网络」的 6 个节点、ycombinator.com 改走 直连'],
      ['换成「小舟云」', undefined],
    ]);
  });

  it('marks undone modifications apart from added ones, for a grey dot', () => {
    const list = versions(
      [
        entry(1, { source: 'overlay_added', overlays: [overlay(3, '备用端口')] }),
        entry(2, { source: 'overlay_removed', overlays: [] }),
      ],
      'admin',
    );
    expect(list.map((v) => [v.kind, v.what])).toEqual([
      ['overlay', '临时修改：备用端口'],
      ['removal', '撤销临时修改：备用端口'],
    ]);
  });

  it('names the panel as the source of a change an account made over HTTP, with the account', () => {
    const list = versions(
      [
        entry(1, { source: 'startup', actor: 'startup' }),
        entry(2, { source: 'write', account: 'admin' }),
        entry(3, { source: 'apply', actor: 'agent' }),
      ],
      'admin',
    );
    expect(list.map((v) => [v.who, v.account])).toEqual([
      ['启动', undefined],
      ['面板', 'admin'],
      ['agent', undefined],
    ]);
    expect(list.map((v) => withAccount(v.who, v.account))).toEqual(['启动', '面板 · 账户：admin', 'agent']);
    expect(byActor(actorLabel('admin', 'admin', 'admin'), '添加')).toBe('面板添加');
  });

  it('describes single-rule operations', () => {
    expect(
      describeOps([
        { op: 'insert_rule', section: 'rules', before: 0, value: { name: '临时：a.example.com' } },
      ]),
    ).toBe('新增规则「临时：a.example.com」');
    // As the history tells it: the first operations without their values, and how many there are.
    const op = { op: 'insert_rule', section: 'rules', name: '开发' };
    expect(overlayTitle({ id: 1, count: 1, ops: [op] })).toBe('新增规则「开发」');
    expect(overlayTitle({ id: 1, count: 12, ops: [op, op, op] })).toBe(
      '新增规则「开发」、新增规则「开发」 等 12 项',
    );
    expect(describeOps([{ op: 'remove_rule', section: 'dns.rules', rule: 2 }])).toBe('删除 DNS 第 3 条规则');
    expect(describeOps([{ op: 'replace_rule', section: 'rules', rule: '开发' }])).toBe('修改规则「开发」');
  });

  it('spaces only after Latin names', () => {
    expect(byActor('agent', '添加')).toBe('agent 添加');
    expect(byActor('你', '添加')).toBe('你添加');
  });
});
