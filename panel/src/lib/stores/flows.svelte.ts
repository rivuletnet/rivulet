/* eslint svelte/prefer-svelte-reactivity: off -- thousands of rows change a second; `turn` and `members` tell what shows them */
// The connections: those open now and those that ended or were refused lately. They come and
// change by the thousand, so they are kept in plain collections, and what shows them is told
// at most a few times a second that something changed.
import type { Kernel } from '../api/kernel';
import type { Flow, FlowEnd, FlowRejection, TrafficSample } from '../api/schema.gen';
import { joined } from '../insight/fallbacks';
import { endedRow, moved, refusedFlow, renamed, rowOf, still, type Naming, type Row } from '../insight/rows';

/** The longest period the list looks back. */
const KEPT_MS = 15 * 60_000;
const MOST_ENDED = 2000;
const MOST_ACTIVE = 5000;
/** Changes that come together show together. */
const TOGETHER_MS = 300;
/** A clock this close to the kernel's is the same clock. */
const SAME_CLOCK_MS = 2000;

export interface Speed {
  down: number;
  up: number;
}

export class FlowStore {
  /** Another number whenever a row came, went or changed. */
  turn = $state(0);
  /** The same, for what only asks which connections are open. */
  members = $state(0);
  /** The lists were read once. */
  loaded = $state(false);
  /** There are more connections than are kept here. */
  incomplete = $state(false);

  private active = new Map<number, Row>();
  /** Ended and refused, the oldest first. */
  private done: Row[] = [];
  private speeds = new Map<number, Speed>();
  private all: { turn: number; rows: Row[] } | null = null;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private flowsChanged = false;
  private turned = 0;
  /** How far the kernel's clock is ahead of this one. */
  private ahead = 0;
  private refused = 0;
  /** Refusals the kernel told of whose records are not read yet. */
  private told = 0;
  private asking: ReturnType<typeof setTimeout> | null = null;
  /** What ended while the lists were being read. */
  private meanwhile: { closed: Set<number>; opened: Set<number>; done: Row[] } | null = null;

  private readonly kernel: Kernel;
  private readonly naming: Naming;
  private readonly network: () => string | null;

  constructor(kernel: Kernel, naming: Naming, network: () => string | null) {
    this.kernel = kernel;
    this.naming = naming;
    this.network = network;
  }

  /** The kernel's time. */
  now(): number {
    return Date.now() + this.ahead;
  }

  /** Those open now. */
  get open(): Flow[] {
    void this.members;
    return [...this.active.values()].map((r) => r.flow);
  }

  get size(): number {
    void this.members;
    return this.active.size;
  }

  /** Every row there is. The array stays as it is; the next change makes another. */
  get rows(): readonly Row[] {
    const turn = this.turn;
    if (this.all?.turn !== turn) this.all = { turn, rows: [...this.active.values(), ...joined(this.done)] };
    return this.all.rows;
  }

  find(key: string): Row | null {
    void this.turn;
    const listed = this.rows.find((r) => r.key === key);
    // One that the list has under the first of its kind is still the one it was.
    return listed ?? this.done.find((r) => r.key === key) ?? null;
  }

  /** The speed a list sorts by: a second without data does not send a row to the end. */
  speed(row: Row): Speed {
    return this.speeds.get(row.id) ?? row;
  }

  async load(): Promise<void> {
    this.meanwhile = { closed: new Set(), opened: new Set(), done: [] };
    try {
      const since = this.now() - KEPT_MS;
      const [active, closed, refused] = await Promise.all([
        this.read({ scope: 'active' }, MOST_ACTIVE),
        this.read({ scope: 'closed', since_ms: since }, MOST_ENDED),
        this.read({ scope: 'rejected' }, MOST_ENDED),
      ]);
      const came = this.meanwhile;
      const open = new Map(
        active.flows
          .filter((f) => !came.closed.has(f.id))
          .map((f) => [f.id, rowOf(f, `f${f.id}`, this.naming)]),
      );
      for (const id of came.opened) {
        const row = this.active.get(id);
        if (row) open.set(id, row);
      }
      const known = new Set(closed.flows.map((f) => f.id));
      const turned = new Set(refused.flows.map((f) => `${f.id} ${f.destination}`));
      const done = [
        ...closed.flows.map((f) => rowOf(f, `f${f.id}`, this.naming)),
        ...refused.flows
          .filter((f) => (f.ended_ms ?? 0) >= since)
          .map((f) => rowOf(f, `r${++this.refused}`, this.naming)),
        ...came.done.filter((r) =>
          r.kind === 'rejected' ? !turned.has(`${r.id} ${r.flow.destination}`) : !known.has(r.id),
        ),
      ];
      this.active = open;
      this.done = done.sort((a, b) => (a.ended ?? 0) - (b.ended ?? 0));
      this.speeds = new Map([...open.values()].map((r) => [r.id, { down: r.down, up: r.up }]));
      this.incomplete = !active.whole || !closed.whole;
      this.loaded = true;
    } finally {
      this.meanwhile = null;
    }
    this.flowsChanged = true;
    this.tell();
  }

  /** Reads a list page by page, the latest first, up to `most`. */
  async read(
    page: Parameters<typeof this.kernel.rpc.call<'flows.list'>>[1] & object,
    most: number,
    limit = 500,
  ): Promise<{ flows: Flow[]; whole: boolean }> {
    const flows: Flow[] = [];
    const seen = new Set<Flow['id']>();
    for (let offset = 0; offset < most;) {
      const got = await this.kernel.rpc.call('flows.list', { ...page, offset, limit });
      // A page moves on while others come before it; refusals repeat their number.
      for (const f of got.flows) {
        if (page.scope !== 'rejected' && seen.has(f.id)) continue;
        seen.add(f.id);
        flows.push(f);
      }
      offset += got.flows.length;
      if (got.flows.length === 0 || offset >= got.total) return { flows, whole: true };
    }
    return { flows, whole: false };
  }

  opened(flow: Flow): void {
    this.active.set(flow.id, rowOf(flow, `f${flow.id}`, this.naming));
    this.speeds.set(flow.id, { down: 0, up: 0 });
    this.meanwhile?.opened.add(flow.id);
    this.flowsChanged = true;
    this.soon();
  }

  closed(end: FlowEnd): void {
    const row = this.active.get(end.id);
    this.meanwhile?.closed.add(end.id);
    this.meanwhile?.opened.delete(end.id);
    // One that opened before the lists were read comes with them.
    if (!row) return;
    this.active.delete(end.id);
    this.speeds.delete(end.id);
    // Of a session that was only refused, the refusals are all there is.
    if (!end.only_refused) this.finish(endedRow(row, end, this.now(), this.naming));
    this.flowsChanged = true;
    this.soon();
  }

  rejected(r: FlowRejection, generation: number): void {
    const flow = refusedFlow(r, this.now(), generation, this.network());
    this.finish(rowOf(flow, `r${++this.refused}`, this.naming));
    this.told++;
    this.asking ??= setTimeout(() => void this.readRefused(), 1000);
    this.soon();
  }

  /** What the kernel tells of a refusal lacks its way, its network, its time and mostly its app;
   * its record has them. */
  private async readRefused(): Promise<void> {
    this.asking = null;
    const limit = Math.min(this.told, 500);
    this.told = 0;
    const got = await this.kernel.rpc.call('flows.list', { scope: 'rejected', limit }).catch(() => null);
    if (!got) return;
    const known = new Map(got.flows.map((f) => [`${f.id} ${f.destination}`, f]));
    this.done = this.done.map((r) => {
      const flow = r.kind === 'rejected' && known.get(`${r.id} ${r.flow.destination}`);
      return flow ? rowOf(flow, r.key, this.naming) : r;
    });
    this.soon();
  }

  private finish(row: Row): void {
    this.done.push(row);
    this.meanwhile?.done.push(row);
  }

  /** A second's traffic. Connections absent from it moved nothing. */
  traffic(sample: TrafficSample): void {
    const p = sample.point;
    const ahead = p.time_ms + (p.interval_ms ?? 1000) - Date.now();
    this.ahead = Math.abs(ahead) < SAME_CLOCK_MS ? 0 : ahead;
    const told = new Map(sample.flows.map((f) => [f.id, f]));
    for (const [id, row] of this.active) {
      const t = told.get(id);
      if (t) this.active.set(id, moved(row, t, this.naming));
      else if (row.down > 0 || row.up > 0) this.active.set(id, still(row));
      const speed = this.speeds.get(id);
      const down = t?.download_rate ?? 0;
      const up = t?.upload_rate ?? 0;
      if (speed) {
        speed.down = (speed.down + down) / 2;
        speed.up = (speed.up + up) / 2;
      } else this.speeds.set(id, { down, up });
    }
    this.tell();
  }

  /** The names changed: a rule, a group or a node was renamed or its role changed. */
  rename(): void {
    for (const [id, row] of this.active) this.active.set(id, renamed(row, this.naming));
    this.done = this.done.map((r) => renamed(r, this.naming));
    this.soon();
  }

  /** What ended leaves the period also while nothing else happens. */
  tick(): void {
    if (this.loaded && Date.now() - this.turned >= 1500) this.tell();
  }

  private soon(): void {
    this.timer ??= setTimeout(() => this.tell(), TOGETHER_MS);
  }

  private tell(): void {
    if (this.timer) clearTimeout(this.timer);
    this.timer = null;
    const from = this.now() - KEPT_MS;
    const kept = this.done.findIndex((r) => (r.ended ?? 0) >= from);
    const old = Math.max(kept < 0 ? this.done.length : kept, this.done.length - MOST_ENDED);
    if (old > 0) this.done = this.done.slice(old);
    this.turned = Date.now();
    this.turn++;
    if (this.flowsChanged) this.members++;
    this.flowsChanged = false;
  }
}
