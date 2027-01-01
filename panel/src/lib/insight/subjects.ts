import { plural, tr } from '../locale';
// How an app, a site or an outbound is doing: the kernel's record of the last 24 hours, and
// what the connections listed now say at once.
import { WORDS } from '../words';
import type {
  InsightAppPoint,
  InsightCondition,
  InsightCurve,
  InsightOrigin,
  InsightOutboundUse,
  InsightProblem,
  InsightSiteDetail,
  InsightSiteOutbound,
  InsightSiteUsage,
  Overlay,
  SiteKey,
} from '../api/schema.gen';
import { overlaps, type Period } from './pool';
import {
  Marked,
  stateWords,
  title,
  toneOf,
  Troubles,
  whenFull,
  type Names,
  type Tone,
  type Trouble,
} from './problems';
import { Reach, troubledWords, type Troubled } from './reach';
import { belongs, sitePoint, type Point, type Row } from './rows';

export type Answer =
  | { kind: 'app'; origin: InsightOrigin; hours: InsightAppPoint[] }
  | { kind: 'site'; detail: InsightSiteDetail }
  | { kind: 'exit'; use: InsightOutboundUse; curve: InsightCurve | null; sites: InsightSiteUsage[] };

/** What the listed period's connections say of it, whatever else the list is narrowed to. */
export interface Live {
  total: number;
  active: number;
  down: number;
  up: number;
  /** Of the transport most of them use: one through another node for its UDP alone does not
   * make a site go that way. */
  latest: Row | null;
  usesUdp: boolean;
  /** Its hosts in trouble. */
  troubled: Troubled;
  /** How many of its hosts the DNS server blocks. */
  blocked: number;
  /** The hosts in trouble of each site, for an app or an outbound. */
  sites: Map<string, Troubled>;
  /** What marks it and each site, as the list does. */
  trouble: Trouble | null;
  marked: Marked;
}

export function liveOf(
  rows: readonly Row[],
  point: Pick<Point, 'axis' | 'key'>,
  end: number,
  period: Period,
  network: string | null,
  troubles = new Troubles(),
): Live {
  const marked = new Marked(troubles);
  const out: Live = {
    total: 0,
    active: 0,
    down: 0,
    up: 0,
    latest: null,
    usesUdp: false,
    troubled: { hosts: [], fails: false },
    blocked: 0,
    sites: new Map(),
    trouble: null,
    marked,
  };
  const lately = new Map<string, { count: number; row: Row }>();
  const reach = new Reach();
  const sites = new Map<string, Reach>();
  for (const row of rows) {
    if (!belongs(row, point) || !overlaps(row, end - period * 60_000, end)) continue;
    if (network !== null && row.flow.network_id && row.flow.network_id !== network) continue;
    out.total++;
    if (row.kind === 'rejected') continue;
    if (row.kind === 'active') {
      out.active++;
      out.down += row.down;
      out.up += row.up;
    }
    if (row.flow.network === 'udp') out.usesUdp = true;
    const known = lately.get(row.flow.network);
    lately.set(row.flow.network, {
      count: (known?.count ?? 0) + 1,
      row: known && known.row.started >= row.started ? known.row : row,
    });
    reach.add(row);
    marked.add(point, row);
    if (point.axis === 'site') continue;
    const site = sites.get(row.site.key) ?? new Reach();
    sites.set(row.site.key, site);
    site.add(row);
    marked.add(row.site, row);
  }
  out.trouble = marked.at(point);
  out.troubled = reach.told(point);
  out.blocked = reach.blocked;
  for (const [key, site] of sites) {
    const told = site.told({ axis: 'site', key });
    if (told.hosts.length > 0) out.sites.set(key, told);
  }
  out.latest =
    [...lately].sort(
      (a, b) => b[1].count - a[1].count || Number(b[0] === 'tcp') - Number(a[0] === 'tcp'),
    )[0]?.[1].row ?? null;
  return out;
}

/** A site with what a test measured where its connections were too few to tell. */
export function withTest(detail: InsightSiteDetail, way: InsightSiteOutbound): InsightSiteDetail {
  const known = detail.outbounds.find((o) => o.outbound === way.outbound);
  if (!known) return { ...detail, outbounds: [...detail.outbounds, way] };
  if (known.response.now_ms != null) return detail;
  const response = { ...known.response, now_ms: way.response.now_ms };
  return {
    ...detail,
    outbounds: detail.outbounds.map((o) => (o === known ? { ...o, response, segments: way.segments } : o)),
  };
}

/**
 * A site as it goes now: the kernel said where it does when it was asked, and its connections
 * since then tell at once that it goes another way. One from before tells nothing: the kernel is
 * asked again as soon as something can send the site another way (`App.turns`).
 */
export function going(answer: Answer, live: Live): Answer {
  if (answer.kind !== 'site') return answer;
  const { detail } = answer;
  const row = live.latest;
  const out = row?.flow.route.outbound;
  if (!row || !out || row.started <= detail.at_ms) return answer;
  if (detail.outbounds.find((o) => o.current)?.outbound === out) return answer;
  const way: InsightSiteOutbound = {
    ...(detail.outbounds.find((o) => o.outbound === out) ?? {
      condition: 'fine',
      downloaded_bytes: 0,
      failed: 0,
      flows: 0,
      outbound: out,
      response: { enough: false, samples: 0 },
      uploaded_bytes: 0,
    }),
    current: true,
  };
  return {
    kind: 'site',
    detail: {
      ...detail,
      slow_in: null,
      outbounds: [
        way,
        ...detail.outbounds.filter((o) => o.outbound !== out).map((o) => ({ ...o, current: false })),
      ],
      usage: {
        ...detail.usage,
        outbound: out,
        response: way.response,
        condition: way.condition,
        problem: null,
      },
    },
  };
}

/** What was asked about, as the kernel calls it: what led here may know a site only by its domain. */
export const named = (point: Point, answer: Answer | null): Point =>
  answer?.kind === 'site' ? sitePoint(answer.detail.usage.site) : point;

export interface StatusLine {
  text: string;
  tone: Tone;
  /** The running problem behind it. */
  problem?: InsightProblem;
  /** The connections that failed are what there is to look at. */
  failed?: boolean;
}

/** How it stands, beside its name; null when there is nothing to say yet, or the figures say it. */
export function statusOf(
  answer: Answer | null,
  live: Live,
  find: (id: number | null | undefined) => InsightProblem | null,
  names: Names,
  now: number,
): StatusLine | null {
  if (!answer) return null;
  // Red only when the list has it red.
  const { trouble } = live;
  const { hosts, fails } = live.troubled;
  const troubled: StatusLine | null =
    hosts.length > 0
      ? { text: troubledWords(hosts), tone: trouble ? 'failing' : 'note', failed: true }
      : null;
  // Quiet for one that is only recorded.
  const tone = (p: InsightProblem): Tone => (p.level === 'record_only' ? 'note' : toneOf(p));
  const nothing: StatusLine = { text: tr('没有连接', 'No connections', 'Нет подключений'), tone: 'note' };
  const fine: StatusLine = { text: tr('正常', 'Normal', 'Норма'), tone: 'note' };
  switch (answer.kind) {
    case 'site': {
      if (fails) return troubled;
      const { usage } = answer.detail;
      const problem = trouble?.problem ?? find(usage.problem);
      if (problem) return { text: title(problem, names), tone: tone(problem), problem };
      if (troubled) return troubled;
      return usage.flows === 0 && live.total === 0 ? nothing : fine;
    }
    case 'exit': {
      const { use } = answer;
      const problem = find(use.problem);
      if (problem)
        return {
          text: tr('$1，$2', '$1, $2', '$1, $2', stateWords(problem), whenFull(problem, now)),
          tone: tone(problem),
          problem,
        };
      if (fails) return troubled;
      if (use.flows === 0 && live.total === 0) return nothing;
      // Slower than usual, but not found to be a problem: the two numbers say it.
      if (
        use.time.now_ms != null &&
        use.time.usual_high_ms != null &&
        use.time.now_ms > use.time.usual_high_ms
      )
        return null;
      return fine;
    }
    case 'app': {
      if (troubled && (fails || trouble?.condition === 'failing')) return troubled;
      const slow = sitesOf(answer, live).filter((s) => s.condition === 'slow').length;
      return slow > 0
        ? { text: tr('$1 个网站变慢', 'Sites slowed down: $1', 'Замедлилось сайтов: $1', slow), tone: 'slow' }
        : (troubled ?? fine);
    }
  }
}

export type FactValue =
  | { kind: 'text'; text: string }
  | { kind: 'latency'; now: number | null; usual: number | null }
  | { kind: 'bytes' | 'rates'; down: number; up: number };

/** What stands under its name. */
export function subjectFacts(
  answer: Answer | null,
  live: Live,
  trouble: (outbound: string) => InsightProblem | null,
  names: Names,
): { name: string; value: FactValue }[] {
  const rates = {
    name: tr('现在', 'Now', 'Сейчас'),
    value: { kind: 'rates' as const, down: live.down, up: live.up },
  };
  const day = (u: { downloaded_bytes: number; uploaded_bytes: number }) => ({
    name: tr('24 小时', '24 hours', '24 часа'),
    value: { kind: 'bytes' as const, down: u.downloaded_bytes, up: u.uploaded_bytes },
  });
  const words = (name: string, value: string) => ({ name, value: { kind: 'text' as const, text: value } });
  const blocked =
    live.blocked > 0
      ? [
          words(
            tr('DNS 拦截', 'DNS block', 'Блокировка DNS'),
            plural(live.blocked, '个域名', ['domain', 'domains'], ['домен', 'домена', 'доменов']),
          ),
        ]
      : [];
  switch (answer?.kind) {
    case 'site': {
      const out = live.latest?.flow.route.outbound || answer.detail.usage.outbound;
      return [
        ...(out ? [words(tr('出口', 'Outbounds', 'Выходы'), names.outbound(out))] : []),
        ...(live.latest ? [words(WORDS.rule, live.latest.rule.title)] : []),
        ...blocked,
        day(answer.detail.usage),
      ];
    }
    case 'exit': {
      const { use } = answer;
      return [
        {
          name: tr('延迟', 'Latency', 'Задержка'),
          value: {
            kind: 'latency',
            // What got through before it failed says nothing of now.
            now: trouble(use.outbound)?.kind === 'failing' ? null : (use.time.now_ms ?? null),
            usual: use.time.usual_ms ?? null,
          },
        },
        words(
          tr('没连上', 'Failed to connect', 'Нет связи'),
          live.troubled.hosts.length > 0
            ? plural(
                live.troubled.hosts.length,
                '个域名',
                ['domain', 'domains'],
                ['домен', 'домена', 'доменов'],
              )
            : tr('无', 'None', 'Нет'),
        ),
        ...(use.udp == null
          ? []
          : [
              words(
                'UDP',
                use.udp ? tr('可用', 'Available', 'Доступно') : tr('不可用', 'Unavailable', 'Недоступно'),
              ),
            ]),
        day(use),
      ];
    }
    case 'app':
      return [rates, ...blocked, day(answer.origin)];
    default:
      return [rates];
  }
}

export interface SubjectSite {
  site: SiteKey;
  /** As the list marks it. */
  condition: InsightCondition;
  /** Its hosts in trouble, when there are any. */
  troubled: Troubled | null;
  time?: number | null;
  bytes?: number;
}

/** The sites an app went to or that went through an outbound, those with something wrong first. */
export function sitesOf(answer: Answer, live: Live): SubjectSite[] {
  const doing = (site: SiteKey) => ({
    site,
    condition: live.marked.at(sitePoint(site))?.condition ?? ('fine' as const),
    troubled: live.sites.get(site.key) ?? null,
  });
  const rows: SubjectSite[] =
    answer.kind === 'exit'
      ? answer.sites.map((s) => ({
          ...doing(s.site),
          time: s.response.now_ms ?? null,
        }))
      : answer.kind === 'app'
        ? (answer.origin.sites ?? []).map((s) => ({
            ...doing(s.site),
            bytes: s.downloaded_bytes + s.uploaded_bytes,
          }))
        : [];
  const weight = (s: SubjectSite) =>
    s.condition === 'failing' ? 3 : s.condition === 'slow' ? 2 : s.troubled ? 1 : 0;
  return rows.sort((a, b) => weight(b) - weight(a));
}

export const sitesHeading = (answer: Answer): string =>
  answer.kind === 'exit'
    ? tr('走它的网站 $1', 'Sites using it: $1', 'Сайты через этот выход: $1', answer.use.sites)
    : tr('连了哪些网站', 'Sites contacted', 'Посещённые сайты');

/** Slower through this outbound than it usually is, where that was noticed. */
export function isSlow(detail: InsightSiteDetail, way: InsightSiteOutbound): boolean {
  const now = way.response.now_ms;
  const high = way.response.usual_high_ms ?? way.response.usual_ms;
  if (now == null || high == null) return false;
  return (way.condition !== 'fine' || (!!way.current && detail.usage.condition !== 'fine')) && now > high;
}

// --- another way

/**
 * The outbound for a site to go through instead: known to be clearly quicker, or to work where
 * this one fails, and one that carries UDP when the site needs it. Never what goes direct: a
 * site that should is a rule's business.
 */
export function betterWay(
  detail: InsightSiteDetail,
  usesUdp: boolean,
  isDirect: (outbound: string) => boolean,
): InsightSiteOutbound | null {
  const current = detail.outbounds.find((o) => o.current);
  if (!current || detail.usage.condition === 'fine') return null;
  const best = detail.outbounds
    .filter(
      (o) =>
        !o.current &&
        !isDirect(o.outbound) &&
        o.condition === 'fine' &&
        o.response.enough &&
        o.response.now_ms != null &&
        !(usesUdp && o.udp === false),
    )
    .sort((a, b) => (a.response.now_ms ?? 0) - (b.response.now_ms ?? 0))[0];
  const time = best?.response.now_ms;
  if (!best || time == null) return null;
  if (detail.usage.condition === 'failing') return best;
  const now = current.response.now_ms;
  return now != null && time < now * 0.8 && now - time > 30 ? best : null;
}

/** What the name of the temporary rule that sends something another way begins with. */
export const REROUTE = '临时：';

/** What the rule that an overlay puts in sends another way. */
export function rerouted(overlay: Overlay): string | null {
  for (const op of Array.isArray(overlay.ops) ? (overlay.ops as { value?: { name?: unknown } }[]) : []) {
    const name = op?.value?.name;
    if (typeof name === 'string' && name.startsWith(REROUTE)) return name.slice(REROUTE.length);
  }
  return null;
}
