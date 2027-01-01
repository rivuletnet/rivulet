import { tr } from '../locale';
/* eslint svelte/prefer-svelte-reactivity: off -- these are built anew, or never shown */
// 洞察: what its lists are narrowed to, what the kernel found in the last days, and how an
// app, a site or an outbound is doing. It outlives the page, so that coming back finds it as
// it was left.
import { SvelteMap } from 'svelte/reactivity';
import {
  comparable,
  isLive,
  pool,
  Standing,
  type GroupAxis,
  type Order,
  type Period,
  type Show,
} from '../insight/pool';
import {
  covers,
  headline,
  objectName,
  pointOf,
  running,
  title,
  toneOf,
  Troubles,
  type Names,
} from '../insight/problems';
import {
  betterWay,
  going,
  liveOf,
  rerouted,
  REROUTE,
  withTest,
  type Answer,
  type Live,
} from '../insight/subjects';
import { pointId, REFUSED, rowOf, samePoint, sourcePoint, type Point, type Row } from '../insight/rows';
import type {
  Diagnosis,
  InsightAppBytes,
  InsightCondition,
  InsightOrigin,
  InsightOverview,
  InsightProblem,
  InsightProblemDetail,
  InsightSiteDetail,
  InsightSiteOutbound,
  InsightSiteUsage,
  MethodName,
  Methods,
  SiteKey,
} from '../api/schema.gen';
import { rules, uniqueRuleName } from '../config-model';
import { latencyMs } from '../nodes';
import { insertChange, origins, quickRule } from '../rule-edit';
import type { AppState } from './app.svelte';

const DAY = 24 * 3_600_000;
/** How long an answer stands: a day's bars move slowly, a problem can start any moment. */
const EVERY = 60_000;
const PROBLEMS_EVERY = 15_000;
/** The most connections of a problem that are read. */
const MOST_KEPT = 5000;

/** The list as it was at one moment. */
export interface Frame {
  readonly rows: readonly Row[];
  /** The end of its period; null for a sample taken as it is. */
  readonly end: number | null;
  readonly incomplete: boolean;
}

export interface Evidence {
  readonly id: number;
  readonly title: string;
  readonly frame: Frame;
}

/** A list of connections, and what it is narrowed to. */
export class LinksState {
  filters = $state.raw<readonly Point[]>([]);
  search = $state('');
  show = $state<Show>('all');
  period = $state<Period>(5);
  order = $state<Order>('recent');
  axis = $state<GroupAxis>('source');
  /** Connections of every network, not only of the one in use. */
  everywhere = $state(false);
  /** Set while the list stands still. */
  frame = $state.raw<Frame | null>(null);
  /** Someone points at the list: what is under the pointer stays. */
  pointed = $state(false);
  /** The object whose details were closed; choosing it again brings them back. */
  private dismissed = $state<string | null>(null);
  private chosen = $state.raw<Row | null>(null);
  /** The record the inspected one is held against. */
  reference = $state.raw<Row | null>(null);
  private readonly standing = new Standing();

  private readonly app: AppState;
  /** A list of a problem's connections stands by itself. */
  readonly evidence: Evidence | null;

  constructor(app: AppState, evidence: Evidence | null = null) {
    this.app = app;
    this.evidence = evidence;
    if (evidence) this.frame = evidence.frame;
  }

  network = $derived.by(() =>
    this.everywhere || this.evidence ? null : (this.app.info?.network?.id ?? null),
  );

  private question = $derived.by(() => {
    const flows = this.app.flows;
    return {
      rows: this.frame ? this.frame.rows : flows.rows,
      troubles: this.app.insight.discovery.troubles,
      end: this.frame ? this.frame.end : (void flows.turn, flows.now() + 1),
      period: this.period,
      filters: this.filters,
      search: this.search,
      show: this.show,
      axis: this.axis,
      order: this.order,
      network: this.network,
    };
  });

  pool = $derived.by(() => pool(this.question));

  /** The rows in the order they show. */
  rows = $derived.by((): readonly Row[] => {
    const { visible } = this.pool;
    const { order } = this;
    if (!isLive(order)) return visible;
    const { flows } = this.app;
    const list = [this.filters.map(pointId).join(), this.search, this.show, this.period, order].join('\n');
    const way = order === 'down' ? 'down' : 'up';
    return this.standing.order(visible, (r) => flows.speed(r)[way], list, Date.now(), this.held);
  });

  /** How many there are on all networks, when this one's list is empty. */
  elsewhere = $derived.by(() =>
    this.network === null || this.pool.totals.all > 0
      ? 0
      : pool({ ...this.question, network: null }).visible.length,
  );

  /** The record that is open: an active one as it is now. */
  inspected = $derived.by(() => {
    const row = this.chosen;
    if (!row || this.frame || row.kind !== 'active') return row;
    return this.app.flows.find(row.key) ?? row;
  });

  primary = $derived(this.reference ?? this.inspected);
  held = $derived(this.pointed || this.primary !== null);

  /** One that went better, to compare the open one with. */
  counterpart = $derived.by(() =>
    this.inspected ? comparable(this.frame?.rows ?? this.app.flows.rows, this.inspected) : null,
  );

  restricted = $derived(this.filters.length > 0 || this.show !== 'all' || this.search.trim() !== '');

  /** The app, site or outbound the list was narrowed to last, for the details below it. */
  subject = $derived.by((): Point | null => {
    const last = this.filters.findLast(
      (f) => (f.axis === 'source' || f.axis === 'site' || f.axis === 'exit') && f.key !== REFUSED,
    );
    return last && pointId(last) !== this.dismissed ? last : null;
  });

  dismissSubject(): void {
    this.dismissed = this.subject && pointId(this.subject);
  }

  chosenOn(axis: Point['axis']): Point | undefined {
    return this.filters.find((f) => f.axis === axis);
  }

  toggle(point: Point): void {
    this.dismissed = null;
    this.close();
    this.filters = this.filters.some((f) => samePoint(f, point))
      ? this.filters.filter((f) => !samePoint(f, point))
      : [...this.filters.filter((f) => f.axis !== point.axis || point.axis === 'group'), point];
  }

  remove(axis: Point['axis']): void {
    this.close();
    this.filters = this.filters.filter((f) => f.axis !== axis);
  }

  /** Narrowed to these and to nothing else. */
  follow(points: readonly Point[], show: Show = 'all'): void {
    this.dismissed = null;
    this.close();
    this.search = '';
    this.show = show;
    this.filters = points;
    const axis = points.at(-1)?.axis;
    if (axis === 'source' || axis === 'site' || axis === 'exit') this.axis = axis;
  }

  /** Back to the whole list. */
  clear(): void {
    this.follow([]);
  }

  select(show: Show): void {
    this.show = show;
    if (show !== 'all' && this.inspected?.status !== show) this.close();
  }

  inspect(row: Row | null): void {
    // The one already held up is not compared with itself.
    this.chosen = row && row.key === this.reference?.key ? null : row;
  }

  compare(other: Row): void {
    const primary = this.primary;
    if (!primary || primary.key === other.key) return;
    this.reference = primary;
    this.chosen = other;
  }

  finishComparison(): void {
    this.chosen ??= this.reference;
    this.reference = null;
  }

  close(): void {
    this.chosen = null;
    this.reference = null;
  }

  get paused(): boolean {
    return this.frame !== null && !this.evidence;
  }

  pause(on: boolean): void {
    if (this.evidence) return;
    const { flows } = this.app;
    this.frame = on ? { rows: flows.rows, end: flows.now() + 1, incomplete: flows.incomplete } : null;
  }
}

export type Span = 'day' | 'days';
const LENGTH: Record<Span, number> = { day: DAY, days: 10 * DAY };
export const SPANS: readonly { value: Span; label: string }[] = [
  { value: 'day', label: tr('24 小时', '24 hours', '24 часа') },
  { value: 'days', label: tr('10 天', '10 days', '10 дней') },
];
/** Quarter hours, or three hours at a time. */
const BARS: Record<Span, number> = { day: 96, days: 80 };

interface Window {
  since: number;
  until: number | null;
}

/** The traffic over time, the problems in it and what moved the most. */
export class Discovery {
  search = $state('');
  span = $state<Span>('day');
  /** Every network when null. */
  network = $state<string | null>(null);
  /** Set only for a problem further back than the span. */
  until = $state<number | null>(null);
  /** What the span was before a problem moved it. */
  private resting: Span | null = null;

  overview = $state.raw<InsightOverview | null>(null);
  apps = $state.raw<readonly InsightOrigin[]>([]);
  sites = $state.raw<readonly InsightSiteUsage[]>([]);
  /** The kernel was asked and has no record to give. */
  unavailable = $state(false);
  problems = $state.raw<readonly InsightProblem[]>([]);
  loaded = $state(false);
  selection = $state<number | null>(null);
  detail = $state.raw<InsightProblemDetail | null>(null);
  /** How many connections of the chosen problem are still kept one by one. */
  kept = $state(0);

  private answered: { question: string; at: number } | null = null;
  private problemsAt = 0;
  private asked = 0;
  private inspected = 0;

  private readonly insight: InsightState;

  constructor(insight: InsightState) {
    this.insight = insight;
  }

  /** Those the user is told of. One too brief or too uncertain for that only marks its site,
   * and leads here from there. */
  listed = $derived.by(() =>
    this.problems.filter((p) => p.level !== 'record_only' || p.id === this.selection),
  );

  found = $derived.by(() => {
    const q = this.search.trim().toLowerCase();
    if (!q) return this.listed;
    const { names } = this.insight;
    return this.listed.filter((p) =>
      [
        title(p, names),
        headline(p, names),
        objectName(p, names),
        p.object.name,
        p.site?.key,
        ...(p.sites ?? []).flatMap((s) => [s.site.name, s.site.key]),
      ].some((t) => t?.toLowerCase().includes(q)),
    );
  });

  /** Those going on that the user can feel. */
  pressing = $derived.by(
    () => this.problems.filter((p) => running(p) && p.level !== 'record_only' && toneOf(p) !== 'note').length,
  );

  /** What the listed problems do to connections and what they are of. */
  troubles = $derived.by(() => new Troubles(this.problems.filter((p) => p.level !== 'record_only')));
  /** By what is only recorded too: to choose another node. */
  private noted = $derived.by(() => new Troubles(this.problems));

  condition(outbound: string): InsightCondition {
    return this.noted.at({ axis: 'exit', key: outbound })?.condition ?? 'fine';
  }

  selected = $derived.by(() => (this.selection === null ? null : this.problem(this.selection)));

  problem(id: number): InsightProblem | null {
    if (this.detail?.problem.id === id) return this.detail.problem;
    return this.problems.find((p) => p.id === id) ?? null;
  }

  find(id: number | null | undefined): InsightProblem | null {
    return this.problems.find((p) => p.id === id && running(p)) ?? null;
  }

  /** What a node is going through. */
  trouble(node: string): InsightProblem | null {
    return (
      this.problems.find((p) => running(p) && p.object.kind === 'node' && p.object.name === node) ?? null
    );
  }

  /** The problem a connection was in. */
  covering(row: Row): InsightProblem | null {
    return this.listed.find((p) => toneOf(p) !== 'note' && covers(p, row)) ?? null;
  }

  /** The nodes that do well while this one does not, and what each takes. */
  measured(besides: string): Map<string, number> {
    const out = new Map<string, number>();
    for (const m of this.trouble(besides)?.measures ?? [])
      if (m.leg === 'node' && m.outbound && m.now_ms != null && !m.slow)
        out.set(m.outbound, Math.min(out.get(m.outbound) ?? Infinity, m.now_ms));
    return out;
  }

  choose(span: Span): void {
    this.resting = null;
    if (span === this.span) return;
    this.span = span;
    this.until = null;
    void this.refresh();
  }

  on(network: string | null): void {
    if (network === this.network) return;
    this.select(null);
    this.network = network;
    this.problems = [];
    this.loaded = false;
    this.problemsAt = 0;
    void this.refresh();
  }

  select(id: number | null): void {
    if (id === this.selection) return;
    this.selection = id;
    this.detail = null;
    this.kept = 0;
    this.inspected++;
    this.follow();
    void this.refresh();
  }

  /** The chart moves to where the chosen problem was, and back when it goes. */
  private follow(): void {
    const p = this.selected;
    if (!p) {
      this.span = this.resting ?? this.span;
      this.resting = null;
      this.until = null;
      return;
    }
    const now = this.insight.now();
    this.resting ??= this.span;
    // A problem that began before the bars do needs the longer view, and one before that a
    // view that ends some days after it.
    if (p.started_ms + LENGTH[this.span] < now || this.until !== null) {
      this.span = p.started_ms + LENGTH.day < now ? 'days' : 'day';
      this.until = p.started_ms + LENGTH.days < now ? Math.min(now, p.last_ms + 4 * DAY) : null;
    }
    void this.inspect();
  }

  again(): void {
    this.answered = null;
    this.problemsAt = 0;
  }

  /** Reads what is due; the bars and the lists only while `showing`. */
  async refresh(showing = this.showing): Promise<void> {
    this.showing = showing;
    await Promise.all([this.loadProblems(), this.loadPage()]);
  }
  private showing = false;

  private window(): Window {
    return { since: (this.until ?? this.insight.now()) - LENGTH[this.span], until: this.until };
  }

  private async loadPage(): Promise<void> {
    const now = Date.now();
    const question = [this.network, this.span, this.until].join();
    if (!this.showing || !this.insight.open) return;
    if (this.answered?.question === question && now < this.answered.at + EVERY) return;
    this.answered = { question, at: now };
    const { since, until } = this.window();
    const range = { network_id: this.network, since_ms: since, until_ms: until };
    const [overview, apps, sites] = await Promise.all([
      this.insight.ask('insight.overview', { ...range, bars: BARS[this.span] }),
      this.insight.ask('insight.origins', { ...range, limit: 100 }),
      this.insight.ask('insight.sites', { ...range, limit: 100 }),
    ]);
    if (question !== [this.network, this.span, this.until].join()) return;
    this.unavailable = !overview;
    if (!overview) {
      // Asked again soon, and not every second.
      this.answered = { question, at: now - EVERY + 5000 };
      return;
    }
    this.overview = overview;
    this.apps = apps?.origins ?? [];
    this.sites = sites?.sites ?? [];
  }

  private async loadProblems(): Promise<void> {
    const now = Date.now();
    if (!this.insight.open || now < this.problemsAt + PROBLEMS_EVERY) return;
    this.problemsAt = now;
    const asked = ++this.asked;
    const answer = await this.insight.ask('insight.problems', { network_id: this.network });
    if (asked !== this.asked) return;
    if (!answer) {
      this.problemsAt = now - PROBLEMS_EVERY + 5000;
      return;
    }
    const first = !this.loaded;
    this.problems = answer.problems;
    this.loaded = true;
    if (this.selection === null) return;
    if (!answer.problems.some((p) => p.id === this.selection)) this.select(null);
    // A page opened on a problem learns only now when it was.
    else if (first) this.follow();
    else await this.inspect();
  }

  private async inspect(): Promise<void> {
    const id = this.selection;
    if (id === null) return;
    const mine = ++this.inspected;
    const detail = await this.insight.ask('insight.problem', { id });
    if (!detail || mine !== this.inspected) return;
    this.detail = detail;
    // The kernel's own count is of every way out at the time.
    const list =
      detail.flows == null
        ? null
        : await this.insight.ask('flows.list', { ...this.page(detail.problem), limit: 1 });
    if (mine === this.inspected) this.kept = list?.total ?? 0;
  }

  /** The connections of a problem, as far as they are kept. */
  private page(p: InsightProblem): Methods['flows.list']['params'] & object {
    return {
      scope: 'closed',
      since_ms: p.started_ms,
      until_ms: (p.ended_ms ?? this.insight.now()) + 1,
      filter: {
        network_id: p.network_id ?? null,
        outbound: p.object.kind === 'node' ? p.object.name : null,
        service: p.object.kind === 'site' ? (p.site?.key ?? p.object.name) : null,
      },
    };
  }

  async connections(p: InsightProblem): Promise<Frame> {
    const { app } = this.insight;
    const { flows, whole } = await app.flows.read(this.page(p), MOST_KEPT, 1000);
    return { rows: flows.map((f) => rowOf(f, `f${f.id}`, app)), end: null, incomplete: !whole };
  }

  /**
   * Who an app of a problem is. The kernel calls each of them an app there, the system's
   * processes too, while everywhere else those are what they are.
   */
  origin(a: InsightAppBytes): Point {
    const known = this.apps.find((o) => o.key === a.key && (o.kind === 'app' || o.kind === 'system'));
    return sourcePoint({ key: a.key, kind: known?.kind ?? a.kind, name: known?.name ?? a.name });
  }
}

/** The last choice made here, to go back from. */
export interface Change {
  readonly group: string;
  readonly from: string;
  readonly to: string;
}

const questionOf = (point: Point, network: string | null): string => `${pointId(point)}\n${network ?? ''}`;

/** The last 24 hours of an app, a site or an outbound, read when it shows, once a minute after and as soon as something can send connections another way. */
export class SubjectReport {
  /** The latest answers: a page gone back to has its own at once. */
  private kept = $state.raw<readonly { question: string; answer: Answer }[]>([]);
  /** The question was asked and the kernel knows nothing of it. */
  empty = $state(false);
  changes = $state.raw<Readonly<Record<string, Change>>>({});
  private asked: { question: string; at: number; turns: number } | null = null;
  private request = 0;

  private readonly insight: InsightState;

  constructor(insight: InsightState) {
    this.insight = insight;
  }

  answer(point: Point, network: string | null): Answer | null {
    const question = questionOf(point, network);
    return this.kept.find((k) => k.question === question)?.answer ?? null;
  }

  again(): void {
    this.asked = null;
  }

  async read(point: Point, network: string | null): Promise<void> {
    const question = questionOf(point, network);
    const now = Date.now();
    const { turns } = this.insight.app;
    const { asked } = this;
    if (!this.insight.open) return;
    if (asked?.question === question && asked.turns === turns && now < asked.at + EVERY) return;
    if (this.asked?.question !== question) this.empty = false;
    this.asked = { question, at: now, turns };
    const request = ++this.request;
    const answer = await this.load(point, network);
    if (request !== this.request) return;
    if (answer)
      this.kept = [{ question, answer }, ...this.kept.filter((k) => k.question !== question)].slice(0, 8);
    this.empty = this.answer(point, network) === null;
  }

  private async load(point: Point, network: string | null): Promise<Answer | null> {
    const { insight } = this;
    if (point.axis === 'site') {
      const detail = await insight.ask('insight.site', { network_id: network, site: point.key });
      return detail && { kind: 'site', detail };
    }
    if (point.axis === 'exit') {
      const [usage, through] = await Promise.all([
        insight.ask('insight.outbound_usage', { network_id: network, outbound: point.key }),
        insight.ask('insight.sites', { limit: 30, network_id: network, outbound: point.key }),
      ]);
      const use = usage?.outbounds.find((o) => o.outbound === point.key);
      return use ? { kind: 'exit', use, curve: usage?.curve ?? null, sites: through?.sites ?? [] } : null;
    }
    const at = point.key.indexOf('/');
    const kind = point.key.slice(0, at) as InsightOrigin['kind'];
    const key = point.key.slice(at + 1);
    const [origins, hours] = await Promise.all([
      insight.ask('insight.origins', { kind, limit: 200, network_id: network, sites: true }),
      kind === 'app' ? insight.ask('insight.apps', { app: key, network }) : null,
    ]);
    const origin = origins?.origins.find((o) => o.key === key);
    return origin ? { kind: 'app', origin, hours: hours?.series ?? [] } : null;
  }

  // --- another way

  /** What was changed here, and still is as it was changed to: the ways back. */
  standing = $derived.by(() =>
    Object.values(this.changes)
      .filter((c) => this.insight.app.selected(c.group) === c.to)
      .sort((a, b) => a.group.localeCompare(b.group)),
  );

  /** The groups whose own choice now is `outbound`, and that someone can change. */
  groups(outbound: string): string[] {
    const { app } = this.insight;
    return Object.entries(app.runtime?.groups ?? {})
      .filter(([name, g]) => g.manual && app.selected(name) === outbound)
      .map(([name]) => name)
      .sort();
  }

  async switchGroup(group: string, from: string, to: string): Promise<void> {
    const { app } = this.insight;
    const done = await app.run(
      () => app.kernel.rpc.call('selector.select', { group, member: to }),
      tr('切换 $1 失败', 'Could not switch $1', 'Не удалось переключить $1', group),
    );
    if (done === undefined) return;
    if (app.runtime) app.runtime.selectors[group] = to;
    const last = this.changes[group];
    const { [group]: _, ...others } = this.changes;
    this.changes =
      last && last.from === to && last.to === from ? others : { ...others, [group]: { group, from, to } };
    this.again();
  }

  /** The temporary rule that sends the site, or its latest connection, another way. */
  reroute(site: SiteKey, live: Live): { id: number; target: string } | null {
    for (const o of this.insight.app.overlays.toReversed()) {
      const target = rerouted(o);
      if (target !== null && (target === site.key || live.latest?.rule.title === REROUTE + target))
        return { id: o.id, target };
    }
    return null;
  }

  async takeBack(overlay: number): Promise<void> {
    const { app } = this.insight;
    await app.run(
      () => app.kernel.rpc.call('overlay.remove', { id: overlay }),
      tr('撤销失败', 'Could not undo', 'Не удалось отменить'),
    );
    this.again();
  }

  /** Sends only this site through `outbound`, by a rule before the one that takes it now. */
  async send(detail: InsightSiteDetail, live: Live, outbound: string, expires: number | null): Promise<void> {
    const { app } = this.insight;
    const config = app.config;
    if (!config) return;
    const { key } = detail.usage.site;
    const name = uniqueRuleName(config.config, REROUTE + key);
    const rule = quickRule(detail.domains.length ? detail.domains : [key], name, { outbound }, true);
    const all = rules(config.config);
    const at = all.findIndex((r) => r.name === live.latest?.rule.title);
    const list = origins(config.config, config.file.config, app.overlays);
    const file = (config.file.config as { rules?: Record<string, unknown>[] } | null)?.rules ?? [];
    // After every rule when it is the default that takes it.
    const change = insertChange(list, file, at < 0 ? list.length : at, rule);
    await app.run(
      () =>
        app.kernel.rpc.call('overlay.add', {
          patch: JSON.stringify(change.overlay),
          note: `${key} → ${outbound}`,
          expires_in_ms: expires,
          base_generation: config.generation,
          connection_policy: 'disconnect',
        }),
      tr('添加规则失败', 'Could not add rule', 'Не удалось добавить правило'),
    );
    this.again();
  }

  /** The outbound for a site to go through instead, when one is known to do better. */
  better(detail: InsightSiteDetail, live: Live): InsightSiteOutbound | null {
    return betterWay(detail, live.usesUdp, (o) => this.insight.app.role(o) === 'direct');
  }

  /** The members of `group` that could stand in for a node: never what goes direct, which is
   * quick and not what the group is for, nor a group that leads to the same node. */
  private others(outbound: string, group: string): string[] {
    const { app } = this.insight;
    return (app.runtime?.groups?.[group]?.members ?? []).filter((m) => {
      const node = app.nodeOf(m);
      return node !== outbound && app.role(node) !== 'direct' && app.role(node) !== 'block';
    });
  }

  /** The same for a node in trouble: another member of `group` that is doing well, by what was
   * measured along with it, else by a test made since. */
  betterNode(outbound: string, group: string): string | null {
    const { app, discovery } = this.insight;
    const condition = discovery.condition(outbound);
    if (condition === 'fine') return null;
    const members = this.others(outbound, group).filter((m) => discovery.condition(app.nodeOf(m)) === 'fine');
    const fastest = (time: (m: string) => number | null | undefined) =>
      members
        .flatMap((m) => {
          const t = time(m);
          return t == null ? [] : [{ m, t }];
        })
        .sort((a, b) => a.t - b.t)[0];
    const measured = discovery.measured(outbound);
    const known = fastest((m) => measured.get(m));
    if (known) return known.m;
    const since = discovery.trouble(outbound)?.started_ms ?? 0;
    const time = (m: string) => {
      const r = app.latency[m];
      return r && r.tested_at_ms >= since ? latencyMs(r) : null;
    };
    const best = fastest(time);
    if (!best) return null;
    const now = time(outbound);
    return condition === 'slow' && now !== null && best.t >= now ? null : best.m;
  }

  /** What to test to find a better way than this node: it and what could stand in for it. */
  candidates(outbound: string): string[] {
    const others = this.groups(outbound).flatMap((g) => this.others(outbound, g));
    return [outbound, ...[...new Set(others)].sort()];
  }
}

/** The pictures of sites, asked for once each and a few at a time. */
class Icons {
  private readonly known = new SvelteMap<string, string | null>();
  private readonly asked = new Set<string>();
  private readonly waiting: string[] = [];
  private busy = 0;

  private readonly insight: InsightState;

  constructor(insight: InsightState) {
    this.insight = insight;
  }

  /** A `data:` address, or null while there is none. */
  get(site: string): string | null {
    return this.known.get(site) ?? null;
  }

  want(site: string): void {
    // A site is a domain; an address or the local network has no picture.
    if (this.asked.has(site) || !/\.[a-z][^.:/]*$/i.test(site)) return;
    if (!this.insight.app.can('insight.icon')) return;
    this.asked.add(site);
    this.waiting.push(site);
    void this.next();
  }

  private async next(): Promise<void> {
    if (this.busy >= 4) return;
    const site = this.waiting.shift();
    if (site === undefined) return;
    this.busy++;
    const icon = await this.insight.ask('insight.icon', { service: site });
    if (icon?.image) this.known.set(site, `data:image/png;base64,${icon.image}`);
    this.busy--;
    void this.next();
  }
}

export class InsightState {
  readonly links: LinksState;
  /** The connections of a problem, or of a subject on a phone, beside the list itself. */
  aside = $state.raw<LinksState | null>(null);
  readonly discovery: Discovery;
  readonly report: SubjectReport;
  readonly icons: Icons;
  /** The destination of the open test, and what came of it. */
  testing = $state.raw<{ target: string; result: Diagnosis | null; error: string | null } | null>(null);

  /** What the last test that got through measured, kept after it is closed. */
  private tested = $state.raw<{ target: string; at: number; way: InsightSiteOutbound } | null>(null);

  readonly app: AppState;

  constructor(app: AppState) {
    this.app = app;
    this.links = new LinksState(app);
    this.discovery = new Discovery(this);
    this.report = new SubjectReport(this);
    this.icons = new Icons(this);
  }

  /** How problems name what they are about. */
  readonly names: Names = {
    network: (id) => (this.app.networks.has(id) ? this.app.networkTitle(id) : null),
    outbound: (name) => this.app.outbound(name),
  };

  /** The kernel's time. */
  now(): number {
    return this.app.flows.now();
  }

  get open(): boolean {
    return this.app.status === 'open';
  }

  /** The answer, or null when there is none: a page keeps what it had and asks again. */
  ask<M extends MethodName>(
    method: M,
    params: Methods[M]['params'] & object,
  ): Promise<Methods[M]['result'] | null> {
    return (this.app.kernel.rpc.call as (m: M, p: unknown) => Promise<Methods[M]['result']>)
      .call(this.app.kernel.rpc, method, params)
      .catch(() => null);
  }

  /** Everything is read again after a reconnect. */
  again(): void {
    this.discovery.again();
    this.report.again();
  }

  live(point: Point, state: LinksState): Live {
    const { flows } = this.app;
    void flows.turn;
    const frame = state.frame;
    return liveOf(
      frame?.rows ?? flows.rows,
      point,
      frame?.end ?? flows.now() + 1,
      state.period,
      state.network,
      this.discovery.troubles,
    );
  }

  answer(point: Point, live: Live, network: string | null): Answer | null {
    const answer = this.report.answer(point, network);
    if (!answer) return null;
    const now = going(answer, live);
    if (now.kind !== 'site') return now;
    const { tested } = this;
    const { test_target, usage } = now.detail;
    return tested?.target === (test_target || usage.site.key) && this.app.now - tested.at < 15 * 60_000
      ? { ...now, detail: withTest(now.detail, tested.way) }
      : now;
  }

  /** An app, a site or an outbound by the name it shows; an address gives only its key. */
  titled(subject: Pick<Point, 'axis' | 'key'>): Point {
    const { axis, key } = subject;
    if (axis === 'exit') return { axis, key, title: this.app.outbound(key) };
    const kept = this.links.filters.find((f) => f.axis === axis && f.key === key);
    if (kept) return this.named(kept);
    const row = this.app.flows.rows.find((r) => (axis === 'site' ? r.site : r.source).key === key);
    if (row) return axis === 'site' ? row.site : row.source;
    if (axis === 'site') return this.named({ axis, key, title: key });
    const [kind, ...rest] = key.split('/');
    const app = this.discovery.apps.find((a) => a.kind === kind && a.key === rest.join('/'));
    return app ? sourcePoint(app) : { axis, key, title: rest.join('/') || key };
  }

  /** A connection that some list has, by its key. */
  found(key: string): Row | null {
    for (const l of [this.aside, this.links])
      for (const r of [l?.inspected, l?.reference]) if (r?.key === key) return r;
    return this.app.flows.find(key) ?? this.aside?.frame?.rows.find((r) => r.key === key) ?? null;
  }

  /** A site by its name where a report has told it; what leads here may know only the domain. */
  named(point: Point): Point {
    if (point.axis !== 'site' || point.title !== point.key) return point;
    const { discovery } = this;
    const told = [
      ...discovery.sites.map((s) => s.site),
      ...discovery.problems.flatMap((p) => [p.site, ...(p.sites ?? []).map((s) => s.site)]),
    ].find((s) => s?.key === point.key && s.name);
    const title = told?.name ?? this.app.flows.rows.find((r) => r.site.key === point.key)?.site.title;
    return title ? { ...point, title } : point;
  }

  /** The point a problem is about, by its name. */
  pointOf(p: InsightProblem): Point | null {
    const point = pointOf(p);
    return point && { ...point, title: objectName(p, this.names) };
  }

  /** Tests whether a destination works now, step by step. */
  async examine(target: string): Promise<void> {
    this.testing = { target, result: null, error: null };
    let answer: { result: Diagnosis | null; error: string | null };
    try {
      answer = { result: await this.app.kernel.rpc.call('diagnose.run', { target }), error: null };
    } catch (e) {
      answer = { result: null, error: e instanceof Error ? e.message : String(e) };
    }
    const way = answer.result?.probe.result?.way;
    if (way) this.tested = { target, at: Date.now(), way };
    if (this.testing?.target === target) this.testing = { target, ...answer };
  }
}
