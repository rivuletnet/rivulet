import { tr } from '../locale';
/* eslint svelte/prefer-svelte-reactivity: off -- these are built anew by what derives them */
// Application state, kept current by events and short polls so that pages render at once
// when switched to, without loading indicators.
import { SvelteMap, SvelteSet } from 'svelte/reactivity';
import { allows, type Session } from '../api/auth';
import type { Kernel } from '../api/kernel';
import { ErrorCode, RpcError, type ConnectionStatus } from '../api/rpc';
import type {
  Conclusion,
  ConclusionEnded,
  CaptureStatus,
  ConfigView,
  ManagedStatus,
  SubscriptionStatus,
  DaemonInfo,
  HistoryEntry,
  Level,
  LogEntry,
  LogLevel,
  MethodName,
  NetworkIdentity,
  Notice,
  OutboundStats,
  Overlay,
  RuntimeState,
  Stats,
  LatencyResult,
  RuleSetStatus,
  TailscaleStatus,
  TrafficPoint,
  TrafficSample,
  Update,
} from '../api/schema.gen';
import { METHOD_LEVELS } from '../api/schema.gen';
import {
  hourlyToday,
  localMidnight,
  peak,
  peakRates,
  rate,
  todayTotals,
  type DayTotals,
  type RatePoint,
  type TrafficRange,
} from '../api/traffic';
import { Catalog, NO_CATALOG, type Role } from '../catalog';
import { modeLabel, outbounds } from '../config-model';
import { actorLabel, overlayTitle, versions, type VersionView } from '../history';
import { eventText, render } from '../log-events';
import {
  applyConclusion,
  headline,
  panelPlaces,
  tone as conclusionTone,
  when,
  type Names,
} from '../conclusions';
import * as text from '../text';
import { loadSchemaText } from '../schema';
import { WORDS } from '../words';
import { applyUpdate } from '../tailscale';
import { captureActivity, type CaptureWay } from '../capture';
import { groupSwitchText, importedNodes } from '../groups';
import { downloadRefused, managedFailureText } from '../sources';
import { networkName } from '../networks';
import type { LogEvent } from '../log-events';
import { FlowStore } from './flows.svelte';
import { InsightState } from './insight.svelte';

export type ActivityTone = 'accent' | 'overlay' | 'reject' | 'danger' | 'muted';

export interface Activity {
  key: string;
  t: number;
  tone: ActivityTone;
  text: string;
  who: string;
  /** Configuration generation in effect when it happened. */
  generation: number | null;
  /** A conclusion's line: when it held, `10:16–` or `09:40–09:58`. */
  span?: string;
}

export interface Toast {
  id: number;
  text: string;
  tone: 'info' | 'danger';
  undo?: { made: number } & (
    { before: number; restore?: Overlay } | { remove: number } | { restore: Overlay }
  );
}

const LOG_RING = 2000;
const TURNS_WAYS: ReadonlySet<Notice['kind']> = new Set<Notice['kind']>([
  'selector_changed',
  'group_switched',
  'mode_changed',
  'network_changed',
  'config_applied',
  'rule_set_updated',
  'subscription_updated',
  'overlay_added',
  'overlay_removed',
  'overlay_expired',
  'overlay_invalidated',
]);
const MINUTE = 60_000;
const QUARTER = 15 * MINUTE;

/**
 * Adds a second's bytes to the running interval of a coarser series, starting a new
 * interval when the second falls past the last one, and drops points older than `keep`.
 * Each interval keeps its fastest second. A running interval read from the kernel carries the
 * time it had run then; from here on it spans `step`, so its rate is its bytes over the time
 * it has run now (`rate`), not over the time it had run when it was read.
 */
export function accumulate(
  points: TrafficPoint[],
  second: TrafficPoint,
  step: number,
  keep: number,
): TrafficPoint[] {
  const start = Math.floor(second.time_ms / step) * step;
  const last = points.at(-1);
  const fast = peakRates(second);
  let next: TrafficPoint[];
  if (last && last.time_ms === start) {
    next = [
      ...points.slice(0, -1),
      {
        ...last,
        partial: true,
        interval_ms: step,
        downloaded_bytes: last.downloaded_bytes + second.downloaded_bytes,
        uploaded_bytes: last.uploaded_bytes + second.uploaded_bytes,
        peak_download_rate: Math.max(last.peak_download_rate ?? 0, fast.down),
        peak_upload_rate: Math.max(last.peak_upload_rate ?? 0, fast.up),
      },
    ];
  } else if (!last || last.time_ms < start) {
    next = [
      ...points.map((p) => (p.partial ? { ...p, partial: false, interval_ms: step } : p)),
      {
        time_ms: start,
        interval_ms: step,
        partial: true,
        downloaded_bytes: second.downloaded_bytes,
        uploaded_bytes: second.uploaded_bytes,
        peak_download_rate: fast.down,
        peak_upload_rate: fast.up,
      },
    ];
  } else return points;
  return next.filter((p) => p.time_ms > second.time_ms - keep);
}

function push<T>(list: T[], item: T, max: number): T[] {
  const next = [item, ...list];
  return next.length > max ? next.slice(0, max) : next;
}

/** `配置已应用：新增 3 个节点`: the change itself when there is one, else the title. */
function versionText(v: VersionView): string {
  return tr('配置已应用：$1', 'Configuration applied: $1', 'Конфигурация применена: $1', v.detail ?? v.what);
}

export class AppState {
  readonly kernel: Kernel;
  session = $state<Session | null>(null);
  status = $state<ConnectionStatus>('stopped');
  attempts = $state(0);
  /** True once the first full load finished. */
  ready = $state(false);
  now = $state(Date.now());

  info = $state<DaemonInfo | null>(null);
  /** The networks the kernel remembers, by identifier (`network.list`). */
  networks = new SvelteMap<string, NetworkIdentity>();
  /** The panel build the daemon served when this page loaded. */
  private loadedBuild: string | null | undefined = undefined;
  /** The daemon now serves other panel files: this page runs outdated code. */
  outdated = $state(false);
  config = $state<ConfigView | null>(null);
  /** Component types as the kernel's schema describes them; loaded with the configuration. */
  catalog = $state<Catalog>(NO_CATALOG);
  runtime = $state<RuntimeState | null>(null);
  /**
   * Counts what the kernel did that can send connections another way: a group uses another member,
   * the rules, the mode or the network changed. What it said of ways before is old.
   */
  turns = $state(0);
  stats = $state<Stats | null>(null);
  history = $state<HistoryEntry[]>([]);
  flows: FlowStore;
  insight: InsightState;
  activity = $state<Activity[]>([]);

  /** Raw samples: per second (last minute), per minute (last hour), per quarter hour (48 hours). */
  seconds = $state<TrafficPoint[]>([]);
  minutes = $state<TrafficPoint[]>([]);
  quarters = $state<TrafficPoint[]>([]);
  /** Newest first. */
  logs = $state<LogEntry[]>([]);
  /** Last latency test of each outbound, by tag; from `state.get`, then events. */
  latency = $state<Record<string, LatencyResult>>({});
  /** Outbounds being measured right now. */
  testing = new SvelteSet<string>();
  /** Rule sets, kept current by `rule_set_updated` and warnings. */
  ruleSets = $state<RuleSetStatus[]>([]);
  ruleSetsUpdating = new SvelteSet<string>();
  /** Tailscale endpoints, kept current by `tailscale_status` events. */
  tailscale = $state<TailscaleStatus[]>([]);
  /** Device capture (`capture.get`), replaced by `capture_changed`; null when unavailable. */
  capture = $state<CaptureStatus | null>(null);
  /** The latest capture change came from outside Rivulet. */
  captureExternal = $state(false);
  /** Capture switches being changed, with the value asked for. */
  capturePending = new SvelteMap<CaptureWay, boolean>();
  /** The kernel's conclusions that hold now (`conclusions.list`), kept by their events. */
  conclusions = $state<Conclusion[]>([]);
  /** Node subscriptions, reread on their events. */
  subscriptions = $state<SubscriptionStatus[]>([]);
  subscriptionsUpdating = new SvelteSet<string>();
  /** The provider of a managed configuration; null when the configuration is the user's own. */
  managed = $state<ManagedStatus | null>(null);
  managedBusy = $state(false);
  /** Least severe level the daemon keeps, and how many entries. */
  logLevel = $state<LogLevel>('info');
  logCapacity = $state(0);
  /** Whether `logs.read` may have entries older than the oldest one loaded. */
  olderLogs = $state(true);

  toasts = $state<Toast[]>([]);
  undoing = $state(false);

  private nextToast = 1;
  private timers: ReturnType<typeof setInterval>[] = [];
  private offs: (() => void)[] = [];
  private refreshTimer: ReturnType<typeof setTimeout> | null = null;
  /** Newest generation already in the activity list. */
  private announced = 0;

  constructor(kernel: Kernel) {
    this.kernel = kernel;
    this.flows = new FlowStore(kernel, this, () => this.info?.network?.id ?? null);
    this.insight = new InsightState(this);
  }

  // --- derived views

  me = $derived(this.session?.username ?? null);
  versions = $derived<VersionView[]>(versions(this.history, this.session?.username ?? null));
  overlays = $derived(this.config?.overlays ?? []);
  outbounds = $derived(outbounds(this.config?.config, this.catalog));
  /** Selector groups, in the configuration's order. */
  groups = $derived(this.outbounds.filter((o) => o.role === 'group'));
  traffic = $derived<RatePoint[]>(this.seconds.map((p) => rate(p, this.now)));
  trafficHour = $derived<RatePoint[]>(this.minutes.map((p) => rate(p, this.now)));
  trafficDay = $derived<RatePoint[]>(hourlyToday(this.quarters, this.now));
  today = $derived<DayTotals>(todayTotals(this.quarters, this.now));
  /** Traffic and active flows per outbound, from `stats.get`. */
  private outboundStats = $derived(new SvelteMap((this.stats?.outbounds ?? []).map((o) => [o.name, o])));
  /** Those of one outbound; `stats.get` leaves out the ones that carried nothing. */
  statsOf(name: string): OutboundStats | undefined {
    if (!this.stats) return undefined;
    return this.outboundStats.get(name) ?? { name, active_flows: 0, downloaded_bytes: 0, uploaded_bytes: 0 };
  }

  private roles = $derived(new Map(this.outbounds.map((o) => [o.name, o.role])));
  /** Subscriptions' nodes by tag, which the configuration does not describe. */
  imported = $derived(importedNodes(this.runtime));

  role(outbound: string): Role | undefined {
    return this.roles.get(outbound);
  }

  /** What a member of a group shows: a subscription's node by the name it has there. */
  memberName = (tag: string): string => this.imported.get(tag)?.shown ?? tag;

  /** An outbound by the name it shows. */
  outbound(name: string): string {
    return this.role(name) === 'direct' ? WORDS.direct : this.memberName(name);
  }

  /** What a group chooses now. */
  selected(group: string): string | null {
    return this.runtime?.selectors[group] ?? this.runtime?.groups?.[group]?.tcp ?? null;
  }

  /** The node a member leads to, through the groups in between. */
  nodeOf(member: string): string {
    const seen = new Set<string>();
    let at = member;
    while (!seen.has(at)) {
      seen.add(at);
      const next = this.selected(at);
      if (next === null) break;
      at = next;
    }
    return at;
  }

  /** Whether the signed-in account may call `method`. */
  can(method: MethodName): boolean {
    return !this.session || allows(this.session.level, METHOD_LEVELS[method]);
  }

  levelAllows(level: Level): boolean {
    return !this.session || allows(this.session.level, level);
  }

  // --- lifecycle

  start(session: Session): void {
    this.session = session;
    const { rpc } = this.kernel;
    this.offs.push(
      rpc.onStatus((s) => {
        this.status = s;
        this.attempts = rpc.attempts;
      }),
      rpc.onOpen(() => void this.resync()),
      rpc.onEvent((u) => this.onUpdate(u)),
    );
    this.timers.push(
      setInterval(() => {
        this.now = Date.now();
        this.flows.tick();
      }, 1000),
      setInterval(() => void this.poll(), 1000),
      // The live samples keep the coarse series current; reread them now and then.
      setInterval(() => void this.loadTraffic(['minute']), MINUTE),
      setInterval(() => void this.loadTraffic(['quarter_hour']), 5 * MINUTE),
    );
    rpc.start();
  }

  stop(): void {
    this.kernel.rpc.stop();
    for (const off of this.offs) off();
    for (const t of this.timers) clearInterval(t);
    this.offs = [];
    this.timers = [];
  }

  toast(text: string, tone: Toast['tone'] = 'info', undo?: Toast['undo']): void {
    const id = this.nextToast++;
    if (undo) this.toasts = this.toasts.filter((t) => !t.undo);
    this.toasts = [...this.toasts, { id, text, tone, undo }];
    setTimeout(
      () => (this.toasts = this.toasts.filter((t) => t.id !== id)),
      undo ? 12000 : tone === 'danger' ? 6000 : 3000,
    );
  }

  async undo(t: Toast) {
    if (this.undoing || !t.undo || !this.toasts.includes(t)) return;
    this.undoing = true;
    this.toasts = this.toasts.filter((x) => x.id !== t.id);
    try {
      await this.restore(t.undo);
    } finally {
      this.undoing = false;
    }
  }

  private async restore(undo: NonNullable<Toast['undo']>) {
    const { rpc } = this.kernel;
    // File rollback deliberately leaves overlays alone. Undo a new overlay
    // by id, and put a revoked one back only until its original expiry.
    const ok = await this.run(
      async () => {
        if ('remove' in undo) return rpc.call('overlay.remove', { id: undo.remove });
        let generation = undo.made;
        if ('before' in undo) {
          let before = undo.before;
          if (before === 0) {
            // The first write records the original file immediately before the new version.
            const history = await rpc.call('config.history');
            const index = history.findIndex((entry) => entry.generation === undo.made);
            const previous = history[index - 1];
            if (!previous)
              throw Error(
                tr('找不到修改前的版本', 'Previous version not found', 'Предыдущая версия не найдена'),
              );
            before = previous.generation;
          }
          const result = await rpc.call('config.rollback', {
            generation: before,
            base_generation: generation,
            connection_policy: 'disconnect',
          });
          generation = result.generation;
        }
        const old = undo.restore;
        if (old) {
          const remaining = old.expires_at_ms == null ? null : old.expires_at_ms - Date.now();
          if (remaining !== null && remaining <= 0)
            throw Error(
              tr('临时规则已到期', 'Temporary rule expired', 'Срок действия временного правила истёк'),
            );
          await rpc.call('overlay.add', {
            patch: JSON.stringify(old.ops),
            note: old.note,
            expires_in_ms: remaining,
            base_generation: generation,
            connection_policy: old.connection_policy,
          });
        }
        return true;
      },
      tr('撤销失败', 'Could not undo', 'Не удалось отменить'),
    );
    if (!ok) return;
    // The change notification can arrive after the next click. Read the restored
    // version before another rule editor can capture its base.
    if (this.config) {
      const view = await this.run(
        () => rpc.config(),
        tr('刷新配置失败', 'Could not refresh configuration', 'Не удалось обновить конфигурацию'),
      );
      if (view && view.generation >= this.config.generation) this.config = view;
    }
    this.toast(text.reason['change.undone'] ?? '');
  }

  /** Runs an operation and reports failure as a toast; returns undefined on failure. */
  async run<T>(op: () => Promise<T>, failure: string): Promise<T | undefined> {
    try {
      return await op();
    } catch (e) {
      const why =
        e instanceof RpcError && e.code === ErrorCode.Forbidden
          ? tr(
              '这个账号的操作级别不够',
              'Your account lacks permission for this operation',
              'У вашей учётной записи недостаточно прав',
            )
          : e instanceof Error
            ? e.message
            : String(e);
      this.toast(tr('$1：$2', '$1: $2', '$1: $2', failure, why), 'danger');
      return undefined;
    }
  }

  // --- loading

  private setInfo(info: DaemonInfo): void {
    this.info = info;
    const build = info.build ?? null;
    if (this.loadedBuild === undefined) this.loadedBuild = build;
    else if (build !== this.loadedBuild) this.outdated = true;
  }

  private async resync(): Promise<void> {
    const { rpc } = this.kernel;
    try {
      const [info, config, runtime, stats, history, schema] = await Promise.all([
        rpc.call('daemon.info'),
        rpc.config(),
        rpc.state(),
        rpc.call('stats.get'),
        rpc.call('config.history'),
        this.schema(),
      ]);
      this.setInfo(info);
      if (this.catalog === NO_CATALOG) this.catalog = new Catalog(schema);
      this.config = config;
      this.runtime = runtime;
      this.latency = { ...runtime.latency };
      this.stats = stats;
      this.history = history;
      this.insight.again();
      await Promise.all([
        this.loadRuleSets(),
        this.flows.load(),
        this.loadTraffic(['second', 'minute', 'quarter_hour']),
        this.loadLogs(),
        this.loadTailscale(),
        this.loadCapture(),
        this.loadSources(),
        this.loadNetworks(),
        this.loadConclusions(),
      ]);
      if (!this.ready) {
        this.seedActivity();
        for (const c of this.conclusions) this.conclusionActivity(c);
      }
      this.ready = true;
    } catch {
      // The connection status already tells the user; the next open retries.
    }
  }

  private async loadConclusions(): Promise<void> {
    // Kernels before `conclusions.list` hold none.
    this.conclusions = await this.kernel.rpc.call('conclusions.list', {}).catch(() => []);
  }

  /** How conclusions name what their args only identify. */
  names: Names = { network: (id) => this.networkTitle(id) };

  /** A network's name, by its identifier. */
  networkTitle(id: string): string {
    const n = this.networks.get(id);
    return n ? networkName(n) : id;
  }

  /** A conclusion's line in 最近, one per conclusion: added when it starts, kept up as it changes. */
  private conclusionActivity(c: Conclusion | ConclusionEnded): void {
    const ended = 'ended_ms' in c;
    const key = `c:${c.key}:${c.since_ms}`;
    const shown = panelPlaces(c, ended).includes('recent');
    const prior = this.activity.find((a) => a.key === key);
    if (!shown) {
      if (prior) this.activity = this.activity.filter((a) => a !== prior);
      return;
    }
    const row: Activity = {
      key,
      t: prior?.t ?? c.since_ms,
      tone: conclusionTone(c, ended) === 'orange' ? 'reject' : 'muted',
      text: headline(c, this.names),
      who: text.objectKind[c.object.kind] ?? c.object.kind,
      generation: prior?.generation ?? this.generation,
      span: when(c),
    };
    this.activity = prior
      ? this.activity.map((a) => (a === prior ? row : a))
      : [...this.activity, row].sort((a, b) => b.t - a.t).slice(0, 50);
  }

  private async loadNetworks(): Promise<void> {
    // Kernels before `network.list` name only the current network.
    const list = await this.kernel.rpc.call('network.list').catch(() => []);
    this.networks.clear();
    for (const n of list) this.networks.set(n.id, n);
  }

  /** Takes a network as the kernel gives it now. */
  private networkSeen(n: NetworkIdentity): void {
    this.networks.set(n.id, n);
    if (this.info?.network?.id === n.id) this.info.network = n;
  }

  /** The current network's name, if the device is on one. */
  get networkLabel(): string | null {
    const n = this.info?.network;
    return n ? networkName(n) : null;
  }

  /** `event` with its networks named as the kernel names them now. */
  namedNetworks(event: LogEvent): LogEvent {
    if (!event.parts.some((p) => typeof p !== 'string' && p.link.kind === 'network')) return event;
    const parts = event.parts.map((p) => {
      if (typeof p === 'string' || p.link.kind !== 'network') return p;
      const n = this.networks.get(p.link.name);
      return n ? { ...p, text: networkName(n) } : p;
    });
    return { ...event, parts };
  }

  /** Every Tailscale endpoint's status; none when the configuration has no endpoint. */
  private schemaRequest: Promise<unknown> | null = null;
  /** The configuration's JSON Schema (`config.schema`), asked once per page. */
  schema(): Promise<unknown> {
    this.schemaRequest ??= Promise.all([this.kernel.rpc.call('config.schema', {}), loadSchemaText()])
      .then(([schema]) => schema)
      .catch((e: unknown) => {
        this.schemaRequest = null;
        throw e;
      });
    return this.schemaRequest;
  }

  /** Rule sets with their sources and update state. */
  async loadRuleSets(): Promise<void> {
    this.ruleSets = await this.kernel.rpc.call('rule_set.list', {});
  }

  /** Checks rule sets now: the given ones, or all of them. */
  async updateRuleSets(names: string[] = []): Promise<void> {
    const mark = names.length ? names : this.ruleSets.map((r) => r.name);
    for (const t of mark) this.ruleSetsUpdating.add(t);
    try {
      const updated = await this.kernel.rpc.call('rule_set.update', { names });
      this.ruleSets = this.ruleSets.map((r) => updated.find((u) => u.name === r.name) ?? r);
    } finally {
      for (const t of mark) this.ruleSetsUpdating.delete(t);
    }
  }

  /**
   * Outbounds a test of `tags` measures: selectors stand for their members,
   * recursively, as the kernel expands them; empty means every selector's members.
   */
  expandTest(tags: readonly string[]): string[] {
    const members = Object.fromEntries(
      Object.entries(this.runtime?.groups ?? {})
        .filter(([, g]) => g.manual)
        .map(([name, g]) => [name, g.members]),
    );
    const roots = tags.length ? tags : Object.keys(members);
    const out: string[] = [];
    const seen: string[] = [];
    const visit = (t: string) => {
      if (seen.includes(t)) return;
      seen.push(t);
      if (members[t]) members[t].forEach(visit);
      else out.push(t);
    };
    roots.forEach(visit);
    return out;
  }

  /**
   * Tests outbounds now. Each result arrives as a `latency_tested` event while the
   * others are still being measured; the reply closes the ones still open.
   */
  async testLatency(tags: readonly string[] = []): Promise<void> {
    const targets = this.expandTest(tags);
    for (const t of targets) this.testing.add(t);
    try {
      const results = await this.kernel.rpc.call('outbounds.test', { outbounds: [...tags] });
      for (const r of results) this.latency[r.outbound] = r;
    } finally {
      for (const t of targets) this.testing.delete(t);
    }
  }

  /** Device capture; kernels and platforms without it leave the switches out. */
  private async loadCapture(): Promise<void> {
    try {
      this.capture = await this.kernel.rpc.call('capture.get', {});
    } catch {
      this.capture = null;
    }
  }

  /** Turns one way of capturing on or off; the kernel changes only that one. */
  async setCapture(way: CaptureWay, on: boolean): Promise<void> {
    this.capturePending.set(way, on);
    try {
      this.capture = await this.kernel.rpc.call('capture.set', { [way]: on });
      this.captureExternal = false;
    } finally {
      this.capturePending.delete(way);
    }
  }

  /** Subscriptions and the managed configuration's provider. */
  async loadSources(): Promise<void> {
    const { rpc } = this.kernel;
    const [subscriptions, managed] = await Promise.all([
      rpc.call('subscription.list', {}).catch(() => [] as SubscriptionStatus[]),
      rpc.call('managed.status', {}).catch(() => null),
    ]);
    this.subscriptions = subscriptions;
    this.managed = managed;
  }

  /** Downloads a subscription now; its new status replaces the old one. */
  async updateSubscription(name: string): Promise<void> {
    this.subscriptionsUpdating.add(name);
    try {
      const s = await this.kernel.rpc.call('subscription.update', { name });
      this.subscriptions = this.subscriptions.map((x) => (x.name === name ? s : x));
    } finally {
      this.subscriptionsUpdating.delete(name);
    }
  }

  /** Checks the provider of the managed configuration now. */
  async updateManaged(): Promise<void> {
    this.managedBusy = true;
    try {
      this.managed = await this.kernel.rpc.call('managed.update', {});
    } finally {
      this.managedBusy = false;
    }
  }

  /** Writes the provider's sections into the file; the configuration stops being managed. */
  async takeover(): Promise<void> {
    this.managedBusy = true;
    try {
      await this.kernel.rpc.call('config.takeover', {
        base_generation: this.config?.generation ?? null,
        actor: null,
      });
      this.managed = await this.kernel.rpc.call('managed.status', {});
    } finally {
      this.managedBusy = false;
    }
  }

  private async loadTailscale(): Promise<void> {
    this.tailscale = await this.kernel.rpc.call('tailscale.status', {});
  }

  /** Asks an endpoint to log in now; the status that comes back may carry the login URL. */
  async tailscaleLogin(name: string): Promise<void> {
    const status = await this.kernel.rpc.call('tailscale.login', { name });
    this.setTailscale(status);
  }

  private setTailscale(status: TailscaleStatus): void {
    const at = this.tailscale.findIndex((t) => t.name === status.name);
    this.tailscale = at < 0 ? [...this.tailscale, status] : this.tailscale.with(at, status);
  }

  async loadTraffic(which: ('second' | 'minute' | 'quarter_hour')[]): Promise<void> {
    const { rpc } = this.kernel;
    // Quarter hours from local midnight (at most a day and a quarter back across DST).
    const since = (r: string) => (r === 'quarter_hour' ? Date.now() - 26 * 3_600_000 : null);
    await Promise.all(
      which.map(async (resolution) => {
        const h = await rpc.call('traffic.history', { resolution, since_ms: since(resolution) });
        if (resolution === 'second') this.seconds = h.points;
        else if (resolution === 'minute') this.minutes = h.points;
        else this.quarters = h.points;
      }),
    );
  }

  private async loadLogs(): Promise<void> {
    const list = await this.kernel.rpc.call('logs.read', { limit: 1000 });
    this.logLevel = list.level;
    this.logCapacity = list.capacity;
    this.logs = [...list.entries].reverse();
    this.olderLogs = list.entries.length >= 1000;
  }

  /** Level the daemon started with, once known from a `logs.set_level` reply. */
  logDefault = $state<LogLevel | null>(null);

  /** Changes the level the daemon keeps; `null` returns to the one it started with. */
  async setLogLevel(level: LogLevel | null): Promise<void> {
    const r = await this.kernel.rpc.call('logs.set_level', { level });
    this.logLevel = r.level;
    this.logDefault = r.default;
  }

  /** Pages back through the daemon's log buffer. */
  async loadOlderLogs(): Promise<void> {
    const oldest = this.logs.at(-1);
    if (!oldest) return;
    const list = await this.kernel.rpc.call('logs.read', { limit: 500, before_seq: oldest.seq });
    this.logs = [...this.logs, ...[...list.entries].reverse()];
    this.olderLogs = list.entries.length >= 500;
  }

  private scheduleRefresh(): void {
    if (this.refreshTimer) return;
    this.refreshTimer = setTimeout(async () => {
      this.refreshTimer = null;
      const { rpc } = this.kernel;
      try {
        const [info, config, runtime, history] = await Promise.all([
          rpc.call('daemon.info'),
          rpc.config(),
          rpc.state(),
          rpc.call('config.history'),
        ]);
        this.setInfo(info);
        this.config = config;
        this.runtime = runtime;
        this.history = history;
        this.flows.rename();
        this.announceVersions();
      } catch {
        // Retried by the next event or reconnect.
      }
    }, 80);
  }

  private async poll(): Promise<void> {
    if (this.status !== 'open') return;
    try {
      this.stats = await this.kernel.rpc.call('stats.get');
    } catch {
      // The next second tries again.
    }
  }

  private onTraffic(sample: TrafficSample): void {
    const p = sample.point;
    this.seconds = [...this.seconds, p].filter((x) => x.time_ms > p.time_ms - MINUTE);
    this.minutes = accumulate(this.minutes, p, MINUTE, 60 * MINUTE);
    this.quarters = accumulate(this.quarters, p, QUARTER, 48 * 3_600_000);
    this.flows.traffic(sample);
  }

  trafficFor(range: TrafficRange): RatePoint[] {
    return range === 'minute' ? this.traffic : range === 'hour' ? this.trafficHour : this.trafficDay;
  }

  /** The fastest second in the range: the last minute's seconds, the last hour's minutes, or
   * today's quarter hours. */
  peakFor(range: TrafficRange): { down: number; up: number } {
    if (range === 'minute') return peak(this.seconds);
    if (range === 'hour') return peak(this.minutes);
    const midnight = localMidnight(this.now);
    return peak(this.quarters.filter((p) => p.time_ms >= midnight));
  }

  // --- events

  private onUpdate(u: Update): void {
    if ('lost' in u) {
      void this.resync();
      return;
    }
    if ('event' in u) this.onEvent(u.event);
  }

  private generation: number | null = null;

  private addActivity(
    a: Omit<Activity, 'key' | 't' | 'generation'> & { t?: number; generation?: number | null },
  ): void {
    const t = a.t ?? Date.now();
    this.activity = push(
      this.activity,
      { ...a, t, generation: a.generation ?? this.generation, key: `${t}-${Math.random()}` },
      50,
    );
  }

  private onEvent(e: Notice): void {
    this.generation = e.generation;
    // An event from a generation the panel has not loaded means it missed the change.
    if (this.config && e.generation > this.config.generation && e.kind !== 'traffic' && e.kind !== 'log') {
      this.scheduleRefresh();
    }
    if (TURNS_WAYS.has(e.kind)) this.turns++;
    switch (e.kind) {
      case 'traffic':
        this.onTraffic(e.data);
        break;
      case 'tailscale_status': {
        const update = e.data;
        this.setTailscale(
          applyUpdate(
            this.tailscale.find((t) => t.name === update.name),
            update,
          ),
        );
        break;
      }
      case 'log':
        this.logs = push(this.logs, e.data, LOG_RING);
        break;
      case 'flow_opened':
        this.flows.opened(e.data);
        break;
      case 'flow_closed':
        this.flows.closed(e.data);
        break;
      case 'flow_rejected':
        this.flows.rejected(e.data, e.generation);
        break;
      case 'config_applied':
        this.scheduleRefresh();
        void this.loadSources().catch(() => undefined);
        break;
      case 'selector_changed':
        if (this.runtime) this.runtime.selectors[e.data.group] = e.data.member;
        this.addActivity({
          tone: 'accent',
          text: tr('$1 切换到 $2', '$1 switched to $2', '$1: выбран узел $2', e.data.group, e.data.member),
          who: WORDS.node,
        });
        break;
      case 'overlay_added':
        this.addActivity({
          tone: 'overlay',
          text: tr('临时修改：$1', 'Temporary change: $1', 'Временное изменение: $1', overlayTitle(e.data)),
          who: actorLabel(e.data.actor, this.me, e.data.account),
        });
        this.scheduleRefresh();
        break;
      case 'overlay_removed':
        this.addActivity({
          tone: 'muted',
          text: tr(
            '撤销临时修改：$1',
            'Undid temporary change: $1',
            'Отменено временное изменение: $1',
            overlayTitle(e.data),
          ),
          who: WORDS.overlays,
        });
        this.scheduleRefresh();
        break;
      case 'overlay_expired':
        this.addActivity({
          tone: 'muted',
          text: tr(
            '临时修改到期：$1',
            'Temporary change expired: $1',
            'Истекло временное изменение: $1',
            overlayTitle(e.data),
          ),
          who: tr('自动', 'Automatic', 'Авто'),
        });
        this.scheduleRefresh();
        break;
      case 'overlay_invalidated':
        this.addActivity({
          tone: 'reject',
          text: tr(
            '临时修改失效：$1（$2）',
            'Temporary change invalidated: $1 ($2)',
            'Временное изменение недействительно: $1 ($2)',
            overlayTitle(e.data.overlay),
            e.data.reason,
          ),
          who: tr('自动', 'Automatic', 'Авто'),
        });
        this.scheduleRefresh();
        break;
      case 'rule_set_updated':
        this.addActivity({
          tone: 'muted',
          text: text.fill(text.event.rule_set_updated ?? '', { tag: e.data }),
          who: tr('自动', 'Automatic', 'Авто'),
        });
        void this.loadRuleSets().catch(() => undefined);
        break;
      case 'latency_tested':
        this.latency[e.data.outbound] = e.data;
        this.testing.delete(e.data.outbound);
        break;
      case 'component_error':
        // Over HTTP the message is the category already; prefer the category, it never
        // quotes credentials.
        this.addActivity({
          tone: 'danger',
          text: tr(
            '$1 出错：$2',
            '$1 failed: $2',
            'Ошибка $1: $2',
            e.data.name,
            e.data.category ?? e.data.message,
          ),
          who: tr('组件', 'Component', 'Компонент'),
        });
        break;
      case 'component_rebuilt':
        this.addActivity({
          tone: 'muted',
          text: tr('重建 $1：$2', 'Rebuilt $1: $2', 'Пересоздано $1: $2', e.data.name, e.data.reason),
          who: tr('自动', 'Automatic', 'Авто'),
        });
        break;
      case 'rule_set_failed': {
        if (e.data.fallback === 'cached' && downloadRefused(e.data.code)) {
          void this.loadRuleSets().catch(() => undefined);
          break;
        }
        const meanwhile = {
          cached: tr('继续用缓存的版本', 'using the cached version', 'используется версия из кеша'),
          previous: tr('继续用之前的内容', 'keeping previous content', 'сохранено прежнее содержимое'),
          empty: tr('暂时为空', 'empty for now', 'пока пусто'),
        }[e.data.fallback];
        this.addActivity({
          tone: 'reject',
          text: tr(
            '规则集 $1 更新失败：$2，$3',
            'Rule set $1 failed to update: $2, $3',
            'Не удалось обновить набор правил $1: $2, $3',
            e.data.name,
            e.data.error,
            meanwhile,
          ),
          who: tr('自动', 'Automatic', 'Авто'),
        });
        void this.loadRuleSets().catch(() => undefined);
        break;
      }
      case 'capture_changed': {
        this.capture = e.data.status;
        this.captureExternal = e.data.external;
        const text = captureActivity(e.data.status, e.data.external);
        if (text)
          this.addActivity({
            tone: 'reject',
            text,
            who: tr('改成自定义', 'Switched to custom', 'Переход на собственную конфигурацию'),
          });
        break;
      }
      case 'group_switched': {
        const g = this.runtime?.groups?.[e.data.group];
        if (g) {
          if (e.data.network === 'udp') g.udp = e.data.member ?? null;
          else g.tcp = e.data.member ?? null;
        }
        this.addActivity({
          tone: 'accent',
          text: groupSwitchText(e.data, this.memberName),
          who: tr('自动', 'Automatic', 'Авто'),
        });
        break;
      }
      case 'subscription_updated':
        this.addActivity({
          tone: 'muted',
          text: text.fill(text.event.subscription_updated ?? '', { name: e.data.name }),
          who: tr('自动', 'Automatic', 'Авто'),
        });
        void this.loadSources().catch(() => undefined);
        break;
      case 'subscription_failed':
        if (e.data.fallback === 'cached' && downloadRefused(e.data.code)) {
          void this.loadSources().catch(() => undefined);
          break;
        }
        this.addActivity({
          tone: 'reject',
          text: tr(
            '订阅 $1 更新失败：$2',
            'Subscription $1 failed to update: $2',
            'Не удалось обновить подписку $1: $2',
            e.data.name,
            e.data.error,
          ),
          who: tr('自动', 'Automatic', 'Авто'),
        });
        void this.loadSources().catch(() => undefined);
        break;
      case 'managed_failed':
        if (this.managed?.updated_at_ms != null && downloadRefused(e.data.code)) {
          void this.loadSources().catch(() => undefined);
          break;
        }
        this.addActivity({
          tone: 'reject',
          text: tr('配置$1', 'Configuration $1', 'Конфигурация: $1', managedFailureText(e.data, this.now)),
          who: tr('自动', 'Automatic', 'Авто'),
        });
        void this.loadSources().catch(() => undefined);
        break;
      case 'managed_pending':
        void this.loadSources().catch(() => undefined);
        break;
      case 'mode_changed':
        if (this.runtime) this.runtime.mode = e.data.mode;
        this.addActivity({
          tone: 'accent',
          text: tr(
            '模式从$1切换到$2',
            'Mode changed from $1 to $2',
            'Режим изменён с «$1» на «$2»',
            modeLabel(e.data.previous),
            modeLabel(e.data.mode),
          ),
          who: tr('模式', 'Mode', 'Режим'),
        });
        break;
      case 'network_changed':
        if (this.info) this.info.network = e.data.network ?? null;
        if (e.data.network) this.networkSeen(e.data.network);
        break;
      case 'network_named':
        this.networkSeen(e.data);
        break;
      case 'conclusion_started':
      case 'conclusion_updated':
      case 'conclusion_ended':
        this.conclusions = applyConclusion(this.conclusions, e);
        this.conclusionActivity(e.data);
        break;
      case 'state_problem':
      case 'config_problem':
      case 'resource_problem':
      case 'routing_problem':
      case 'system_problem':
      case 'control_problem': {
        const shown = render(e);
        if (shown)
          this.addActivity({
            tone: 'reject',
            text: eventText(shown),
            who: tr('警告', 'Warning', 'Предупреждение'),
          });
        break;
      }
    }
  }

  /** Adds the configuration versions the activity list does not show yet. */
  private announceVersions(): void {
    for (const v of this.versions) {
      if (v.generation <= this.announced) continue;
      this.announced = v.generation;
      // Overlay changes are announced by their own events.
      if (v.kind === 'overlay' || v.kind === 'removal' || v.kind === 'expiry') continue;
      this.addActivity({
        tone: 'accent',
        text: versionText(v),
        who: v.who,
        generation: v.generation,
      });
    }
  }

  private seedActivity(): void {
    const recent = this.versions.slice(-4);
    this.activity = recent
      .map<Activity>((v) => ({
        key: `v${v.generation}`,
        t: v.at,
        tone:
          v.kind === 'overlay' ? 'overlay' : v.kind === 'expiry' || v.kind === 'removal' ? 'muted' : 'accent',
        text:
          v.kind === 'change'
            ? versionText(v)
            : v.detail
              ? tr('$1（$2）', '$1 ($2)', '$1 ($2)', v.what, v.detail)
              : v.what,
        who: v.who,
        generation: v.generation,
      }))
      .reverse();
    this.announced = this.versions.at(-1)?.generation ?? 0;
  }
}
