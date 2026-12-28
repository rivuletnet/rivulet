// What 洞察 shows of the mock kernel: one made-up day behind every answer, so that what one
// page says another says too. A node is slower than usual now, a site fails, and there are
// two weeks of past problems.
import type {
  Diagnosis,
  Flow,
  InsightAppBytes,
  InsightApps,
  InsightBar,
  InsightCondition,
  InsightCurve,
  InsightLeg,
  InsightMeasure,
  InsightOrigin,
  InsightOrigins,
  InsightOutboundUsage,
  InsightOverview,
  InsightProblem,
  InsightProblemDetail,
  InsightProblemMeasure,
  InsightProblemSite,
  InsightSiteDetail,
  InsightSites,
  InsightSiteUsage,
  Methods,
  NetworkIdentity,
} from '../src/lib/api/schema.gen.ts';

type Params<M extends keyof Methods> = Methods[M]['params'];

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;
const MB = 1_048_576;

/** The node most goes through, slow since 38 minutes ago. */
const MAIN = '东京 01';
const HK = '香港 01';
const SNELL = '香港 02';
const SG = '新加坡 01';
const GROUP = '节点选择';
const NODES = [MAIN, HK, SNELL, SG, '美国 01'];

export const OFFICE: NetworkIdentity = {
  id: '7c2b84d1f09a6e35',
  kind: 'wifi',
  name: '公司',
  name_source: 'user',
  wifi_name: 'office',
  gateway: '10.0.0.1',
};

const APPS = [
  ['com.apple.Safari', 'Safari'],
  ['com.apple.TV', 'TV'],
  ['com.apple.Terminal', '终端'],
  ['com.apple.Music', '音乐'],
  ['com.apple.AppStore', 'App Store'],
] as const;
const appOf = (i: number) => APPS[i] as (typeof APPS)[number];

interface Site {
  key: string;
  name?: string;
  hosts: string[];
  app: number;
  exit: string;
  /** Its share of the connections. */
  flows: number;
  /** Megabytes in 24 hours. */
  down: number;
  up: number;
  /** Milliseconds from the outbound to the site, and until it answers. */
  far: number;
  processing: number;
  failed?: number;
  udp?: boolean;
}

const SITES: Site[] = [
  {
    key: 'youtube.com',
    name: 'YouTube',
    hosts: ['www.youtube.com', 'rr3---sn-example.googlevideo.com', 'i.ytimg.com'],
    app: 0,
    exit: MAIN,
    flows: 23,
    down: 14_950,
    up: 400,
    far: 39,
    processing: 88,
    udp: true,
  },
  {
    key: 'netflix.com',
    name: 'Netflix',
    hosts: ['www.netflix.com', 'ipv4-c001.nflxvideo.net'],
    app: 1,
    exit: MAIN,
    flows: 12,
    down: 9010,
    up: 82,
    far: 58,
    processing: 89,
  },
  {
    key: 'github.com',
    name: 'GitHub',
    hosts: ['github.com', 'api.github.com'],
    app: 2,
    exit: MAIN,
    flows: 31,
    down: 3170,
    up: 400,
    far: 108,
    processing: 87,
    failed: 13,
  },
  {
    key: 'google.com',
    hosts: ['www.google.com'],
    app: 0,
    exit: MAIN,
    flows: 19,
    down: 1290,
    up: 196,
    far: 31,
    processing: 69,
  },
  {
    key: 'gstatic.com',
    hosts: ['fonts.gstatic.com'],
    app: 0,
    exit: MAIN,
    flows: 6,
    down: 140,
    up: 9,
    far: 30,
    processing: 41,
  },
  {
    key: 'discord.com',
    name: 'Discord',
    hosts: ['gateway.discord.gg', 'cdn.discordapp.com'],
    app: 0,
    exit: MAIN,
    flows: 11,
    down: 614,
    up: 113,
    far: 80,
    processing: 87,
    failed: 3,
  },
  {
    key: 'bilibili.com',
    hosts: ['upos-sz-mirrorali.bilivideo.com', 'api.bilibili.com', 'www.bilibili.com'],
    app: 0,
    exit: 'direct',
    flows: 16,
    down: 6250,
    up: 96,
    far: 24,
    processing: 28,
  },
  {
    key: 'apple.com',
    hosts: ['configuration.apple.com', 'swscan.apple.com'],
    app: 4,
    exit: 'direct',
    flows: 23,
    down: 4480,
    up: 90,
    far: 22,
    processing: 26,
  },
  {
    key: 'icloud.com',
    name: 'iCloud',
    hosts: ['gateway.icloud.com'],
    app: 4,
    exit: 'direct',
    flows: 12,
    down: 220,
    up: 1040,
    far: 22,
    processing: 26,
  },
  {
    key: 'qq.com',
    hosts: ['short.weixin.qq.com'],
    app: 0,
    exit: 'direct',
    flows: 13,
    down: 510,
    up: 290,
    far: 18,
    processing: 22,
  },
  {
    key: 'telegram.org',
    name: 'Telegram',
    hosts: ['web.telegram.org'],
    app: 0,
    exit: SNELL,
    flows: 13,
    down: 980,
    up: 140,
    far: 44,
    processing: 31,
    udp: true,
  },
  {
    key: 'chatgpt.com',
    name: 'ChatGPT',
    hosts: ['chatgpt.com', 'ab.chatgpt.com'],
    app: 2,
    exit: HK,
    flows: 8,
    down: 210,
    up: 36,
    far: 52,
    processing: 260,
  },
  {
    key: 'example.org',
    hosts: ['news.example.org'],
    app: 0,
    exit: 'direct',
    flows: 6,
    down: 96,
    up: 4,
    far: 150,
    processing: 40,
  },
];
const SHARES = SITES.reduce((n, s) => n + s.flows, 0);

const registrable = (host: string): string => host.split('.').slice(-2).join('.');
const sum = <T>(list: readonly T[], of: (v: T) => number): number => list.reduce((n, v) => n + of(v), 0);

const usualOf = (exit: string): number =>
  exit === 'direct' ? 0 : ({ [MAIN]: 74, [HK]: 45, [SNELL]: 70 }[exit] ?? 78);
const tripOf = (exit: string): number => (exit === MAIN ? 310 : usualOf(exit));
const conditionOf = (exit: string): InsightCondition => (exit === MAIN ? 'slow' : 'fine');
const siteCondition = (s: Site): InsightCondition =>
  s.exit !== MAIN ? 'fine' : (s.failed ?? 0) > 5 ? 'failing' : 'slow';

const measure = (now: number, usual: number): InsightMeasure => ({
  enough: true,
  now_ms: now,
  samples: 64,
  usual_ms: usual,
  usual_low_ms: usual * 0.85,
  usual_high_ms: usual * 1.3,
});
const NOT_ENOUGH: InsightMeasure = { enough: false, samples: 0 };

/** A day's shape: little at night, most in the evening. */
function weight(start: number): number {
  const hour = new Date(start).getHours();
  const base =
    hour < 7
      ? 0.05
      : 0.35 + 0.65 * Math.exp(-(((hour - 21.5) / 3.4) ** 2)) + 0.25 * Math.exp(-(((hour - 11) / 2.2) ** 2));
  const quarter = Math.floor(start / 900_000);
  return Math.max(0.01, base * (0.72 + 0.28 * Math.sin(quarter * 1.7) + 0.2 * Math.sin(quarter * 0.61)));
}

const bytes = (s: Site, share: number) => ({
  downloaded_bytes: Math.round(s.down * MB * share),
  uploaded_bytes: Math.round(s.up * MB * share),
});

export interface MockInsightOptions {
  now: () => number;
  home: NetworkIdentity;
  /** What a group chooses. */
  selected: (group: string) => string;
  /** Every connection there is, for those of a problem. */
  flows: () => Flow[];
}

export class MockInsight {
  private readonly o: MockInsightOptions;
  private readonly began: number;
  private opened = 0;

  constructor(options: MockInsightOptions) {
    this.o = options;
    this.began = options.now() - 38 * MINUTE;
  }

  // --- connections

  /** The next connection as it opens: of every site its share, one after another. */
  open(id: number, generation: number, started: number): Flow {
    const i = this.opened++;
    let at = (i * 61) % SHARES;
    const s = SITES.find((x) => (at -= x.flows) < 0) as Site;
    const host = s.hosts[i % s.hosts.length] as string;
    const direct = s.exit === 'direct';
    const exit = s.exit === MAIN ? this.o.selected(GROUP) : s.exit;
    const app = appOf(s.app === 0 && i % 7 === 3 ? 2 : s.app);
    const wobble = 1 + 0.12 * Math.sin(id);
    const node = tripOf(exit) * wobble;
    const far = s.far * wobble;
    const udp = s.udp === true && i % 3 === 0;
    // One in a while waits for its name.
    const lookup = i === 4 ? 1960 : 0;
    return {
      id,
      destination: `${host}:443`,
      domain: host,
      domain_source: 'fakeip',
      registrable_domain: registrable(host),
      generation,
      inbound: 'tun-in',
      network: udp ? 'udp' : 'tcp',
      network_id: this.o.home.id,
      app: app[0],
      process: app[1],
      origin: { key: app[0], kind: 'app', name: app[1] },
      source: `198.18.0.1:${40_000 + (id % 20_000)}`,
      route: {
        outbound: exit,
        reason: direct ? 'rule 5 (geosite-cn)' : s.exit === MAIN ? 'final' : 'rule 10 (UDP 节点)',
        selectors: s.exit === MAIN ? [{ group: GROUP, member: exit }] : [],
      },
      state: 'established',
      started_ms: started,
      sniff: { elapsed_ms: 1, protocol: udp ? 'quic' : 'tls' },
      target: {
        host,
        key: registrable(host),
        kind: 'domain',
        site: { key: s.key, name: s.name ?? null },
      },
      timing: {
        routing_ms: lookup + 0.4,
        route_dns_ms: lookup || null,
        slow_in: lookup ? 'dns' : null,
        resolve_ms: 6,
        connect_ms: direct ? far : node,
        handoff_ms: lookup + node * 2,
        node_rtt_ms: direct ? null : node,
        site_ms: far,
        processing_ms: s.processing,
        first_download_ms: lookup + node + far + s.processing,
      },
    };
  }

  /** Whether the site of this connection does not answer now. */
  fails(flow: Flow): boolean {
    const s = SITES.find((x) => x.key === flow.target?.site?.key);
    return !!s?.failed && flow.route.outbound === MAIN && flow.id % s.flows < s.failed;
  }

  // --- traffic

  private period(q: { since_ms?: number | null; until_ms?: number | null }) {
    const until = q.until_ms ?? this.o.now();
    const since = q.since_ms ?? until - DAY;
    return { since, until, share: (until - since) / DAY };
  }

  overview(q: Params<'insight.overview'>): InsightOverview {
    const now = this.o.now();
    const { since, until, share } = this.period(q);
    const length = Math.round((until - since) / (q.bars ?? 96));
    // On the clock, as the kernel's are: the last one is still filling.
    const first = since - (since % (5 * MINUTE));
    const starts = Array.from({ length: Math.ceil((until - first) / length) }, (_, i) => first + i * length);
    const all = sum(starts, weight);
    const scale = share * (q.network_id === OFFICE.id ? 0.2 : 1);
    const exits = [...new Set(SITES.map((s) => s.exit))];
    const bars = starts.map((start): InsightBar => {
      const part = (weight(start) / all) * scale;
      const outbounds = exits
        .map((outbound) => {
          const of = SITES.filter((s) => s.exit === outbound);
          return {
            outbound,
            downloaded_bytes: Math.round(sum(of, (s) => s.down) * MB * part),
            uploaded_bytes: Math.round(sum(of, (s) => s.up) * MB * part),
          };
        })
        .sort((a, b) => b.downloaded_bytes - a.downloaded_bytes);
      return {
        start_ms: start,
        duration_ms: length,
        downloaded_bytes: sum(outbounds, (o) => o.downloaded_bytes),
        uploaded_bytes: sum(outbounds, (o) => o.uploaded_bytes),
        outbounds,
      };
    });
    return {
      at_ms: now,
      since_ms: first,
      until_ms: until,
      apps: APPS.length,
      sites: SITES.length,
      outbounds: exits.length,
      flows: SHARES * 40,
      flows_kept_since_ms: now - 6 * HOUR,
      bars,
      downloaded_bytes: sum(bars, (b) => b.downloaded_bytes),
      uploaded_bytes: sum(bars, (b) => b.uploaded_bytes),
      router: { state: 'measured', at_ms: now - 20_000, latest_ms: 3.1, time: measure(3.1, 3.4) },
    };
  }

  private usage(s: Site, share: number): InsightSiteUsage {
    const condition = siteCondition(s);
    const rest = s.far + s.processing;
    return {
      site: { key: s.key, name: s.name ?? null },
      condition,
      ...bytes(s, share),
      failed: s.failed ?? 0,
      flows: Math.round(s.flows * 40 * share),
      outbound: s.exit,
      problem: condition === 'fine' ? null : 1,
      response: measure(tripOf(s.exit) + rest, usualOf(s.exit) + rest),
    };
  }

  sites(q: Params<'insight.sites'>): InsightSites {
    const { since, until, share } = this.period(q);
    const list = SITES.filter((s) => q.outbound == null || s.exit === q.outbound).sort(
      (a, b) => Number(siteCondition(a) === 'fine') - Number(siteCondition(b) === 'fine') || b.down - a.down,
    );
    return {
      at_ms: this.o.now(),
      since_ms: since,
      until_ms: until,
      total: list.length,
      sites: list.slice(0, q.limit ?? 100).map((s) => this.usage(s, share)),
    };
  }

  site(q: Params<'insight.site'>): InsightSiteDetail | null {
    const s = SITES.find((x) => x.key === q.site || x.hosts.some((h) => h.endsWith(q.site)));
    if (!s) return null;
    const now = this.o.now();
    const app = appOf(s.app);
    const others = s.exit === 'direct' ? [] : NODES.filter((n) => n !== s.exit).slice(0, 4);
    const chosen = s.exit === MAIN ? this.o.selected(GROUP) : s.exit;
    return {
      at_ms: now,
      since_ms: now - DAY,
      until_ms: now,
      apps: [{ key: app[0], name: app[1], kind: 'app', flows: s.flows * 40, ...bytes(s, 1) }],
      domains: [...new Set(s.hosts.map(registrable))].sort(),
      group: s.exit === MAIN ? GROUP : null,
      slow_in: siteCondition(s) === 'fine' ? null : 'node',
      test_url: `https://${s.hosts[0]}/`,
      test_target: `${s.hosts[0]}:443`,
      usage: this.usage(s, 1),
      outbounds: [s.exit, ...others].map((outbound, i) => {
        // The last was never used for the site: nothing to say of it.
        const known = i < 3;
        const trip = tripOf(outbound);
        const usual = usualOf(outbound);
        const segment = (leg: InsightLeg, value: number, before: number) => ({
          leg,
          ...measure(value, before),
        });
        return {
          outbound,
          current: outbound === chosen,
          condition: conditionOf(outbound),
          failed: i === 0 ? (s.failed ?? 0) : 0,
          failures: i === 0 && s.failed ? [{ flows: s.failed, stage: 'connect' as const }] : [],
          flows: known ? s.flows * (i === 0 ? 40 : 3) : 0,
          downloaded_bytes: 0,
          uploaded_bytes: 0,
          response: known ? measure(trip + s.far + s.processing, usual + s.far + s.processing) : NOT_ENOUGH,
          segments: !known
            ? []
            : [
                ...(outbound === 'direct' ? [] : [segment('node', trip, usual)]),
                segment('site', s.far, s.far * 0.98),
                segment('processing', s.processing, s.processing),
              ],
          udp: outbound === SG ? false : outbound === SNELL ? true : null,
        };
      }),
    };
  }

  outbounds(q: Params<'insight.outbound_usage'>): InsightOutboundUsage {
    const now = this.o.now();
    const exits = [...new Set(SITES.map((s) => s.exit))].filter(
      (e) => q.outbound == null || e === q.outbound,
    );
    return {
      at_ms: now,
      since_ms: now - DAY,
      until_ms: now,
      curve: q.outbound && exits.length > 0 ? this.curve(q.outbound, now - DAY, now) : null,
      outbounds: exits
        .map((outbound) => {
          const of = SITES.filter((s) => s.exit === outbound);
          return {
            outbound,
            direct: outbound === 'direct',
            condition: conditionOf(outbound),
            problem: outbound === MAIN ? 1 : null,
            sites: of.length,
            flows: sum(of, (s) => s.flows * 40),
            failed: sum(of, (s) => s.failed ?? 0),
            downloaded_bytes: sum(of, (s) => s.down) * MB,
            uploaded_bytes: sum(of, (s) => s.up) * MB,
            time: outbound === 'direct' ? measure(24, 25) : measure(tripOf(outbound), usualOf(outbound)),
            udp: outbound !== MAIN,
          };
        })
        .sort((a, b) => b.downloaded_bytes - a.downloaded_bytes),
    };
  }

  /** Five-minute medians that step up while it is slow, with a gap overnight. */
  private curve(
    exit: string,
    since: number,
    until: number,
    slow: { from: number; to: number; ms: number } | null = exit === MAIN
      ? { from: this.began, to: Infinity, ms: 310 }
      : null,
  ): InsightCurve {
    const step = 5 * MINUTE;
    const base = usualOf(exit) || 25;
    const points = [];
    for (let start = Math.floor(since / step) * step; start < until; start += step) {
      const n = start / step;
      const wave = 1 + 0.07 * Math.sin(n * 1.3) + 0.05 * Math.sin(n * 0.37);
      const quiet = until - since > 12 * HOUR && new Date(start).getHours() === 4;
      const now = slow && start >= slow.from && start < slow.to ? slow.ms : base;
      points.push({ start_ms: start, duration_ms: step, median_ms: quiet ? null : now * wave });
    }
    return {
      leg: exit === 'direct' ? 'site' : 'node',
      outbound: exit,
      points,
      usual_ms: base,
      usual_low_ms: base * 0.85,
      usual_high_ms: base * 1.3,
    };
  }

  origins(q: Params<'insight.origins'>): InsightOrigins {
    const { since, until, share } = this.period(q);
    const origins = APPS.map(([key, name], i): InsightOrigin => {
      const of = SITES.filter((s) => s.app === i).sort((a, b) => b.down - a.down);
      return {
        key,
        name,
        kind: 'app',
        flows: Math.round(sum(of, (s) => s.flows) * 40 * share),
        failed: sum(of, (s) => s.failed ?? 0),
        downloaded_bytes: Math.round(sum(of, (s) => s.down) * MB * share),
        uploaded_bytes: Math.round(sum(of, (s) => s.up) * MB * share),
        sites: q.sites
          ? of.map((s) => ({
              site: { key: s.key, name: s.name ?? null },
              condition: siteCondition(s),
              flows: s.flows * 40,
              ...bytes(s, share),
            }))
          : [],
      };
    })
      .filter((o) => o.flows > 0)
      .sort((a, b) => b.downloaded_bytes - a.downloaded_bytes)
      .slice(0, q.limit ?? 100);
    return { at_ms: this.o.now(), since_ms: since, until_ms: until, supported: true, origins };
  }

  apps(q: Params<'insight.apps'>): InsightApps {
    const now = this.o.now();
    const of = SITES.filter((s) => appOf(s.app)[0] === q.app);
    const first = Math.floor(now / HOUR) * HOUR - 23 * HOUR;
    const hours = Array.from({ length: 24 }, (_, i) => first + i * HOUR);
    const all = sum(hours, weight);
    return {
      at_ms: now,
      since_ms: first,
      until_ms: now,
      supported: true,
      apps: [],
      unknown: { flows: 0, failed: 0, uploaded_bytes: 0, downloaded_bytes: 0 },
      series: q.app
        ? hours.map((start) => ({
            start_ms: start,
            daily: false,
            counts: {
              flows: 10,
              failed: 0,
              downloaded_bytes: Math.round((sum(of, (s) => s.down) * MB * weight(start)) / all),
              uploaded_bytes: Math.round((sum(of, (s) => s.up) * MB * weight(start)) / all),
            },
          }))
        : null,
    };
  }

  // --- problems

  problems(network?: string | null): InsightProblem[] {
    const now = this.o.now();
    const home = this.o.home.id;
    const at = (daysAgo: number, hour: number, minute: number): number => {
      const d = new Date(now);
      return new Date(d.getFullYear(), d.getMonth(), d.getDate() - daysAgo, hour, minute, 12).getTime();
    };
    const leg = (
      name: InsightLeg,
      outbound: string | null,
      value: number,
      usual: number,
      slow = false,
    ): InsightProblemMeasure => ({ leg: name, outbound, slow, ...measure(value, usual) });
    const hit = (keys: string[], condition: InsightCondition, failed = 0): InsightProblemSite[] =>
      SITES.filter((s) => keys.includes(s.key)).map((s) => ({
        site: { key: s.key, name: s.name ?? null },
        condition,
        failed,
        flows: Math.max(failed, s.flows),
        response: measure(310 + s.far + s.processing, usualOf(s.exit) + s.far + s.processing),
      }));
    const apps = (list: [number, number][]): InsightAppBytes[] =>
      list.map(([i, mb]) => ({
        key: appOf(i)[0],
        name: appOf(i)[1],
        kind: 'app',
        flows: 40,
        downloaded_bytes: mb * MB,
        uploaded_bytes: mb * 52_000,
      }));
    const past = (started: number, lasted: number) => ({
      started_ms: started,
      ended_ms: started + lasted,
      last_ms: started + lasted,
      end: 'recovered' as const,
      network_id: home,
    });
    const evening = at(1, 21, 10);
    const long = '日本 东京 IEPL 专线 02 | 流媒体解锁 | 1.5x';
    const all: InsightProblem[] = [
      {
        id: 1,
        kind: 'slow',
        level: 'tells_why',
        started_ms: this.began,
        last_ms: now,
        network_id: home,
        object: { kind: 'node', name: MAIN },
        slow_in: 'node',
        measures: [leg('node', MAIN, 310, 74, true), leg('node', HK, 45, 46), leg('node', SNELL, 70, 69)],
        sites: hit(['youtube.com', 'netflix.com', 'github.com', 'google.com', 'discord.com'], 'slow'),
        sites_total: 5,
        apps: apps([
          [0, 640],
          [1, 410],
          [2, 38],
        ]),
        downloaded_bytes: 1141 * MB,
        uploaded_bytes: 64 * MB,
      },
      {
        ...past(evening, 42 * MINUTE),
        id: 2,
        kind: 'slow',
        level: 'tells_why',
        network_changed_ms: evening - 70_000,
        object: { kind: 'network', name: home },
        slow_in: 'router',
        measures: [
          leg('router', null, 86, 4, true),
          leg('broadband', 'direct', 131, 26, true),
          leg('node', MAIN, 168, 74, true),
        ],
        parts: [
          {
            kind: 'slow',
            object: { kind: 'site', name: 'youtube.com' },
            site_name: 'YouTube',
            started_ms: evening - 2 * MINUTE,
            ended_ms: evening + MINUTE,
          },
          {
            kind: 'slow',
            object: { kind: 'site', name: 'bilibili.com' },
            started_ms: evening - MINUTE,
            ended_ms: evening + MINUTE,
          },
        ],
        sites: hit(['youtube.com', 'netflix.com', 'bilibili.com'], 'slow'),
        sites_total: 3,
        apps: apps([
          [3, 2100],
          [0, 900],
        ]),
        downloaded_bytes: 3310 * MB,
        uploaded_bytes: 180 * MB,
      },
      {
        ...past(at(1, 18, 33), 9000),
        id: 3,
        kind: 'switched',
        level: 'handled',
        object: { kind: 'group', name: '自动选择' },
        switch: { group: '自动选择', from: SG, to: HK, failures: 3 },
        sites: hit(['google.com'], 'fine'),
        sites_total: 1,
        downloaded_bytes: 21 * MB,
        uploaded_bytes: MB,
      },
      {
        ...past(at(1, 10, 28), 23 * MINUTE),
        id: 4,
        kind: 'slow',
        level: 'tells_why',
        object: { kind: 'node', name: SNELL },
        slow_in: 'node',
        measures: [leg('node', SNELL, 262, 69, true), leg('node', HK, 47, 46)],
        sites: hit(['telegram.org'], 'slow'),
        sites_total: 1,
        downloaded_bytes: 260 * MB,
        uploaded_bytes: 9 * MB,
      },
      // Too brief to be told of: in no list.
      {
        ...past(at(1, 9, 2), 12_000),
        id: 9,
        kind: 'slow',
        level: 'record_only',
        object: { kind: 'site', name: 'chatgpt.com' },
        site: { key: 'chatgpt.com', name: 'ChatGPT' },
        sites: hit(['chatgpt.com'], 'slow'),
        sites_total: 1,
        downloaded_bytes: MB,
        uploaded_bytes: 40_000,
      },
      {
        ...past(at(2, 16, 4), 36 * MINUTE),
        id: 5,
        kind: 'failing',
        level: 'tells_why',
        object: { kind: 'site', name: 'example.org' },
        site: { key: 'example.org' },
        outbounds: [
          { outbound: 'direct', flows: 14, failed: 14 },
          { outbound: MAIN, flows: 6, failed: 6 },
        ],
        sites: hit(['example.org'], 'failing', 20),
        sites_total: 1,
        downloaded_bytes: 0,
        uploaded_bytes: 40_000,
      },
      {
        ...past(at(3, 9, 0), at(2, 13, 40) - at(3, 9, 0)),
        id: 6,
        kind: 'ipv6_unreachable',
        level: 'handled',
        action: 'dial_ipv4',
        object: { kind: 'network', name: home },
        sites: hit(['apple.com', 'google.com'], 'fine'),
        sites_total: 2,
        downloaded_bytes: 900 * MB,
        uploaded_bytes: 30 * MB,
      },
      {
        ...past(at(4, 9, 12), 2 * MINUTE),
        id: 7,
        kind: 'captive_portal',
        level: 'needs_you',
        action: 'portal_direct',
        end: 'cleared',
        network_id: OFFICE.id,
        object: { kind: 'network', name: OFFICE.id },
        sites_total: 0,
        downloaded_bytes: 0,
        uploaded_bytes: 0,
      },
      {
        ...past(at(16, 22, 2), 29 * MINUTE),
        id: 8,
        kind: 'slow',
        level: 'tells_why',
        end: 'not_in_use',
        object: { kind: 'node', name: long },
        slow_in: 'node',
        measures: [leg('node', long, 402, 96, true), leg('node', HK, 44, 46)],
        sites: hit(['netflix.com'], 'slow'),
        sites_total: 1,
        downloaded_bytes: 410 * MB,
        uploaded_bytes: 12 * MB,
      },
    ];
    return all.filter((p) => network == null || p.network_id === network);
  }

  problem(id: number): InsightProblemDetail | null {
    const problem = this.problems().find((p) => p.id === id);
    if (!problem) return null;
    const now = this.o.now();
    const end = problem.ended_ms ?? now;
    const slow = problem.kind === 'slow' ? problem.measures?.find((m) => m.slow) : undefined;
    let curve: InsightCurve | null = null;
    if (slow) {
      const spell = { from: problem.started_ms, to: end, ms: slow.now_ms ?? 300 };
      const usual = slow.usual_ms ?? 0;
      const whole = this.curve(
        slow.outbound ?? '',
        problem.started_ms - 35 * MINUTE,
        Math.min(now, end + 30 * MINUTE),
        spell,
      );
      const factor = usual / (whole.usual_ms ?? 1);
      curve = {
        leg: slow.leg,
        outbound: slow.outbound ?? null,
        points: whole.points.map((p) => ({
          ...p,
          median_ms:
            p.median_ms != null && !(p.start_ms >= spell.from && p.start_ms < spell.to)
              ? p.median_ms * factor
              : p.median_ms,
        })),
        usual_ms: usual,
        usual_low_ms: usual * 0.85,
        usual_high_ms: usual * 1.3,
      };
    }
    const kept = end >= now - 6 * HOUR;
    const covered = this.o
      .flows()
      .filter(
        (f) =>
          f.ended_ms != null &&
          f.ended_ms >= problem.started_ms &&
          f.ended_ms <= end &&
          (problem.object.kind !== 'node' || f.route.outbound === problem.object.name),
      );
    return { problem, curve, flows: kept ? covered.length : null };
  }

  diagnosis(target: string, generation: number, route: Diagnosis['route']['result']): Diagnosis {
    const step = { assumptions: [] };
    return {
      target,
      generation,
      network: 'tcp',
      inbound: 'tun-in',
      capture: {
        ...step,
        elapsed_ms: 1,
        result: {
          desired: { system_proxy: false, tun: true },
          actual: { system_proxy: false, tun: true },
          platform_controlled: false,
        },
      },
      dns: {
        ...step,
        elapsed_ms: 24,
        result: {
          addresses: ['203.0.113.7'],
          origin: 'hijack',
          queries: [
            { query_type: 'A', addresses: ['203.0.113.7'], server: 'remote-dns', servers: ['remote-dns'] },
          ],
        },
      },
      route: { ...step, elapsed_ms: 1, result: route },
      probe: {
        ...step,
        elapsed_ms: 742,
        result: {
          tcp_connected: true,
          tls_handshake: true,
          segments: { resolve_ms: 0, connect_ms: 412, handshake_ms: 330 },
          way: {
            condition: 'fine',
            downloaded_bytes: 0,
            failed: 0,
            flows: 0,
            outbound: route?.outbound ?? 'direct',
            response: { enough: true, now_ms: 766, samples: 1 },
            segments: [
              { leg: 'dns', enough: true, now_ms: 24, samples: 1 },
              { leg: 'node', enough: true, now_ms: 412, samples: 1 },
              { leg: 'site', enough: true, now_ms: 250, samples: 1 },
              { leg: 'processing', enough: true, now_ms: 80, samples: 1 },
            ],
            uploaded_bytes: 0,
          },
        },
      },
      events: { ...step, elapsed_ms: 1, result: [] },
    };
  }
}
