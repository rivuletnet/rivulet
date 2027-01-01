import { tr } from '../locale';
// The problems the kernel found, in words, and where they stand on the chart of a day.
import { ms as latency, timeOfDay } from '../format';
import * as text from '../text';
import { WORDS } from '../words';
import type {
  InsightBar,
  InsightCondition,
  InsightLeg,
  InsightMeasure,
  InsightProblem,
  InsightProblemMeasure,
  InsightProblemPart,
} from '../api/schema.gen';
import { pointId, type Axis, type Point, type Row } from './rows';

/** What a problem's marks are coloured by. A note is known, and nothing to feel or do. */
export type Tone = 'failing' | 'slow' | 'note';

export interface Names {
  network(id: string): string | null;
  outbound(name: string): string;
}

const localNetwork = text.word['scope.local_network'] ?? text.objectKind.network ?? '';

export const toneOf = (p: InsightProblem): Tone =>
  p.kind === 'failing'
    ? 'failing'
    : p.kind === 'slow' || p.level === 'needs_you' || p.level === 'tells_why'
      ? 'slow'
      : 'note';

export const running = (p: InsightProblem): boolean => p.ended_ms == null;

/** What it happened to: `东京 01`, `GitHub`, `家里`. */
export function objectName(p: InsightProblem, names: Names): string {
  switch (p.object.kind) {
    case 'network':
      return names.network(p.object.name) ?? localNetwork;
    case 'site':
      return p.site?.name || p.site?.key || p.object.name;
    case 'device':
      return WORDS.device;
    case 'node':
      return names.outbound(p.object.name);
    default:
      return p.object.name;
  }
}

const phraseOf = (kind: string, of: string): string | undefined =>
  text.problem[`${kind}/${of}`] ?? text.problem[kind];

/** The one the kernel names, else by its kind. */
const phrase = (p: InsightProblem): string | undefined =>
  (p.text?.startsWith('problem.') ? text.problem[p.text.slice('problem.'.length)] : undefined) ??
  phraseOf(p.kind, p.object.kind);

/** `东京 01 变慢`, `GitHub 打不开`. */
export function title(p: InsightProblem, names: Names): string {
  const words = phrase(p);
  const subject = objectName(p, names);
  return words ? text.fill(words, { subject }) : subject;
}

// Compact labels are independent phrases. A full title may put the subject last.
export function said(condition: InsightCondition, of: Axis): string {
  switch (condition) {
    case 'fine':
      return tr('正常', 'Normal', 'Норма');
    case 'slow':
      return tr(text.word['insight_state.slower'] ?? condition, 'Slow', 'Медленно');
    case 'failing':
      return of === 'site'
        ? tr(text.word['probe.fails'] ?? condition, 'Unavailable', 'Недоступен')
        : tr(text.reason['latency.connect'] ?? condition, 'Unreachable', 'Нет связи');
  }
}

export const legName = (leg: InsightLeg): string => text.leg[leg] ?? leg;

/** Where it lies, as far as the evidence tells: `慢在 东京 01`; the title when it does not. */
export function headline(p: InsightProblem, names: Names): string {
  const words = p.slow_in ? text.leg[`${p.slow_in}/slow`] : undefined;
  if (!words) return title(p, names);
  const slow = (p.measures ?? []).filter((m) => m.slow && m.leg === 'node' && m.outbound);
  const node =
    p.object.kind === 'node'
      ? names.outbound(p.object.name)
      : slow.length === 1 && slow[0]?.outbound
        ? names.outbound(slow[0].outbound)
        : WORDS.node;
  return text.fill(words, { outbound: node, subject: objectName(p, names) });
}

// --- when

const clock = (t: number): string => timeOfDay(t).slice(0, 5);
const midnight = (t: number): number => new Date(t).setHours(0, 0, 0, 0);

/** `今天`, `昨天`, `12月22日`. */
export function dayOf(t: number, now: number, omitToday = false): string {
  const days = Math.round((midnight(now) - midnight(t)) / 86_400_000);
  if (days === 0) return omitToday ? '' : tr('今天', 'Today', 'Сегодня');
  if (days === 1) return tr('昨天', 'Yesterday', 'Вчера');
  const d = new Date(t);
  return tr('$1月$2日', '$1/$2', '$2.$1', d.getMonth() + 1, d.getDate());
}

export function lengthOf(span: number): string {
  const minutes = Math.floor(span / 60_000);
  const hours = Math.floor(minutes / 60);
  if (minutes < 1) return tr('不到 1 分钟', 'Less than a minute', 'Меньше минуты');
  if (minutes < 60) return tr('$1 分钟', '$1 min', '$1 мин', minutes);
  if (hours < 24)
    return minutes % 60 === 0 || hours >= 10
      ? tr('$1 小时', '$1 h', '$1 ч', hours)
      : tr('$1 小时 $2 分', '$1 h $2 min', '$1 ч $2 мин', hours, minutes % 60);
  const days = Math.floor(hours / 24);
  return hours % 24 === 0
    ? tr('$1 天', '$1 d', '$1 дн.', days)
    : tr('$1 天 $2 小时', '$1 d $2 h', '$1 дн. $2 ч', days, hours % 24);
}

const lasted = (p: InsightProblem): string | null =>
  running(p) ? null : ` · ${lengthOf(Math.max(0, p.last_ms - p.started_ms))}`;

/** `昨天 21:10 · 42 分钟`, `04:51 起`: with its day, for where no day stands above. */
export function whenFull(p: InsightProblem, now: number, markOngoing = true): string {
  const day = dayOf(p.started_ms, now, true);
  return `${day ? `${day} ` : ''}${clock(p.started_ms)}${lasted(p) ?? (markOngoing ? tr(' 起', ' onward', ' и далее') : '')}`;
}

/** The same under a heading that says the day. */
export function when(p: InsightProblem, now: number): string {
  const length = lasted(p);
  return length ? clock(p.started_ms) + length : whenFull(p, now);
}

export interface Day {
  readonly title: string;
  readonly problems: readonly InsightProblem[];
}

/** Those that hold now, then the others under the day they began, the latest first. */
export function byDay(problems: readonly InsightProblem[], now: number): Day[] {
  const held = problems.filter(running);
  const days: { title: string; problems: InsightProblem[] }[] = held.length
    ? [{ title: tr('现在', 'Now', 'Сейчас'), problems: held }]
    : [];
  for (const p of problems.filter((x) => !running(x)).sort((a, b) => b.started_ms - a.started_ms)) {
    const day = dayOf(p.started_ms, now);
    const last = days.at(-1);
    if (last?.title === day) last.problems.push(p);
    else days.push({ title: day, problems: [p] });
  }
  return days;
}

// --- what is known of it

export interface Fact {
  readonly label: string;
  readonly value: string;
  readonly bad?: boolean;
}

function partName(part: InsightProblemPart, names: Names): string {
  switch (part.object.kind) {
    case 'network':
      return names.network(part.object.name) ?? localNetwork;
    case 'device':
      return WORDS.device;
    default:
      return part.site_name ?? part.object.name;
  }
}

/**
 * Why it ended: `已恢复`, `被「家里 变慢」取代`. Nothing when what took its place is not known.
 */
function endOf(p: InsightProblem, names: Names): string | null | undefined {
  if (p.end !== 'superseded') return p.end && text.conclusionEnd[p.end];
  const part = p.superseded_by;
  if (!part) return null;
  const subject = partName(part, names);
  const words = phraseOf(part.kind, part.object.kind);
  const problem = words ? text.fill(words, { subject }) : subject;
  return text.fill(text.conclusionEnd['superseded/by'] ?? '', { problem });
}

/** What is known besides the times, and all there is without them. */
export function problemFacts(p: InsightProblem, names: Names): Fact[] {
  const out: Fact[] = [];
  const add = (label: string, value: string | null | undefined, bad = false) => {
    if (value) out.push({ label, value, bad });
  };
  const measured = (p.measures ?? []).length > 0;
  for (const way of p.outbounds ?? [])
    if (way.flows > 0)
      add(
        names.outbound(way.outbound),
        tr('$1 / $2 条失败', '$1 / $2 failed', 'Сбоев: $1 из $2', way.failed, way.flows),
        way.failed * 2 > way.flows,
      );
  if (p.switch) {
    add(tr('原来', 'Previously', 'Ранее'), names.outbound(p.switch.from));
    add(tr('换到', 'Switch to', 'Перейти на'), names.outbound(p.switch.to));
    add(tr('原因', 'Reason', 'Причина'), p.switch.reason ? text.reason[p.switch.reason] : null);
    if (p.switch.failures)
      add(
        tr('连续失败', 'Consecutive failures', 'Сбоев подряд'),
        tr('$1 次', '×$1', '×$1', p.switch.failures),
      );
  }
  if (!measured && p.object.kind !== 'network' && p.network_id)
    add(text.objectKind.network ?? '', names.network(p.network_id));
  if (p.network_changed_ms)
    add(tr('连上网络', 'Network connected', 'Подключение к сети'), clock(p.network_changed_ms));
  if (!measured && p.sites_affected)
    add(tr('影响的网站', 'Sites affected', 'Затронутые сайты'), tr('$1 个', '$1', '$1', p.sites_affected));
  if (p.action) add(text.level.handled ?? '', text.action[p.action]);
  if (!measured && !running(p)) add(tr('结束', 'End', 'Конец'), endOf(p, names));
  // What had the same cause and is neither a problem of its own nor beside it as a site.
  const sites = new Set((p.sites ?? []).map((s) => s.site.key));
  const same = (p.parts ?? [])
    .filter((x) => x.object.kind !== 'site' || !sites.has(x.object.name))
    .map((x) => partName(x, names))
    .filter((name) => name !== objectName(p, names));
  add(tr('同一个原因', 'Same cause', 'Та же причина'), [...new Set(same)].join(tr('、', ', ', ', ')));
  return out;
}

export function sitesTitle(p: InsightProblem): string {
  const sites = (p.sites ?? []).filter((s) => s.condition !== 'fine');
  if (!sites.length) return tr('当时在用的网站', 'Sites in use at the time', 'Сайты в тот момент');
  if (sites.every((s) => s.condition === 'slow'))
    return tr('变慢的网站', 'Sites that slowed down', 'Замедлившиеся сайты');
  return sites.every((s) => s.condition === 'failing')
    ? tr('打不开的网站', 'Sites that failed to load', 'Не открывшиеся сайты')
    : tr('受影响的网站', 'Affected sites', 'Затронутые сайты');
}

/** At most four, and the slow ones are never the ones left out. */
export function shownMeasures(p: InsightProblem): InsightProblemMeasure[] {
  const all = p.measures ?? [];
  if (all.length <= 4) return all;
  return [...all].sort((a, b) => Number(b.slow ?? false) - Number(a.slow ?? false)).slice(0, 4);
}

/** The scale several times share: a tenth more than the longest of them. */
export const scaleOf = (times: readonly Pick<InsightMeasure, 'now_ms' | 'usual_ms'>[]): number =>
  Math.max(1, ...times.flatMap((t) => [t.now_ms ?? 0, t.usual_ms ?? 0])) * 1.12;

export const usually = (t: Pick<InsightMeasure, 'usual_ms'>): string | undefined =>
  t.usual_ms == null ? undefined : tr('平时 $1', 'Usually $1', 'Обычно $1', latency(t.usual_ms));

/** The problem's object, where the connections can be narrowed to it. */
export function pointOf(p: InsightProblem): Pick<Point, 'axis' | 'key'> | null {
  if (p.object.kind === 'node') return { axis: 'exit', key: p.object.name };
  if (p.object.kind === 'site') return { axis: 'site', key: p.site?.key ?? p.object.name };
  return null;
}

/** Whether a connection was open while it ran, through or to what it happened to. */
export function covers(p: InsightProblem, row: Row): boolean {
  if (row.started > (p.ended_ms ?? Infinity) || (row.ended ?? Infinity) < p.started_ms) return false;
  if (p.network_id && row.flow.network_id && p.network_id !== row.flow.network_id) return false;
  const point = pointOf(p);
  if (!point) return p.object.kind === 'network';
  return point.axis === 'exit' ? row.exit.key === point.key : row.site.key === point.key;
}

/** What a connection, an app, a site or an outbound is caught in: a problem that is listed, and
 * what it does to it. */
export interface Trouble {
  readonly problem: InsightProblem;
  readonly condition: 'failing' | 'slow';
}

const worse = (a: Trouble | null, b: Trouble | null): Trouble | null =>
  a && b ? (b.condition === 'failing' && a.condition !== 'failing' ? b : a) : (a ?? b);

/** The problems given that are going on, asked by everything that marks a connection or what it is
 * of. So the mark beside a name, the red of a connection and that of the count of the failed ones
 * never disagree, and nothing is red while 发现 says that nothing is wrong. */
export class Troubles {
  private readonly named = new Map<string, Trouble>();
  private readonly networks = new Map<string, Trouble>();

  constructor(problems: readonly InsightProblem[] = []) {
    for (const problem of problems) {
      if (!running(problem) || toneOf(problem) === 'note') continue;
      const trouble: Trouble = { problem, condition: problem.kind === 'failing' ? 'failing' : 'slow' };
      const point = pointOf(problem);
      if (problem.object.kind === 'network') this.networks.set(problem.object.name, trouble);
      else if (point && (problem.kind === 'failing' || problem.kind === 'slow')) this.mark(point, trouble);
      for (const { site, condition } of problem.sites ?? [])
        if (condition !== 'fine') this.mark({ axis: 'site', key: site.key }, { problem, condition });
    }
  }

  private mark(p: Pick<Point, 'axis' | 'key'>, trouble: Trouble): void {
    const id = pointId(p);
    const known = worse(this.named.get(id) ?? null, trouble);
    if (known) this.named.set(id, known);
  }

  /** What a site or an outbound is caught in by itself. */
  at(p: Pick<Point, 'axis' | 'key'>): Trouble | null {
    return this.named.get(pointId(p)) ?? null;
  }

  /** The one a connection failed in. Null for one that did not fail, and for one that failed with
   * nothing listed: then it is no more than a connection that failed. */
  of(row: Row): Trouble | null {
    if (row.status !== 'failed') return null;
    const network = row.flow.network_id;
    return (
      worse(this.at(row.site), this.at(row.exit)) ?? (network ? (this.networks.get(network) ?? null) : null)
    );
  }
}

/** What marks each name: what it is caught in by itself, else the worst that a connection of it
 * failed in. While it has any that failed, it is marked exactly when one of them is red. */
export class Marked {
  private readonly from: Troubles;
  private readonly failed = new Map<string, Trouble>();

  constructor(from: Troubles) {
    this.from = from;
  }

  add(p: Pick<Point, 'axis' | 'key'>, row: Row): void {
    const id = pointId(p);
    const known = worse(this.failed.get(id) ?? null, this.from.of(row));
    if (known) this.failed.set(id, known);
  }

  at(p: Pick<Point, 'axis' | 'key'>): Trouble | null {
    return this.from.at(p) ?? this.failed.get(pointId(p)) ?? null;
  }
}

// --- the chart of a day

export interface Mark {
  readonly id: number;
  readonly from: number;
  readonly to: number;
  readonly running: boolean;
  readonly started: number;
}

/** The bars each problem covers. */
export function marksOf(
  problems: readonly InsightProblem[],
  bars: readonly InsightBar[],
  until: number,
): Mark[] {
  const first = bars[0];
  if (!first) return [];
  const at = (t: number) => {
    let i = bars.length - 1;
    while (i > 0 && (bars[i]?.start_ms ?? 0) > t) i--;
    return i;
  };
  return problems
    .filter((p) => p.started_ms < until && p.last_ms >= first.start_ms)
    .map((p) => ({
      id: p.id,
      from: at(p.started_ms),
      to: Math.max(at(p.started_ms), at(p.last_ms)),
      running: running(p),
      started: p.started_ms,
    }));
}

export interface Place {
  x: number;
  y: number;
  width: number;
}
export const NAME_LINE = 16;

/**
 * A place for each problem's name above its bars, where it hides neither a bar nor another
 * name. What holds now comes first, then the latest; one without room is left out.
 */
export function placeNames(
  marks: readonly Mark[],
  widths: ReadonlyMap<number, number>,
  tops: readonly number[],
  step: number,
  width: number,
): Map<number, Place> {
  const out = new Map<number, Place>();
  const order = [...marks].sort((a, b) => Number(b.running) - Number(a.running) || b.started - a.started);
  for (const mark of order) {
    const size = widths.get(mark.id);
    if (size === undefined || size > width) continue;
    const x = Math.min(width - size, Math.max(0, (step * (mark.from + mark.to + 1)) / 2 - size / 2));
    const under = tops.slice(Math.max(0, Math.floor(x / step)), Math.floor((x + size) / step) + 1);
    const place = { x, y: Math.min(...under) - NAME_LINE - 3, width: size };
    // Over another name when there is room above it.
    for (let i = 0; i < out.size; i++) {
      const other = [...out.values()].find(
        (o) =>
          o.x < x + size + 8 &&
          x < o.x + o.width + 8 &&
          o.y < place.y + NAME_LINE &&
          place.y < o.y + NAME_LINE,
      );
      if (!other) break;
      place.y = other.y - NAME_LINE;
    }
    if (place.y >= 0) out.set(mark.id, place);
  }
  return out;
}

/** The times under the chart, on whole hours or days of the local clock. */
export function ticksOf(
  since: number,
  until: number,
  days: boolean,
  every: number,
): { at: number; label: string }[] {
  const out: { at: number; label: string }[] = [];
  const at = new Date(midnight(since));
  while (at.getTime() < until) {
    const t = at.getTime();
    if (t >= since)
      out.push({
        at: t,
        label: days ? tr('$1月$2日', '$1/$2', '$2.$1', at.getMonth() + 1, at.getDate()) : clock(t),
      });
    if (days) at.setDate(at.getDate() + every);
    else at.setHours(at.getHours() + every);
  }
  return out;
}

export interface PlotLayout {
  readonly step: number;
  readonly bar: number;
  /** Where downloads end and uploads begin. */
  readonly zero: number;
  readonly downs: readonly number[];
  readonly ups: readonly number[];
}

/** Both directions share one scale. Uploads hang below the line and always have some room. */
export function layoutOf(bars: readonly InsightBar[], width: number, height: number): PlotLayout {
  const step = width / Math.max(1, bars.length);
  const down = Math.max(0, ...bars.map((b) => b.downloaded_bytes));
  const up = Math.max(0, ...bars.map((b) => b.uploaded_bytes));
  // The names stand above the highest bar.
  const room = Math.max(20, height - 20);
  const below = down + up > 0 ? Math.min(room * 0.6, Math.max(10, (room * up) / (down + up))) : 10;
  const scale = Math.min((room - below) / Math.max(1, down), (below - 2) / Math.max(1, up));
  // Nothing stands where nothing moved, or nothing was watching yet.
  const tall = (bytes: number) => (bytes === 0 ? 0 : Math.max(1.5, bytes * scale));
  return {
    step,
    bar: Math.max(1, step - Math.min(3, step * 0.22)),
    zero: height - below,
    downs: bars.map((b) => tall(b.downloaded_bytes)),
    ups: bars.map((b) => tall(b.uploaded_bytes)),
  };
}
