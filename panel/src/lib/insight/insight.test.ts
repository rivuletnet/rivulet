import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import type { Diagnosis, Flow, InsightProblem, InsightSiteDetail } from '../api/schema.gen';
import { columnsFor } from './columns';
import { verdict } from './diagnosis';
import { facts } from './facts';
import { joined } from './fallbacks';
import { above, paramOf, placeOf, type Place } from './place';
import { comparable, pool, Standing, type Question } from './pool';
import {
  byDay,
  headline,
  layoutOf,
  marksOf,
  NAME_LINE,
  placeNames,
  problemFacts,
  title,
  whenFull,
  type Names,
  Troubles,
} from './problems';
import {
  endedRow,
  failureOf,
  moved,
  REFUSED,
  rowOf,
  slowWords,
  statusWords,
  disconnect,
  timesOf,
  type Naming,
  type Row,
} from './rows';
import { betterWay, going, liveOf, rerouted, statusOf, withTest } from './subjects';

const naming: Naming = {
  role: (o) => (o === 'direct' ? 'direct' : o === 'block' ? 'block' : 'node'),
  outbound: (o) => (o === 'direct' ? '直连' : o),
};
const NOW = new Date(2026, 11, 24, 12, 0, 0).getTime();
const MINUTE = 60_000;

let next = 1;
const flow = (over: Partial<Flow> = {}): Flow => ({
  id: next++,
  destination: 'github.com:443',
  domain: 'github.com',
  generation: 1,
  inbound: 'tun-in',
  network: 'tcp',
  source: '198.18.0.1:5000',
  route: { outbound: '东京 01', reason: 'final' },
  state: 'established',
  started_ms: NOW - MINUTE,
  target: { kind: 'domain', key: 'github.com', site: { key: 'github.com', name: 'GitHub' } },
  ...over,
});
const row = (over: Partial<Flow> = {}) => {
  const f = flow(over);
  return rowOf(f, `f${f.id}`, naming);
};
const failed: Partial<Flow> = {
  state: 'closed',
  ended_ms: NOW - 30_000,
  end: { reason: 'error', code: 'outbound.timeout' },
  timing: { failed_stage: 'connect' },
};

describe('rows', () => {
  it('calls a site by its name, else by its domain', () => {
    expect(row().site).toMatchObject({ key: 'github.com', title: 'GitHub' });
    const unnamed = row({ target: { kind: 'domain', key: 'qq.com', site: { key: 'qq.com' } } });
    expect(unnamed.site.title).toBe('qq.com');
  });

  it('puts what was refused under one way out, whatever refused it', () => {
    const refused = row({
      state: 'rejected',
      ended_ms: NOW,
      route: { outbound: '', reason: 'rule 3 (广告)' },
      rejection: { cause: 'rule', method: 'drop', reason: 'rule 3 (广告)' },
    });
    expect(refused).toMatchObject({ status: 'rejected', exit: { key: REFUSED, title: '拦截' } });
    expect(refused.rule.title).toBe('广告');
    expect(row({ route: { outbound: 'block', reason: 'final' } }).exit.title).toBe('拦截');
  });

  it('does not call QUIC given up for TCP a refusal', () => {
    const refused = (code: 'route.quic_unreachable' | 'route.no_route', outbound: string) =>
      row({
        state: 'rejected',
        ended_ms: NOW,
        route: { outbound, reason: 'QUIC is unreachable through this path' },
        rejection: { cause: 'observation', code, method: 'default', reason: 'QUIC is unreachable' },
      });
    const fell = refused('route.quic_unreachable', '东京 01');
    expect(fell).toMatchObject({
      status: 'ended',
      fellBack: true,
      exit: { key: '东京 01', title: '东京 01' },
    });
    expect(fell.rule.title).toBe('—');
    expect(statusWords(fell)).toBe('改走 TCP');
    expect(refused('route.no_route', '')).toMatchObject({
      status: 'rejected',
      fellBack: false,
      exit: { key: REFUSED },
    });
  });

  it('counts only what the far side did as a failure', () => {
    expect(row(failed).status).toBe('failed');
    const reset = {
      code: 'flow.relay_failed',
      params: { peer: 'remote', side: 'download', io_kind: 'connection reset' },
    } as const;
    expect(disconnect(row({ end: { reason: 'error', error: 'raw', ...reset } }))).toBe(
      '远端 · 下载 · 连接被重置',
    );
    expect(disconnect(row({ detail: { dropped: 'raw', dropped_reason: reset } }))).toBe(
      '远端 · 下载 · 连接被重置',
    );
    expect(failureOf({ reason: 'error', error: 'app download: connection reset' })).toBeNull();
    expect(failureOf({ reason: 'error', error: 'remote: connection reset' })).toBe('被重置');
    expect(failureOf({ reason: 'completed' })).toBeNull();
  });

  it('learns a name from the first data and keeps its place in the list', () => {
    const before = row({ domain: null, destination: '203.0.113.7:443', target: null });
    const after = moved(
      before,
      {
        id: before.id,
        domain: 'github.com',
        target: { kind: 'domain', key: 'github.com', site: { key: 'github.com', name: 'GitHub' } },
        download_rate: 10,
        upload_rate: 1,
        downloaded_bytes: 10,
        uploaded_bytes: 1,
      },
      naming,
    );
    expect(after).toMatchObject({ key: before.key, host: 'github.com', down: 10, site: { title: 'GitHub' } });
    expect(before.host).toBe('203.0.113.7');
  });

  it('keeps what was known when the end does not repeat it', () => {
    const open = row();
    const end = endedRow(
      open,
      { id: open.id, reason: 'completed', route: open.flow.route, downloaded_bytes: 5, uploaded_bytes: 6 },
      NOW,
      naming,
    );
    expect(end).toMatchObject({ kind: 'ended', ended: NOW, downloaded: 5, site: { title: 'GitHub' } });
  });
});

describe('the list', () => {
  const question = (over: Partial<Question>): Question => ({
    rows: [],
    end: NOW,
    period: 5,
    filters: [],
    search: '',
    show: 'all',
    axis: 'site',
    order: 'recent',
    network: null,
    ...over,
  });
  const google = (over: Partial<Flow> = {}) =>
    row({
      domain: 'www.google.com',
      target: { kind: 'domain', key: 'google.com', site: { key: 'google.com' } },
      ...over,
    });

  it('marks a name exactly when one of its failures is red', () => {
    const at = (host: string, over: Partial<Flow> = {}) =>
      row({
        ...failed,
        network_id: 'home',
        domain: host,
        target: { kind: 'domain', key: host, site: { key: host } },
        origin: { kind: 'app', key: host, name: `App of ${host}` },
        ...over,
      });
    const osaka = { route: { outbound: '大阪 01', reason: 'final' } };
    const rows = [
      at('github.com'),
      at('qq.com', osaka),
      at('discord.com', osaka),
      at('discord.com', { ...osaka, state: 'established', ended_ms: null, end: null, timing: null }),
      at('a.example', { ...osaka, network_id: 'office' }),
      at('ads.example', { end: { reason: 'error', code: 'dns.blocked' }, timing: null }),
    ];
    const listed: Partial<InsightProblem>[] = [
      { kind: 'slow' },
      { kind: 'failing' },
      { kind: 'failing', object: { kind: 'site', name: 'discord.com' } },
      { object: { kind: 'network', name: 'office' }, network_id: 'office' },
      { kind: 'failing', ended_ms: NOW },
    ];
    for (const one of [[], ...listed.map((l) => [l]), listed]) {
      const troubles = new Troubles(one.map((l) => problem(l)));
      const red = rows.filter((r) => troubles.of(r) !== null);
      expect(red.length > 0).toBe(one.some((l) => l.ended_ms == null));
      for (const axis of ['source', 'site', 'exit'] as const) {
        const got = pool(question({ rows, troubles, axis, show: 'failed' }));
        expect(got.troubled).toBe(red.length > 0);
        for (const { point, trouble } of got.groups)
          expect([point.key, trouble !== null]).toEqual([
            point.key,
            red.some((r) => r[axis].key === point.key),
          ]);
      }
    }
  });

  it('leaves out what ended before the period or was on another network', () => {
    const old = row({ state: 'closed', started_ms: NOW - 20 * MINUTE, ended_ms: NOW - 6 * MINUTE });
    const long = row({ started_ms: NOW - 20 * MINUTE });
    const office = row({ network_id: 'office' });
    const rows = [old, long, office];
    expect(pool(question({ rows })).visible).toEqual([office, long]);
    expect(pool(question({ rows, network: 'home' })).visible).toEqual([long]);
  });

  it('keeps the other sites on offer when one is chosen, and counts what shows', () => {
    const rows = [row(), row(failed), google()];
    const site = row().site;
    const p = pool(question({ rows, filters: [site] }));
    expect(p.groups.map((g) => [g.point.title, g.count, g.troubled.hosts.length])).toEqual([
      ['GitHub', 2, 1],
      ['google.com', 1, 0],
    ]);
    expect(p.totals).toEqual({ all: 2, active: 1, failed: 1, rejected: 0 });
    expect(pool(question({ rows, filters: [site], axis: 'exit' })).groups).toHaveLength(1);
  });

  it('moves rows sorted by rate only now and then, and never while held', () => {
    const a = row({ download_rate: 10 });
    const b = row({ download_rate: 5 });
    const standing = new Standing();
    const order = (speeds: number[], at: number, held = false) =>
      standing.order([a, b], (r) => speeds[r === a ? 0 : 1] ?? 0, 'x', at, held).map((r) => r.id);
    expect(order([10, 5], 0)).toEqual([a.id, b.id]);
    expect(order([1, 5], 1000)).toEqual([a.id, b.id]);
    expect(order([1, 5], 5000, true)).toEqual([a.id, b.id]);
    expect(order([1, 5], 5000)).toEqual([b.id, a.id]);
  });

  it('compares only with one to the same place on the same network that was answered', () => {
    const answered = { network_id: 'home', timing: { first_download_ms: 40 } };
    const mine = row({ ...failed, network_id: 'home' });
    const same = row(answered);
    const rows = [mine, row({ ...answered, network_id: 'office' }), row({ network_id: 'home' }), same];
    expect(comparable(rows, mine)).toBe(same);
  });

  it('drops columns before the target gets too narrow', () => {
    for (const width of [420, 620, 860, 1400]) {
      const fields = columnsFor(width, 'all', 'recent', true, false);
      expect(fields.reduce((n, f) => n + f.width + 10, 18)).toBe(width);
      expect(fields.find((f) => f.id === 'target')?.width).toBeGreaterThanOrEqual(128);
    }
    const ids = (...of: Parameters<typeof columnsFor>) => columnsFor(...of).map((f) => f.id);
    expect(ids(420, 'all', 'recent', true, false)).toEqual(expect.arrayContaining(['down', 'up']));
    expect(ids(860, 'failed', 'recent', true, false)).not.toContain('down');
    // The app stands before the target with room for its name, or not at all.
    const base = ['state', 'target', 'protocol', 'exit', 'down', 'up', 'latency', 'time'];
    expect(ids(842, 'all', 'recent', true, false)).toEqual(['state', 'source', ...base.slice(1)]);
    expect(ids(780, 'all', 'recent', true, false)).toEqual(base);
    expect(ids(842, 'all', 'recent', false, false)).not.toContain('source');
  });
});

const names: Names = { network: (id) => (id === 'home' ? '家里' : null), outbound: naming.outbound };
const problem = (over: Partial<InsightProblem> = {}): InsightProblem => ({
  id: 1,
  kind: 'slow',
  level: 'tells_why',
  object: { kind: 'node', name: '东京 01' },
  started_ms: NOW - 38 * MINUTE,
  last_ms: NOW,
  network_id: 'home',
  sites_total: 0,
  downloaded_bytes: 0,
  uploaded_bytes: 0,
  ...over,
});

describe('problems', () => {
  it('says what happened and where it lies', () => {
    expect(title(problem(), names)).toBe('东京 01 变慢');
    expect(headline(problem({ slow_in: 'node' }), names)).toBe('慢在 东京 01');
    const home = problem({ object: { kind: 'network', name: 'home' }, slow_in: 'router' });
    expect(title(home, names)).toBe('家里 变慢');
    expect(headline(home, names)).toBe('慢在路由器');
  });

  it('says when, with the day unless it is today', () => {
    expect(whenFull(problem(), NOW)).toBe('11:22 起');
    const at = NOW - 14 * 60 * MINUTE;
    const past = problem({ started_ms: at, last_ms: at + 42 * MINUTE, ended_ms: at + 42 * MINUTE });
    expect(whenFull(past, NOW)).toBe('昨天 22:00 · 42 分钟');
    expect(byDay([past, problem()], NOW).map((d) => d.title)).toEqual(['现在', '昨天']);
  });

  it('names the sites that had the same cause', () => {
    const p = problem({
      parts: [
        { kind: 'slow', object: { kind: 'site', name: 'youtube.com' }, site_name: 'YouTube', started_ms: 0 },
        { kind: 'slow', object: { kind: 'site', name: 'qq.com' }, started_ms: 0 },
      ],
    });
    expect(problemFacts(p, names).at(-1)).toMatchObject({ label: '同一个原因', value: 'YouTube、qq.com' });
  });

  it('counts the sites that were affected, not those that were in use', () => {
    const network = { kind: 'network', name: 'cell' } as const;
    const at = (over: Partial<InsightProblem>) =>
      problemFacts(problem({ kind: 'dns_failing', object: network, sites_total: 30, ...over }), {
        ...names,
        network: () => '蜂窝',
      });
    expect(at({})).toEqual([]);
    expect(at({ sites_affected: 0 })).toEqual([]);
    expect(at({ sites_affected: 2 })).toMatchObject([{ label: '影响的网站', value: '2 个' }]);
  });

  it('says what took the place of a problem, or nothing', () => {
    const over = { end: 'superseded', ended_ms: NOW } as const;
    const by = { kind: 'dns_failing', object: { kind: 'network', name: 'home' }, started_ms: 0 } as const;
    const ends = (p: Partial<InsightProblem>) =>
      problemFacts(problem(p), names).find((f) => f.label === '结束')?.value;
    expect(ends({ ...over, superseded_by: by })).toBe('被「家里的 DNS 不回应」取代');
    expect(ends(over)).toBeUndefined();
    expect(ends({ ...over, end: 'no_samples' })).toBe('之后没有数据');
  });

  it('puts no space between a Chinese name and 的', () => {
    const dns = (name: string) =>
      title(problem({ kind: 'dns_failing', object: { kind: 'network', name } }), {
        ...names,
        network: (id) => id,
      });
    expect(dns('蜂窝')).toBe('蜂窝的 DNS 不回应');
    expect(dns('Home')).toBe('Home 的 DNS 不回应');
  });

  it('marks only what running problems touch', () => {
    const response = { enough: true, samples: 1 };
    const site = (key: string, condition: 'slow' | 'fine') => ({
      site: { key },
      condition,
      failed: 0,
      flows: 1,
      response,
    });
    const marks = new Troubles([
      problem({ sites: [site('github.com', 'slow'), site('qq.com', 'fine')] }),
      problem({ object: { kind: 'node', name: '香港 01' }, ended_ms: NOW }),
    ]);
    const at = (axis: 'exit' | 'site', key: string) => marks.at({ axis, key })?.condition;
    expect([at('exit', '东京 01'), at('site', 'github.com')]).toEqual(['slow', 'slow']);
    expect([at('exit', '香港 01'), at('site', 'qq.com')]).toEqual([undefined, undefined]);
  });

  it('writes names above the bars without one over another', () => {
    const bars = Array.from({ length: 24 }, (_, i) => ({
      start_ms: NOW - (24 - i) * 60 * MINUTE,
      duration_ms: 60 * MINUTE,
      downloaded_bytes: 10 + i,
      uploaded_bytes: 1,
    }));
    const marks = marksOf(
      [problem(), problem({ id: 2, started_ms: NOW - 90 * MINUTE, last_ms: NOW, ended_ms: NOW })],
      bars,
      NOW,
    );
    expect(marks.map((m) => [m.from, m.to])).toEqual([
      [23, 23],
      [22, 23],
    ]);
    const plot = layoutOf(bars, 480, 200);
    const tops = plot.downs.map((d) => plot.zero - d);
    const placed = placeNames(
      marks,
      new Map([
        [1, 80],
        [2, 80],
      ]),
      tops.map((t) => t + 60),
      plot.step,
      480,
    );
    const [a, b] = [placed.get(1), placed.get(2)];
    expect(a && b && Math.abs(a.y - b.y)).toBe(NAME_LINE);
    expect(a && a.x + a.width).toBeLessThanOrEqual(480);
  });
});

describe('an app, a site or an outbound', () => {
  const time = (now_ms: number) => ({ enough: true, samples: 9, now_ms });
  const way = (outbound: string, now: number, current = false) => ({
    outbound,
    current,
    condition: current ? ('slow' as const) : ('fine' as const),
    failed: 0,
    flows: 10,
    downloaded_bytes: 0,
    uploaded_bytes: 0,
    response: time(now),
  });
  const detail: InsightSiteDetail = {
    at_ms: NOW,
    since_ms: 0,
    until_ms: NOW,
    domains: [],
    test_url: 'https://github.com/',
    outbounds: [way('东京 01', 505, true), way('香港 01', 240), way('香港 02', 200), way('direct', 20)],
    usage: { ...way('东京 01', 505, true), site: { key: 'github.com', name: 'GitHub' } },
  };

  const reset = (host: string, over: Partial<Flow> = {}) =>
    row({ ...failed, domain: host, timing: { failed_stage: 'confirm' }, ...over });
  const through = (host: string, over: Partial<Flow> = {}) =>
    row({ state: 'closed', ended_ms: NOW, domain: host, downloaded_bytes: 900, ...over });

  it('counts the hosts in trouble, not how often each was tried', () => {
    const beacon = joined(
      Array.from({ length: 13 }, (_, id) => reset('collector.github.com', { id, started_ms: NOW - id })),
    );
    expect(beacon).toHaveLength(1);
    const site = beacon[0]?.site ?? row().site;
    const live = liveOf([...beacon, through('github.com')], site, NOW, 5, null);
    expect(live.troubled).toEqual({
      hosts: [{ host: 'collector.github.com', attempts: 13, stage: '到网站', broken: false }],
      fails: false,
    });
    expect(statusOf({ kind: 'site', detail }, live, () => null, names, NOW)).toMatchObject({
      text: '1 个域名没连上',
      tone: 'note',
    });
    // Not the site a person opens, though something else of it works.
    expect(
      liveOf([reset('www.github.com'), through('x.github.com')], site, NOW, 5, null).troubled.fails,
    ).toBe(true);
  });

  it('takes a host that works again for well, and one alone for nothing of an outbound', () => {
    const early = { started_ms: NOW - 2 * MINUTE };
    const again = [reset('a.com', early), reset('a.com', early), through('a.com'), reset('a.com')];
    const { exit } = row();
    expect(liveOf(again, exit, NOW, 5, null).troubled.hosts).toEqual([]);
    expect(liveOf([reset('a.com')], exit, NOW, 5, null).troubled.fails).toBe(false);
    expect(liveOf([reset('a.com'), reset('b.com')], exit, NOW, 5, null).troubled.fails).toBe(true);
  });

  it('takes a name the DNS server blocks for no failure', () => {
    const blocked = reset('ads.example.com', { end: { reason: 'error', code: 'dns.blocked' }, timing: null });
    expect(blocked.status).toBe('rejected');
    const live = liveOf([blocked], blocked.site, NOW, 5, null);
    expect(live).toMatchObject({ blocked: 1, troubled: { hosts: [], fails: false } });
  });

  it('suggests the quickest node that can carry the site, never going direct', () => {
    expect(betterWay(detail, false, (o) => o === 'direct')?.outbound).toBe('香港 02');
    const noUdp = {
      ...detail,
      outbounds: detail.outbounds.map((o) => (o.outbound === '香港 02' ? { ...o, udp: false } : o)),
    };
    expect(betterWay(noUdp, true, (o) => o === 'direct')?.outbound).toBe('香港 01');
    const fine = { ...detail, usage: { ...detail.usage, condition: 'fine' as const } };
    expect(betterWay(fine, false, () => false)).toBeNull();
  });

  it('follows a site to another way before the record does', () => {
    const switched = row({ route: { outbound: '香港 01', reason: 'final' }, started_ms: NOW });
    const at = (at_ms: number) => {
      const live = liveOf([switched], switched.site, NOW + 1, 5, null);
      const after = going({ kind: 'site', detail: { ...detail, at_ms } }, live);
      return after.kind === 'site' && after.detail.outbounds[0]?.outbound;
    };
    expect(at(NOW - 1)).toBe('香港 01');
    // The kernel has said since where it goes: a connection from before is no news.
    expect(at(NOW)).toBe('东京 01');
  });

  it('has what a test measured where connections were too few', () => {
    const none = { ...way('香港 03', 0), response: { enough: false, samples: 1 } };
    const few = { ...detail, outbounds: [...detail.outbounds, none] };
    const now = (d: InsightSiteDetail, o: string) =>
      d.outbounds.find((w) => w.outbound === o)?.response.now_ms;
    expect(now(withTest(few, way('香港 03', 310)), '香港 03')).toBe(310);
    expect(now(withTest(few, way('香港 01', 310)), '香港 01')).toBe(240);
    expect(now(withTest(detail, way('香港 03', 310)), '香港 03')).toBe(310);
  });

  it('says of a test whether the site opens and what took the most', () => {
    const step = { elapsed_ms: 1, assumptions: [] };
    const tested = (probe: Diagnosis['probe']): Diagnosis => ({
      target: 'github.com:443',
      generation: 1,
      network: 'tcp',
      capture: step,
      dns: step,
      route: step,
      probe,
      events: step,
    });
    const segments = [
      { leg: 'dns' as const, ...time(20) },
      { leg: 'node' as const, ...time(80) },
      { leg: 'site' as const, ...time(240) },
    ];
    const result = {
      tcp_connected: true,
      tls_handshake: true,
      way: { ...way('东京 01', 340), segments },
    };
    expect(verdict(tested({ ...step, result })).text).toBe('能打开 340 ms，最慢的是到网站');
    const failure = { class: 'timeout' as const, code: 'outbound.timeout' as const, message: '' };
    expect(verdict(tested({ ...step, failure }))).toMatchObject({ state: 'failed' });
    expect(verdict(tested({ ...step, failure })).text).toMatch(/^打不开 · /);
  });

  it('says where a slow connection lost its time', () => {
    const timing = {
      routing_ms: 2024,
      route_dns_ms: 2020,
      connect_ms: 294,
      node_rtt_ms: 2,
      first_download_ms: 2492,
      wait: { routing_ms: 4, dns_ms: 2020, node_ms: 296, processing_ms: 172 },
      slow_in: 'dns' as const,
    };
    const slow = row({ timing });
    expect(slowWords(slow)).toBe('慢在解析域名');
    expect(slowWords(row({ timing: { ...timing, slow_in: 'node' } }))).toBe('慢在 东京 01');
    expect(slowWords(row(failed))).toBeNull();
    const parts = facts(slow, null, (id) => id).find((s) => s.title === '分段与传输')?.fields;
    // They follow one another and add up to the first byte.
    expect(parts?.map((f) => [f.title, f.value])).toEqual([
      ['匹配规则', '4.0 ms'],
      ['解析域名', '2020 ms'],
      ['到节点', '296 ms'],
      ['网站处理', '172 ms'],
    ]);
    expect(parts?.reduce((n, f) => n + Number.parseFloat(String(f.value)), 0)).toBe(timing.first_download_ms);
  });

  it('knows a temporary way by the name of its rule', () => {
    const overlay = (name: string) => ({ id: 1, created_at_ms: 0, ops: [{ op: 'add', value: { name } }] });
    expect(rerouted(overlay('临时：GitHub') as never)).toBe('GitHub');
    expect(rerouted(overlay('别的') as never)).toBeNull();
  });
});

describe('addresses', () => {
  it('survive the way there and back', () => {
    const places: Place[] = [
      { at: 'links' },
      { at: 'discoveries' },
      { at: 'problems' },
      { at: 'movers', axis: 'site' },
      { at: 'problem', id: 7 },
      { at: 'evidence', id: 7 },
      { at: 'subject', subject: { axis: 'source', key: 'app/com.apple.Safari' } },
      { at: 'through', subject: { axis: 'exit', key: '东京/01' }, failed: true },
      { at: 'link', key: 'r3' },
      { at: 'route', target: 'github.com:443' },
    ];
    for (const p of places) expect(placeOf(paramOf(p))).toEqual(p);
  });

  it('lead up to the page they belong to', () => {
    expect(above({ at: 'evidence', id: 7 })).toEqual({ at: 'problem', id: 7 });
    expect(above({ at: 'problem', id: 7 })).toEqual({ at: 'problems' });
    expect(placeOf('no-such-page')).toEqual({ at: 'links' });
    expect(placeOf('4801')).toEqual({ at: 'link', key: 'f4801' });
  });
});

describe('the tries of an app that goes on over TCP', () => {
  // The cases every client keeps to.
  const file = JSON.parse(readFileSync(resolve(process.cwd(), '../apps/cases/fallbacks.json'), 'utf8')) as {
    flow: Flow;
    cases: { name: string; rows: Partial<Flow>[]; shown: { rows: number[]; app: string }[] }[];
  };
  it.each(file.cases)('are one connection: $name', ({ rows, shown }) => {
    const all = rows.map((over) => rowOf({ ...file.flow, ...over }, `r${over.id}`, naming));
    expect(
      joined(all).map((r) => ({
        rows: r.tries?.map((t) => t.id) ?? [r.id],
        app: r.source.key.split('/')[1],
      })),
    ).toEqual(shown);
  });

  it('are counted once, and all of them are in its details', () => {
    const tried = (id: number, at: number) =>
      rowOf({ ...file.flow, id, started_ms: at, ended_ms: at }, `r${id}`, naming);
    const all = joined([tried(1, NOW - 9 * MINUTE), tried(2, NOW - 8 * MINUTE), tried(3, NOW - 1000)]);
    const got = pool({
      rows: all,
      end: NOW,
      period: 1,
      filters: [],
      search: '',
      show: 'all',
      axis: 'source',
      order: 'recent',
      network: null,
    });
    expect([got.totals.all, got.groups.map((g) => g.count)]).toEqual([1, [1]]);
    const [one] = got.visible;
    if (!one) throw new Error('no connection');
    expect([one.key, statusWords(one)]).toEqual(['r1', '改走 TCP ×3']);
    const listed = facts(one, null, (n) => n)
      .flatMap((s) => s.fields)
      .find((f) => f.title === '改走 TCP');
    expect(String(listed?.value).split('\n')).toHaveLength(3);
  });

  it('and a counter that never gets through is one failure', () => {
    const last = file.cases.at(-1)?.rows[0];
    const rows = joined(
      Array.from({ length: 101 }, (_, i) =>
        rowOf({ ...file.flow, ...last, id: i, started_ms: NOW - 101_000 + i * 1000 }, `f${i}`, naming),
      ),
    );
    expect(rows.map((r) => [r.key, r.status, timesOf(r)])).toEqual([['f0', 'failed', '×101']]);
    const fields = facts(rows[0] as Row, null, (n) => n).flatMap((s) => s.fields);
    expect(fields.find((f) => f.title === '失败')?.value).toMatch(/×101$/);
    expect(fields.some((f) => f.title === '耗时' || f.title === '改走 TCP')).toBe(false);
  });
});
