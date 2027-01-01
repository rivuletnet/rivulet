import { tr } from './locale';
// The kernel's conclusions: `conclusions.list` on connecting, kept current by the
// `conclusion_*` events. The kernel decides what each says, its level and its buttons; the
// panel only places and words them, from the text table. The panel sends no browser
// notifications.
import type {
  Conclusion,
  ConclusionButton,
  ConclusionEnded,
  ConclusionLevel,
  Event,
  RuleSetErrorKind,
} from './api/schema.gen';
import { planSize } from './format';
import { phrase } from './reasons';
import { shortError } from './sources';
import * as text from './text.gen';

const LEVELS: readonly ConclusionLevel[] = ['record_only', 'passing', 'handled', 'tells_why', 'needs_you'];

/** As `conclusions.list` orders them: the highest level first, then the latest. */
export function sortConclusions<C extends Conclusion>(items: C[]): C[] {
  return [...items].sort(
    (a, b) => LEVELS.indexOf(b.level) - LEVELS.indexOf(a.level) || b.since_ms - a.since_ms,
  );
}

/** `items` after `event`, or `items` itself when the event is not about them. */
export function applyConclusion(items: Conclusion[], event: Event): Conclusion[] {
  switch (event.kind) {
    case 'conclusion_started':
    case 'conclusion_updated':
      return sortConclusions([...items.filter((c) => c.key !== event.data.key), event.data]);
    case 'conclusion_ended':
      return items.filter((c) => c.key !== event.data.key);
    default:
      return items;
  }
}

// --- where a conclusion shows

/**
 * Where a conclusion shows on the apps' home (`apps/fixtures/conclusions`): the top card, the
 * line under a layer, under the top card for things without a layer, and 最近.
 */
export type Place = 'card' | 'network' | 'node' | 'service' | 'below_card' | 'recent';
export type Tone = 'orange' | 'gray' | 'plain' | 'none';

/** The layer a conclusion's line goes under, by what it is about. */
function layer(c: Conclusion): Place {
  switch (c.object.kind) {
    case 'network':
      return 'network';
    case 'node':
    case 'group':
      return 'node';
    case 'site':
      return 'service';
    default:
      return 'below_card';
  }
}

/** Where a conclusion shows, by its level and object; an ended one only in 最近. */
export function places(c: Conclusion, ended = false): Place[] {
  switch (c.level) {
    case 'needs_you':
      // Only in the card while it holds; once over, 最近 keeps it.
      return ended ? ['recent'] : ['card'];
    case 'tells_why':
      return ended ? ['recent'] : [layer(c), 'recent'];
    case 'handled':
      // What happened on the device itself goes only into 最近.
      return ended || c.object.kind === 'device' ? ['recent'] : [layer(c), 'recent'];
    case 'passing':
      return ['recent'];
    case 'record_only':
      return [];
  }
}

/** Its colour: what tells why is orange while it holds, what the kernel handled is gray. */
export function tone(c: Conclusion, ended = false): Tone {
  switch (c.level) {
    case 'needs_you':
      return ended ? 'gray' : 'orange';
    case 'tells_why':
      return ended ? 'gray' : 'orange';
    case 'handled':
      return 'gray';
    case 'passing':
      return 'plain';
    case 'record_only':
      return 'none';
  }
}

/** The overview's places: 待处理, the two groups standing for the layers, and 最近. */
export type PanelPlace = 'attention' | 'reasons' | 'handled' | 'recent';

export function panelPlaces(c: Conclusion, ended = false): PanelPlace[] {
  const t = tone(c, ended);
  return places(c, ended).map((p) =>
    p === 'card' ? 'attention' : p === 'recent' ? 'recent' : t === 'orange' ? 'reasons' : 'handled',
  );
}

// --- words

/** How the panel names things a conclusion's args only identify. */
export interface Names {
  network(id: string): string;
}

const IDS: Names = { network: (id) => id };

/** `1 小时 2 分`, `3 分`, `40 秒`. */
export function duration(ms: number): string {
  const s = Math.floor(ms / 1000);
  const minutes = Math.floor((s % 3600) / 60);
  if (s >= 3600)
    return tr(
      '$1 小时$2',
      '$1 h$2',
      '$1 ч$2',
      Math.floor(s / 3600),
      minutes ? tr(' $1 分', ' $1 min', ' $1 мин', minutes) : '',
    );
  if (s >= 60) return tr('$1 分', '$1 min', '$1 мин', Math.floor(s / 60));
  return tr('$1 秒', '$1 s', '$1 с', s);
}

/** `12月14日`: a day in local time. */
export function day(ms: number): string {
  const d = new Date(ms);
  return tr('$1月$2日', '$1/$2', '$2.$1', d.getMonth() + 1, d.getDate());
}

const num = (v: string | undefined): number | undefined => {
  const n = v === undefined || v === '' ? NaN : Number(v);
  return Number.isFinite(n) ? n : undefined;
};
/** The kernel joins a list arg with `, `. */
const list = (v: string | undefined): string[] => (v ? v.split(', ').filter(Boolean) : []);
const words = (family: Readonly<Record<string, string>>, prefix: string, v: string[]) =>
  v.map((x) => family[`${prefix}${x}`] ?? x).join(tr('、', ', ', ', '));

/**
 * The values the text table's placeholders take (`apps/text.toml`, its header): the kernel's
 * args as they are, and those the client works out from them.
 */
export function conclusionArgs(
  c: Pick<Conclusion, 'kind' | 'args' | 'object'>,
  names: Names = IDS,
): Record<string, string | undefined> {
  const a = c.args ?? {};
  const out: Record<string, string | undefined> = { ...a };
  const at = (k: string) => num(a[k]);
  if (a.network !== undefined || c.object.kind === 'network') {
    out.network = names.network(a.network ?? c.object.name);
  }
  if (a.site_name) out.service = a.site_name;
  if (a.stage) out.stage = text.stage[a.stage] ?? a.stage;
  const window = at('window_ms');
  if (window !== undefined) out.window = duration(window);
  for (const [rate, percent] of [
    ['failure_rate', 'failure_percent'],
    ['loss_rate', 'loss_percent'],
  ] as const) {
    const value = at(rate);
    if (value !== undefined) out[percent] = String(Math.round(value * 100));
  }
  if (a.outbounds !== undefined) out.outbound_count = String(list(a.outbounds).length);
  const expire = at('expire_ms');
  if (expire !== undefined) out.expire_day = day(expire);
  const used = at('used_bytes');
  const total = at('total_bytes');
  if (used !== undefined) out.used = planSize(used);
  if (used !== undefined && total !== undefined) out.left = planSize(Math.max(total - used, 0));
  if (a.states !== undefined) out.states = words(text.word, 'insight_state.', list(a.states));
  if (a.which) out.which = text.word[`capture_way.${a.which}`] ?? a.which;
  if (a.stores !== undefined) out.stores = words(text.word, 'state_store.', list(a.stores));
  if (c.kind === 'rule_set_empty' || c.kind === 'managed_failed') {
    const category = a.category as RuleSetErrorKind | undefined;
    out.details =
      (a.code ? phrase(a.code, null) : undefined) ?? (category ? shortError(null, category) : a.error);
  }
  return out;
}

/** What it says: `company-naive 连不上`. */
export function headline(c: Sentence, names?: Names): string {
  return text.fill(pick(text.conclusion, c) ?? c.kind, conclusionArgs(c, names)) || c.kind;
}

/** The line under the headline, with the numbers: `1 分内 8 次握手失败`; empty for none. */
export function detail(c: Sentence, names?: Names): string {
  const p = pick(text.attention, c);
  return p ? text.fill(p, conclusionArgs(c, names)) : '';
}

/** What a sentence is filled from: a conclusion's, or an attention item's as one. */
export type Sentence = Pick<Conclusion, 'kind' | 'args' | 'object' | 'text'>;

/**
 * The phrase the kernel names in `text` (`conclusion.node_slow/failing_more`), in `family`
 * when it has that variant, else the kind's.
 */
export function pick(
  family: Readonly<Record<string, string>>,
  c: Pick<Sentence, 'kind' | 'text'>,
): string | undefined {
  const key = c.text.startsWith('conclusion.') ? c.text.slice('conclusion.'.length) : undefined;
  return (key ? family[key] : undefined) ?? family[c.kind];
}

/** What the kernel did about it: `改走 IPv4`. */
export const actionText = (c: Conclusion): string | null =>
  c.action ? (text.action[c.action] ?? null) : null;

/**
 * Its line where it shows by itself: what tells why with its numbers (`蜂窝 慢 · 建连 380 ms，
 * 平时 30 ms`), what the kernel handled with what it did (`IPv6 不通，改走 IPv4`).
 */
export function line(c: Conclusion, names?: Names): string {
  const head = headline(c, names);
  if (c.level === 'handled') {
    const act = actionText(c);
    return act ? tr('$1，$2', '$1, $2', '$1, $2', head, act) : head;
  }
  const more = detail(c, names);
  return more ? `${head} · ${more}` : head;
}

export const buttonText = (b: ConclusionButton): string => text.button[b] ?? b;

const pad = (n: number) => String(n).padStart(2, '0');
const clock = (ms: number) => {
  const d = new Date(ms);
  return `${pad(d.getHours())}:${pad(d.getMinutes())}`;
};

/** When it held, as 最近 writes it: `10:16–` while it holds, `09:40–09:58` once it ended. */
export function when(c: Conclusion | ConclusionEnded): string {
  const end = 'ended_ms' in c ? clock(c.ended_ms) : '';
  return `${clock(c.since_ms)}–${end}`;
}

/** What a conclusion depends on, as its details say it. */
export const scopeText = (c: Conclusion): string => text.word[`scope.${c.scope}`] ?? c.scope;

/** The line under a conclusion: `从 10:05 起 · 这家运营商 · 依据 8 次`. */
export const metaText = (c: Conclusion): string =>
  text.fill(text.word.conclusion_meta ?? '', {
    since: clock(c.since_ms),
    scope: scopeText(c),
    count: c.evidence.count > 0 ? String(c.evidence.count) : undefined,
  });

/** The conclusions about a group or its members, as its details list them. */
export function aboutGroup(items: Conclusion[], group: string, members: readonly string[]): Conclusion[] {
  return items.filter(
    (c) =>
      c.level !== 'record_only' &&
      ((c.object.kind === 'group' && c.object.name === group) ||
        (c.object.kind === 'node' && members.includes(c.object.name))),
  );
}
