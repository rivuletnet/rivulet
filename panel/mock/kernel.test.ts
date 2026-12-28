import { describe, expect, it, vi } from 'vitest';
import type { Notice } from '../src/lib/api/schema.gen';
import { MockKernel, MockRpcError, accepts, formatJsonc, parseJsonc } from './kernel';

function kernel() {
  let t = new Date(2026, 10, 27, 15, 0, 0).getTime();
  let seed = 1;
  const k = new MockKernel({
    now: () => t,
    random: () => (seed = (seed * 16807) % 2147483647) / 2147483647,
  });
  const events: Notice[] = [];
  k.onEvent((e) => events.push(e));
  return { k, events, advance: (ms: number) => (t += ms) };
}

describe('mock kernel', () => {
  it('parses JSONC with comments and trailing commas', () => {
    expect(parseJsonc('[ // c\n { "a": 1, /* x */ },\n]')).toEqual([{ a: 1 }]);
    expect(() => parseJsonc('[ { "a": }')).toThrow(MockRpcError);
  });

  it('formats short values on one line', () => {
    expect(formatJsonc({ a: [1, 2], b: { c: 'd' } })).toBe('{ "a": [1, 2], "b": { "c": "d" } }');
  });

  it('answers the schema methods consistently', () => {
    const { k } = kernel();
    const info = k.handle('daemon.info', {}, null);
    const view = k.view();
    expect(view.generation).toBe(info.generation);
    expect(view.overlays.length).toBe(info.overlays?.count);
    const history = k.handle('config.history', {}, null);
    expect(history.at(-1)?.generation).toBe(info.generation);
    const flows = k.handle('flows.list', { limit: 5 }, null);
    expect(flows.flows).toHaveLength(5);
    expect(flows.total).toBeGreaterThan(5);
  });

  it('previews, writes and enforces the base generation', () => {
    const { k, events } = kernel();
    const patch = JSON.stringify([
      {
        op: 'upsert',
        section: 'nodes',
        name: '香港 03',
        value: { type: 'naive', name: '香港 03', server: 'hk-03.example.net' },
      },
    ]);
    const before = k.handle('config.plan', { patch: '[]', target: 'write', file: true }, null);
    const preview = k.handle('config.plan', { patch, target: 'write', file: true }, null);
    expect(preview.diff.components).toEqual([{ kind: 'outbound', name: '香港 03', change: 'added' }]);
    expect(preview.file).toContain('hk-03.example.net');
    expect(before.file).not.toContain('hk-03.example.net');
    const v = k.handle('config.write', { patch, base_generation: preview.base_generation }, 'admin');
    expect(v.generation).toBe(preview.base_generation + 1);
    expect(events.some((e) => e.kind === 'config_applied')).toBe(true);
    expect(() =>
      k.handle('config.write', { patch, base_generation: preview.base_generation }, 'admin'),
    ).toThrow(expect.objectContaining({ code: -32001 }));
  });

  it('renames a node with everything that refers to it', () => {
    const { k } = kernel();
    const before = k.view().file.text ?? '';
    const patch = JSON.stringify([{ op: 'rename', section: 'nodes', name: '美国 01', to: 'US' }]);
    k.handle('config.write', { patch }, 'admin');
    expect(k.view().file.text).toBe(before.replaceAll('"美国 01"', '"US"'));
  });

  it('adds, expires and removes temporary modifications', () => {
    const { k, events, advance } = kernel();
    const r = k.handle(
      'overlay.add',
      { patch: '[{ "op": "remove", "section": "nodes", "name": "美国 01" }]', expires_in_ms: 1000 },
      'admin',
    );
    expect(k.handle('overlay.list', {}, null).map((o) => o.id)).toContain(r.id);
    advance(2000);
    k.tick();
    expect(events.some((e) => e.kind === 'overlay_expired' && e.data.id === r.id)).toBe(true);
    const first = k.handle('overlay.list', {}, null)[0];
    if (!first) throw new Error('no overlay');
    k.handle('overlay.remove', { id: first.id }, 'admin');
    expect(events.some((e) => e.kind === 'overlay_removed')).toBe(true);
  });

  it('explains destinations and flows rule by rule', () => {
    const { k } = kernel();
    const r = k.handle('route.explain', { destination: 'chat.example.com:443' }, null) as {
      trace: { events: { result: string; name: string }[] };
      route: { outbound: string; chain: string[] };
    };
    expect(r.trace.events.at(-1)).toMatchObject({ result: 'matched', name: 'AI 服务' });
    expect(r.route.chain[0]).toBe('节点选择');
    const ads = k.handle('route.explain', { destination: 'ads.example.net:443' }, null) as { route: unknown };
    expect(ads.route).toBeNull();
  });

  it('samples traffic every second and serves it as history', () => {
    const { k, events, advance } = kernel();
    advance(1000);
    k.tick();
    const sample = events.find((e) => e.kind === 'traffic');
    if (sample?.kind !== 'traffic') throw new Error('no traffic event');
    expect(sample.generation).toBe(k.handle('daemon.info', {}, null).generation);
    const seconds = k.handle('traffic.history', { resolution: 'second' }, null);
    expect(seconds.points.at(-1)).toEqual(sample.data.point);
    expect(seconds.points).toHaveLength(60);
    const quarters = k.handle('traffic.history', { resolution: 'quarter_hour' }, null);
    expect(quarters.points).toHaveLength(192);
    expect(quarters.points.at(-1)?.partial).toBe(true);
    const flows = k.handle('flows.list', { limit: 500 }, null).flows;
    for (const f of sample.data.flows) {
      expect(flows.find((x) => x.id === f.id)?.downloaded_bytes).toBe(f.downloaded_bytes);
    }
    const stats = k.handle('stats.get', {}, null);
    expect(stats.outbounds?.some((o) => o.active_flows > 0)).toBe(true);
  });

  it('keeps a log of events and pages back through it', () => {
    const { k, events } = kernel();
    k.handle('selector.select', { group: '节点选择', member: '香港 01' }, 'admin');
    const selected = events.find((e) => e.kind === 'log' && e.data.message.includes('selects 香港 01'));
    expect(selected?.kind === 'log' && selected.data.event?.kind).toBe('selector_changed');
    const all = k.handle('logs.read', { limit: 1000 }, null);
    // The seeds: lines with events, one without, a run of the same error, and yesterday's start.
    expect(all.entries.some((e) => !e.event)).toBe(true);
    expect(
      all.entries.filter((e) => e.event?.kind === 'component_error' && e.level === 'error').length,
    ).toBeGreaterThan(1);
    expect(all.entries[0]?.event?.kind).toBe('lifecycle');
    expect(all.level).toBe('debug');
    const oldest = all.entries[0];
    if (!oldest) throw new Error('no log');
    expect(k.handle('logs.read', { before_seq: oldest.seq, limit: 10 }, null).entries).toHaveLength(0);
    const warnings = k.handle('logs.read', { level: 'warn', limit: 1000 }, null).entries;
    expect(warnings.every((e) => e.level === 'warn' || e.level === 'error')).toBe(true);
  });

  it('stops an explanation at a rule that needs addresses, unless asked to resolve', () => {
    const { k } = kernel();
    const stopped = k.handle('route.explain', { destination: 'www.example.com:443' }, null) as {
      pending: string;
      route: unknown;
    };
    expect(stopped).toMatchObject({ pending: 'resolve', route: null });
    const resolved = k.handle(
      'route.explain',
      { destination: 'www.example.com:443', resolve: true },
      null,
    ) as {
      pending: unknown;
      resolution: { name: string };
      route: { outbound: string };
    };
    expect(resolved.pending).toBeNull();
    expect(resolved.resolution.name).toBe('www.example.com');
    expect(resolved.route.outbound).toBe('东京 01');
  });

  it('sends traffic and log events only to subscribers that name them', () => {
    const log: Notice = {
      kind: 'log',
      generation: 1,
      data: { seq: 1, time_ms: 0, level: 'info', message: 'x' },
    };
    expect(accepts([], log)).toBe(false);
    expect(accepts(['log'], log)).toBe(true);
    expect(accepts(['log_warn'], log)).toBe(false);
    expect(accepts(['log_debug'], log)).toBe(true);
    const problem: Notice = {
      kind: 'routing_problem',
      generation: 1,
      data: { kind: 'flow_limit', limit: 1024 },
    };
    expect(accepts([], problem)).toBe(true);
    expect(accepts(['traffic'], problem)).toBe(false);
    const total: Notice = {
      kind: 'traffic_total',
      generation: 1,
      data: { time_ms: 0, interval_ms: 1000, uploaded_bytes: 0, downloaded_bytes: 0 },
    };
    expect(accepts([], total)).toBe(false);
    expect(accepts(['traffic'], total)).toBe(false);
    expect(accepts(['traffic_total'], total)).toBe(true);
  });

  it('announces each mode change once', () => {
    const { k, events } = kernel();
    k.handle('mode.set', { mode: 'global' }, 'admin');
    k.handle('mode.set', { mode: 'global' }, 'admin');
    expect(events.filter((e) => e.kind === 'mode_changed').map((e) => e.data)).toEqual([
      { mode: 'global', previous: 'rule', actor: 'admin' },
    ]);
  });

  it('previews and writes comments at file positions and rolls back the exact version', () => {
    const { k } = kernel();
    const before = k.view();
    const rules = (before.file.config as { rules: Record<string, unknown>[] }).rules;
    const at = rules.findIndex((r) => r.name === 'AI 服务');
    const patch = JSON.stringify([
      { op: 'set_rule_block', section: 'rules', first: at, above: '项目组' },
      { op: 'replace_rule', section: 'rules', rule: at, value: rules[at], comment: '第一行\n第二行' },
    ]);
    const plan = k.handle('config.plan', { patch, target: 'write', file: true }, 'admin');
    expect(plan.file).toContain('// 项目组');
    expect(k.view().file.text).toBe(before.file.text);
    const result = k.handle('config.write', { patch, base_generation: plan.base_generation }, 'admin');
    expect(k.view().file.text).toBe(plan.file);
    expect(k.view().rule_blocks).toContainEqual(expect.objectContaining({ first: at + 1, above: '项目组' }));
    expect(k.view().rule_comments).toContainEqual(
      expect.objectContaining({ index: at + 1, beside: '第一行\n第二行' }),
    );
    expect(() =>
      k.handle(
        'config.rollback',
        { generation: before.generation, base_generation: before.generation },
        'admin',
      ),
    ).toThrow(MockRpcError);
    k.handle(
      'config.rollback',
      { generation: before.generation, base_generation: result.generation },
      'admin',
    );
    expect(k.view().file).toEqual(before.file);
    expect(k.view().overlays).toEqual(before.overlays);
    expect(k.handle('route.hits', {}, null).rules.some((r) => r.hits > 0)).toBe(true);
  });

  it('inserts, replaces and removes single rules by name or position', () => {
    const { k } = kernel();
    const patch = JSON.stringify([
      {
        op: 'insert_rule',
        section: 'rules',
        before: 0,
        value: { name: '临时', domain: ['a.example.com'], to: 'direct' },
      },
      {
        op: 'replace_rule',
        section: 'rules',
        rule: '开发',
        value: { name: '开发', domain: ['git.example.com'], to: 'direct' },
      },
      { op: 'remove_rule', section: 'rules', rule: 1 },
    ]);
    const preview = k.handle('config.plan', { patch, target: 'write', file: true }, null);
    expect(preview.diff.route_rules_changed).toBe(true);
    expect(preview.file).toContain('"临时"');
    const twice = JSON.stringify([
      { op: 'insert_rule', section: 'rules', value: { name: '开发', outbound: 'direct' } },
    ]);
    expect(() => k.handle('config.plan', { patch: twice, target: 'write' }, null)).toThrow(MockRpcError);
  });

  it('keeps closed and rejected flows, records history sources and the file text', () => {
    const { k } = kernel();
    const closed = k.handle('flows.list', { scope: 'closed', limit: 500 }, null).flows;
    expect(closed.length).toBeGreaterThan(0);
    expect(closed[0]).toMatchObject({ state: 'closed', end: { reason: expect.any(String) } });
    const rejected = k.handle('flows.list', { scope: 'rejected', limit: 500 }, null).flows;
    expect(rejected[0]?.rejection?.method).toBe('drop');
    const active = k.handle('flows.list', { limit: 1 }, null).flows[0];
    expect(active?.started_ms).toBeGreaterThan(0);
    expect(k.handle('config.history', {}, null)[0]?.source).toBe('startup');
    expect(k.view().file.text).toContain('"nodes"');
  });

  it('writes a complete text as given', () => {
    const { k } = kernel();
    const text = `// mine\n${k.view().file.text ?? ''}`;
    k.handle('config.write', { config: text }, 'admin');
    expect(k.view().file.text).toBe(text);
    expect(() => k.handle('config.write', {}, 'admin')).toThrow(MockRpcError);
    const next = `// again\n${text}`;
    expect(k.handle('config.plan', { config: next, target: 'write', file: true }, 'admin').file).toBe(next);
    expect(() => k.handle('config.plan', { config: next, target: 'overlay' }, 'admin')).toThrow(MockRpcError);
  });

  it('changes the kept log level and returns to the default', () => {
    const { k } = kernel();
    expect(k.handle('logs.set_level', { level: 'info' }, 'admin')).toEqual({
      previous: 'debug',
      level: 'info',
      default: 'debug',
    });
    expect(k.handle('logs.read', {}, null).level).toBe('info');
    expect(k.handle('logs.set_level', {}, 'admin').level).toBe('debug');
  });

  it('reports a Tailscale endpoint that needs login until it is approved', () => {
    const { k, events, advance } = kernel();
    const [waiting] = k.handle('tailscale.status', {}, null);
    expect(waiting).toMatchObject({
      name: 'ts',
      state: 'needs_login',
      login_url: expect.stringMatching(/^https:/),
    });
    k.handle('tailscale.login', { name: 'ts' }, 'admin');
    advance(2000);
    k.tick();
    // Registered, then waiting for the tailnet's admin.
    expect(k.handle('tailscale.status', {}, null)[0]?.state).toBe('needs_approval');
    advance(5000);
    k.tick();
    const running = events.findLast((e) => e.kind === 'tailscale_status');
    if (running?.kind !== 'tailscale_status') throw new Error('no status event');
    expect(running.data.state).toBe('running');
    expect(running.data.node?.addresses[0]).toBe('100.64.0.1');
    expect(running.data.peers?.length).toBeGreaterThan(5);
    expect(() => k.handle('tailscale.login', { name: 'nope' }, 'admin')).toThrow(MockRpcError);
  });

  it('tests latency one outbound at a time, with failures, expanding selectors', async () => {
    vi.useFakeTimers();
    try {
      const { k, events } = kernel();
      const pending = k.handle('outbounds.test', { outbounds: ['UDP 节点'] }, 'admin') as unknown as Promise<
        { outbound: string; latency_ms?: number | null }[]
      >;
      await vi.advanceTimersByTimeAsync(10_000);
      const results = await pending;
      expect(results.map((r) => r.outbound).sort()).toEqual(['direct', '东京 02', '香港 02'].sort());
      const tested = events.filter((e) => e.kind === 'latency_tested');
      expect(tested).toHaveLength(3);
      // The first to finish is the fastest.
      if (tested[0]?.kind !== 'latency_tested') throw new Error('no event');
      expect(tested[0].data.outbound).toBe('direct');
      const second = k.handle('outbounds.test', { outbounds: ['香港 01'] }, 'admin') as unknown as Promise<
        { error?: { kind: string } | null }[]
      >;
      await vi.advanceTimersByTimeAsync(5000);
      const failing = await second;
      expect(failing[0]?.error?.kind).toBe('tls');
      expect(k.handle('state.get', {}, null).latency?.['香港 01']?.error?.kind).toBe('tls');
    } finally {
      vi.useRealTimers();
    }
  });

  it('lists rule sets and updates them, one failing', () => {
    const { k, events } = kernel();
    const sets = k.handle('rule_set.list', {}, null);
    expect(sets.map((s) => [s.name, s.type])).toEqual([
      ['ads', 'local'],
      ['geosite-cn', 'remote'],
      ['apple-cn', 'remote'],
    ]);
    const updated = k.handle('rule_set.update', {}, 'admin');
    expect(updated.find((s) => s.name === 'geosite-cn')?.result).toBe('not_modified');
    expect(events.some((e) => e.kind === 'rule_set_updated' && e.data === 'geosite-cn')).toBe(true);
    const failed = events.find((e) => e.kind === 'rule_set_failed');
    expect(failed?.kind === 'rule_set_failed' && [failed.data.name, failed.data.category]).toEqual([
      'apple-cn',
      'status',
    ]);
    expect(() => k.handle('rule_set.update', { names: ['nope'] }, 'admin')).toThrow(MockRpcError);
  });

  it('names flows by request, FakeIP, reverse lookup and sniffing', () => {
    const { k, events, advance } = kernel();
    const sources = new Set(
      k.handle('flows.list', { limit: 500 }, null).flows.map((f) => f.domain_source ?? 'none'),
    );
    expect([...sources].sort()).toEqual(['fakeip', 'none', 'request', 'reverse'].sort());
    const reverse = k
      .handle('flows.list', { limit: 500 }, null)
      .flows.find((f) => f.domain_source === 'reverse');
    expect(reverse?.destination).toMatch(/^[\d.]+:443$/);
    expect(reverse?.route.selectors).toBeDefined();
    // A sniffed name shows up in the next traffic sample.
    advance(1000);
    k.tick();
    const sample = events.find((e) => e.kind === 'traffic');
    if (sample?.kind !== 'traffic') throw new Error('no traffic');
    expect(
      sample.data.flows.some((f) => f.domain_source === 'sniff' && f.domain === 'login.example.com'),
    ).toBe(true);
  });

  it('switches selectors and closes flows on the old member', () => {
    const { k, events } = kernel();
    k.handle('selector.select', { group: '节点选择', member: '香港 01' }, 'admin');
    expect(k.handle('state.get', {}, null).selectors['节点选择']).toBe('香港 01');
    expect(events.some((e) => e.kind === 'flow_closed' && e.data.reason === 'selector_changed')).toBe(true);
    // Keeping the old flows on request.
    const before = k.handle('flows.list', { limit: 500 }, null).total;
    k.handle(
      'selector.select',
      { group: '节点选择', member: '东京 01', connection_policy: 'preserve' },
      'admin',
    );
    expect(k.handle('flows.list', { limit: 500 }, null).total).toBe(before);
    expect(() => k.handle('selector.select', { group: '节点选择', member: 'nope' }, 'admin')).toThrow(
      MockRpcError,
    );
  });

  it('sets capture switches and reports drift', () => {
    const { k, events } = kernel();
    expect(k.handle('capture.get', {}, null).desired).toMatchObject({ system_proxy: false, tun: true });
    const s = k.handle('capture.set', { system_proxy: true }, 'admin');
    expect(s.desired).toMatchObject({ system_proxy: true, tun: true });
    expect(s.actual).toMatchObject({ system_proxy: true, tun: true });
    expect(events.some((e) => e.kind === 'capture_changed')).toBe(true);
    const drift = new MockKernel({ capture: 'drift' }).handle('capture.get', {}, null);
    expect(drift.actual.system_proxy).toBe(false);
    expect(drift.system_proxy?.owned).toBe(false);
  });

  it('runs automatic groups and refuses to select in them', () => {
    const { k } = kernel();
    const groups = k.handle('state.get', {}, null).groups ?? {};
    const auto = groups['自动选择'];
    expect(auto?.manual).toBe(false);
    expect(auto?.members).toContain(auto?.tcp);
    expect(auto?.last_probe_ms).toBeTypeOf('number');
    expect(groups.airport?.manual).toBe(true);
    expect(() => k.handle('selector.select', { group: '自动选择', member: '香港 01' }, 'admin')).toThrow(
      MockRpcError,
    );
  });

  it('lists, updates and previews subscriptions', () => {
    const { k, events, advance } = kernel();
    const [sub] = k.handle('subscription.list', {}, null);
    expect(sub?.name).toBe('airport');
    advance(60_000);
    const updated = k.handle('subscription.update', { name: 'airport' }, 'admin');
    expect(updated.updated_ms).toBeGreaterThan(sub?.updated_ms ?? 0);
    expect(events.some((e) => e.kind === 'subscription_updated')).toBe(true);
    const preview = k.handle(
      'subscription.preview',
      { name: 'airport', process: [{ exclude: '剩余|过期' }, { dedupe: true }] },
      null,
    );
    expect(preview.process).toHaveLength(2);
    expect(() => k.handle('subscription.update', { name: 'nope' }, 'admin')).toThrow(MockRpcError);
  });

  it('reports and hands over a managed configuration', () => {
    expect(kernel().k.handle('managed.status', {}, null)).toBeNull();
    const k = new MockKernel({ managed: true });
    expect(k.handle('managed.status', {}, null)?.failure).toBeTruthy();
    expect(k.handle('managed.update', {}, 'admin').failure).toBeNull();
    const generation = k.handle('daemon.info', {}, null).generation;
    expect(() =>
      k.handle('config.takeover', { base_generation: generation - 1, actor: null }, 'admin'),
    ).toThrow(MockRpcError);
    expect(() => k.handle('config.hand_back', {}, 'admin')).toThrow(MockRpcError);
    k.handle('config.takeover', { base_generation: generation, actor: null }, 'admin');
    expect(k.handle('managed.status', {}, null)).toBeNull();
    k.handle('config.hand_back', {}, 'admin');
    expect(k.handle('managed.status', {}, null)).not.toBeNull();
  });

  it('keeps the control section and checks the generation of device settings', () => {
    const { k } = kernel();
    const d = k.handle('device.get', {}, null);
    const settings = d.settings as Record<string, unknown>;
    expect(() =>
      k.handle(
        'device.set',
        { base_generation: d.generation, changes: { control: { accounts: [] } } },
        'admin',
      ),
    ).toThrow(MockRpcError);
    const r = k.handle(
      'device.set',
      { base_generation: d.generation, changes: { proxy: { port: 7891 } } },
      'admin',
    );
    expect(r.generation).toBeGreaterThan(d.generation);
    expect((k.handle('device.get', {}, null).settings as Record<string, unknown>).control).toEqual(
      settings.control,
    );
    expect(() =>
      k.handle('device.set', { base_generation: d.generation, changes: { proxy: { port: 7892 } } }, 'admin'),
    ).toThrow(MockRpcError);
  });
});
