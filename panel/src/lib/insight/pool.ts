import { locale, tr } from '../locale';
// The connections of a period: which of them show, in what order, and what they come to.
// Everything around the list is worked out from the same rows in one pass.
import { Marked, Troubles, type Trouble } from './problems';
import { Reach, type Troubled } from './reach';
import { belongs, pointId, type Point, type Row, type Status } from './rows';

export type Show = 'all' | Exclude<Status, 'ended'>;
export const SHOWS: readonly [Show, string][] = [
  ['all', tr('全部', 'All', 'Все')],
  ['active', tr('活动', 'Active', 'Активные')],
  ['failed', tr('失败', 'Failed', 'Сбой')],
  ['rejected', tr('拦截', 'Block', 'Блокировать')],
];

/** Minutes the list looks back. */
export type Period = 1 | 5 | 15;
export const PERIODS: readonly Period[] = [1, 5, 15];
export const periodLabel = (p: Period): string => tr('近 $1 分钟', 'Last $1 min', 'За $1 мин', p);

export type Order = 'recent' | 'ended' | 'down' | 'up' | 'bytes' | 'latency';
export const ORDERS: readonly [Order, string][] = [
  ['recent', tr('最近开始', 'Recently started', 'Недавно начаты')],
  ['ended', tr('最近结束', 'Recently ended', 'Недавно завершены')],
  ['down', tr('下载速率', 'Download speed', 'Скорость загрузки')],
  ['up', tr('上传速率', 'Upload speed', 'Скорость отправки')],
  ['bytes', tr('累计流量', 'Total traffic', 'Общий трафик')],
  ['latency', tr('首字节耗时', 'Time to first byte', 'До первого байта')],
];
/** Follows what moves now, so the order would never rest by itself. */
export const isLive = (o: Order): boolean => o === 'down' || o === 'up';

export type GroupAxis = 'source' | 'site' | 'exit';

export interface Group {
  readonly point: Point;
  readonly count: number;
  readonly troubled: Troubled;
  /** What marks it. */
  readonly trouble: Trouble | null;
}

export interface Question {
  readonly rows: readonly Row[];
  readonly troubles?: Troubles;
  /** The end of the period, or null for a sample that is taken as it is. */
  readonly end: number | null;
  readonly period: Period;
  readonly filters: readonly Point[];
  readonly search: string;
  readonly show: Show;
  readonly axis: GroupAxis;
  readonly order: Order;
  /** Only connections of this network; every one's when null. */
  readonly network: string | null;
}

export interface Pool {
  readonly visible: readonly Row[];
  readonly groups: readonly Group[];
  readonly totals: Readonly<Record<Show, number>>;
  /** Whether one of those that failed did so in a listed problem: their count is red. */
  readonly troubled: boolean;
  /** What the open ones move now, whichever status shows. */
  readonly down: number;
  readonly up: number;
}

/** Whether a connection was there between `from` and `to`. */
export function overlaps(row: Row, from: number, to: number): boolean {
  if (row.kind === 'rejected') {
    const at = row.ended ?? row.started;
    return at >= from && at < to;
  }
  return row.started < to && (row.ended === null || row.ended >= from);
}

const byTitle = new Intl.Collator(locale, { numeric: true });

const latest = (a: Row, b: Row): number => b.started - a.started || b.id - a.id;

const latency = (r: Row): number => r.flow.timing?.first_download_ms ?? -1;
const bytes = (r: Row): number => (r.kind === 'rejected' ? -1 : r.downloaded + r.uploaded);

const COMPARE: Record<Order, (a: Row, b: Row) => number> = {
  recent: latest,
  ended: (a, b) => (b.ended ?? 0) - (a.ended ?? 0) || latest(a, b),
  bytes: (a, b) => bytes(b) - bytes(a) || latest(a, b),
  latency: (a, b) => latency(b) - latency(a) || latest(a, b),
  // Put in order by `Standing`.
  down: latest,
  up: latest,
};

export function pool(q: Question): Pool {
  const search = q.search.trim().toLowerCase();
  const others = q.filters.filter((f) => f.axis !== q.axis);
  const own = q.filters.filter((f) => f.axis === q.axis);
  const from = q.end === null ? 0 : q.end - q.period * 60_000;
  const groups = new Map<string, { point: Point; count: number; reach: Reach }>();
  const totals: Record<Show, number> = { all: 0, active: 0, failed: 0, rejected: 0 };
  const visible: Row[] = [];
  const troubles = q.troubles ?? new Troubles();
  const marked = new Marked(troubles);
  let troubled = false;
  let down = 0;
  let up = 0;
  for (const row of q.rows) {
    if (q.end !== null && !overlaps(row, from, q.end)) continue;
    if (q.network !== null && row.flow.network_id && row.flow.network_id !== q.network) continue;
    if (search && !row.search.includes(search)) continue;
    if (!others.every((f) => belongs(row, f))) continue;
    const shows = q.show === 'all' || row.status === q.show;
    if (shows) {
      const point = row[q.axis];
      const id = pointId(point);
      const group = groups.get(id) ?? { point, count: 0, reach: new Reach() };
      groups.set(id, group);
      group.count++;
      group.reach.add(row);
      marked.add(point, row);
    }
    if (!own.every((f) => belongs(row, f))) continue;
    totals.all++;
    if (row.status !== 'ended') totals[row.status]++;
    troubled ||= troubles.of(row) !== null;
    if (row.status === 'active') {
      down += row.down;
      up += row.up;
    }
    if (shows) visible.push(row);
  }
  return {
    visible: visible.sort(COMPARE[q.order]),
    groups: [...groups.values()]
      .map(({ point, count, reach }) => ({
        point,
        count,
        troubled: reach.told(point),
        trouble: marked.at(point),
      }))
      .sort((a, b) => b.count - a.count || byTitle.compare(a.point.title, b.point.title)),
    totals,
    troubled,
    down,
    up,
  };
}

/**
 * The order a list sorted by rate was last put in. The numbers change every second; the rows
 * move at most every `REST` ms, and not at all while someone points at or reads one.
 */
export class Standing {
  static readonly REST = 3000;
  private places = new Map<string, number>();
  private list = '';
  private at = 0;

  /** `rows` in their places, what came since behind them. */
  order(rows: readonly Row[], speed: (row: Row) => number, list: string, now: number, held: boolean): Row[] {
    const before = (a: Row, b: Row) =>
      speed(b) - speed(a) || Number(b.kind === 'active') - Number(a.kind === 'active') || latest(a, b);
    if (this.list !== list || (!held && now >= this.at + Standing.REST)) {
      const sorted = [...rows].sort(before);
      this.places = new Map(sorted.map((r, i) => [r.key, i]));
      this.list = list;
      this.at = now;
      return sorted;
    }
    const known: Row[] = [];
    const fresh: Row[] = [];
    for (const r of rows) (this.places.has(r.key) ? known : fresh).push(r);
    known.sort((a, b) => (this.places.get(a.key) ?? 0) - (this.places.get(b.key) ?? 0));
    fresh.sort(before);
    for (const r of fresh) this.places.set(r.key, this.places.size);
    return [...known, ...fresh];
  }
}

/**
 * The closest connection to compare `row` with: on the same known network, to the same host
 * and port over the same transport, that got its first byte. It says nothing of why.
 */
export function comparable(rows: readonly Row[], row: Row): Row | null {
  const network = row.flow.network_id;
  if (!network || !row.host) return null;
  let best: Row | null = null;
  for (const r of rows) {
    if (
      r.key === row.key ||
      r.kind === 'rejected' ||
      r.status === 'failed' ||
      r.to.key !== row.to.key ||
      r.port !== row.port ||
      r.flow.network !== row.flow.network ||
      r.flow.network_id !== network ||
      r.flow.timing?.first_download_ms == null
    )
      continue;
    if (!best || Math.abs(r.started - row.started) < Math.abs(best.started - row.started)) best = r;
  }
  return best;
}
