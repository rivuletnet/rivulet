// A simulated daemon for development: answers every control method with data shaped by
// the schema and emits events as if clients were connecting. Only the panel uses it.
import { activeListener } from '../src/lib/device.ts';
import type {
  AgentChange,
  AttentionItem,
  CaptureStatus,
  GroupStatus,
  ManagedStatus,
  ProcessStep,
  OverlayTarget,
  ConfigPage,
  ConfigView,
  DaemonInfo,
  Standby,
  Event as KernelEvent,
  EventKind,
  HistorySource,
  LogEntry,
  LogLevel,
  Notice,
  TrafficPoint,
  TrafficQuery,
  TrafficBytes,
  Flow,
  FlowEnd,
  FlowGroup,
  HistoryChange,
  HistoryChanges,
  HistoryEntry,
  HistoryOverlay,
  LatencyResult,
  MethodName,
  Methods,
  Network,
  NetworkIdentity,
  NetworkNaming,
  Overlay,
  Plan,
  Preview,
  RuntimeState,
  SubscriptionNode,
  Stats,
  Changed,
  ComponentKind,
  PlanRequest,
  RouteChange,
  RouteOutcome,
  RuleFinding,
} from '../src/lib/api/schema.gen.ts';
import {
  CONFIG_PATH,
  DESTINATIONS,
  REJECTED_DESTINATIONS,
  RULE_SET_MEMBERS,
  baseConfig,
  baseDevice,
  type Json,
  type JsonObject,
} from './fixtures.ts';
import { modes } from '../src/lib/config-model.ts';
import { canonical } from '../src/lib/patch.ts';
import {
  format as formatValue,
  indentUnit,
  lineCol,
  nodeAt,
  parse as parsePositions,
  removeIn,
  setIn,
  toValue,
} from '../src/lib/jsonc.ts';
import { SchemaIndex } from '../src/lib/schema.ts';
import { ruleNotes, editGroup, editComment, commentAt } from './rule-notes.ts';
import configSchema from '../../crates/config/schema/config.json' with { type: 'json' };
import { TEST_URL, seeded, simulate } from './latency.ts';
import { MockRuleSets } from './rulesets.ts';
import { managedStatus, rawNodes, runSteps, subscriptionStatus } from './sources.ts';
import { MockTailscale } from './tailscale.ts';
import { nodeDown, sample, type Sample } from './conclusions.ts';
import { MockInsight, OFFICE } from './insight.ts';
import { averageAt, flowRateAt, rateAt } from './telemetry.ts';

const localUpdateOnly = (): never => {
  throw new MockRpcError(FORBIDDEN, 'software updates are only available on this device');
};

const notPaired = (): never => {
  throw new MockRpcError(UNSUPPORTED, 'this daemon cannot pair');
};

/** An event before the daemon stamps it with the generation in effect. */
type EventBody = Notice extends infer N ? (N extends unknown ? Omit<N, 'generation'> : never) : never;

const LOG_ORDER: LogLevel[] = ['error', 'warn', 'info', 'debug', 'trace'];
const LOG_CAPACITY = 1000;

export class MockRpcError extends Error {
  readonly code: number;
  readonly data: unknown;
  constructor(code: number, message: string, data?: unknown) {
    super(message);
    this.code = code;
    this.data = data;
  }
}

/** The network the mock is on: a Mac's, its Wi-Fi name unread. */
const MOCK_NETWORK: NetworkIdentity = {
  id: '1f3a9c0d5e7b2468',
  kind: 'wifi',
  name: 'Wi-Fi · 192.168.31.1',
  name_source: 'derived',
  gateway: '192.168.31.1',
};

const NOT_FOUND = -32003;
const INVALID_CONFIG = -32002;
const GENERATION_CONFLICT = -32001;
const INVALID_PARAMS = -32602;
const UNSUPPORTED = -32004;
const FORBIDDEN = -32007;

// ---------------------------------------------------------------------------
// JSONC and formatting

/** Strips comments and trailing commas, then parses. Throws with a line and column. */
export function parseJsonc(text: string): Json {
  let out = '';
  let i = 0;
  let inString = false;
  while (i < text.length) {
    const c = text[i] as string;
    const next = text[i + 1];
    if (inString) {
      out += c;
      if (c === '\\') {
        out += next ?? '';
        i += 2;
        continue;
      }
      if (c === '"') inString = false;
      i++;
    } else if (c === '"') {
      inString = true;
      out += c;
      i++;
    } else if (c === '/' && next === '/') {
      while (i < text.length && text[i] !== '\n') {
        out += ' ';
        i++;
      }
    } else if (c === '/' && next === '*') {
      while (i < text.length && !(text[i] === '*' && text[i + 1] === '/')) {
        out += text[i] === '\n' ? '\n' : ' ';
        i++;
      }
      out += '  ';
      i += 2;
    } else {
      out += c;
      i++;
    }
  }
  out = out.replace(/,(\s*[}\]])/g, ' $1');
  try {
    return JSON.parse(out) as Json;
  } catch (e) {
    const message = e instanceof Error ? e.message : String(e);
    const pos = /position (\d+)/.exec(message);
    const offset = pos ? Number(pos[1]) : 0;
    const before = out.slice(0, offset).split('\n');
    throw new MockRpcError(INVALID_CONFIG, 'invalid configuration', {
      diagnostics: [
        {
          line: before.length,
          column: (before.at(-1)?.length ?? 0) + 1,
          path: '',
          message: '不是有效的 JSONC',
        },
      ],
    });
  }
}

function oneLine(value: Json): string {
  if (value === null || typeof value !== 'object') return JSON.stringify(value);
  if (Array.isArray(value)) return `[${value.map(oneLine).join(', ')}]`;
  const entries = Object.entries(value);
  if (entries.length === 0) return '{}';
  return `{ ${entries.map(([k, v]) => `${JSON.stringify(k)}: ${oneLine(v)}`).join(', ')} }`;
}

/** Pretty-prints with short values kept on one line, like a hand-written config. */
export function formatJsonc(value: Json, indent = '', width = 110): string {
  const flat = oneLine(value);
  if (value === null || typeof value !== 'object' || indent.length + flat.length <= width) return flat;
  const inner = indent + '  ';
  if (Array.isArray(value)) {
    return `[\n${value.map((v) => inner + formatJsonc(v, inner, width)).join(',\n')}\n${indent}]`;
  }
  const entries = Object.entries(value).map(
    ([k, v]) => `${inner}${JSON.stringify(k)}: ${formatJsonc(v, inner, width)}`,
  );
  return `{\n${entries.join(',\n')}\n${indent}}`;
}

export function fileText(config: JsonObject): string {
  return `// Rivulet configuration (mock kernel)\n${formatJsonc(config)}\n`;
}

const clone = <T>(v: T): T => structuredClone(v);

/** The file text the mock starts with: the base configuration with a few comments. */
function initialText(config: JsonObject): string {
  let text = fileText(config)
    .replace('  "nodes": [', '  // 节点：Naive 走 HTTP/2，Snell 用 v6\n  "nodes": [')
    .replace('  "rules": [', '  // 分流：按顺序匹配，第一条命中的生效\n  "rules": [');
  const rules = (config.rules ?? []) as JsonObject[];
  for (const [name, above] of [
    ['全局', '模式'],
    ['局域网', '本地与直连'],
    ['AI 服务', '工作'],
    ['UDP 节点', ''],
  ]) {
    const at = rules.findIndex((r) => r.name === name);
    if (at >= 0) text = editGroup(text, at, above);
  }
  const local = rules.findIndex((r) => r.name === '局域网');
  if (local >= 0) text = editGroup(text, local, undefined, '系统更新也走直连');
  return editComment(
    text,
    rules.findIndex((r) => r.name === 'AI 服务'),
    '聊天和 API 使用同一个出口',
  );
}

/** Where the name of a node, group, subscription or endpoint stands: its own, and the ones that refer to it. */
function namePlaces(config: JsonObject, section: string, name: string): (string | number)[][] {
  const out: (string | number)[][] = [];
  const keys = ['members', 'subscriptions', 'default', 'to', 'final', 'detour', 'download_detour'];
  const visit = (value: Json | undefined, path: (string | number)[], refers: boolean) => {
    if (refers && value === name) out.push(path);
    else if (Array.isArray(value)) value.forEach((v, i) => visit(v, [...path, i], refers));
    else if (value && typeof value === 'object')
      for (const [k, v] of Object.entries(value)) visit(v, [...path, k], keys.includes(k));
  };
  list(config, section).forEach((c, i) => c.name === name && out.push([section, i, 'name']));
  visit(config, [], false);
  return out;
}

/**
 * Applies patch operations to the file text in place, like the kernel: only what they
 * change is rewritten, comments and layout elsewhere stay.
 */
export function editText(text: string, ops: PatchOp[]): string {
  let t = text;
  for (const op of ops) {
    const value = toValue(parsePositions(t).root) as JsonObject;
    if (op.op === 'set') {
      t = setIn(t, [op.section as string], op.value ?? null);
    } else if (op.op === 'remove_section') {
      if (value[op.section as string] !== undefined) t = removeIn(t, [op.section as string]);
    } else if (op.op === 'rename') {
      for (const path of namePlaces(value, op.section ?? '', op.name ?? ''))
        t = setIn(t, path, op.to ?? null);
    } else if (op.op === 'upsert' || op.op === 'remove') {
      const path = (op.section ?? '').split('.');
      const items = (path.reduce<Json | undefined>((v, k) => (v as JsonObject | undefined)?.[k], value) ??
        []) as JsonObject[];
      const at = items.findIndex((o) => o.name === op.name);
      if (op.op === 'remove') {
        if (at >= 0) t = removeIn(t, [...path, at]);
      } else if (!items.length && at < 0 && !nodeAt(parsePositions(t).root, path))
        t = setIn(t, path, [op.value ?? null]);
      else t = setIn(t, [...path, at >= 0 ? at : items.length], op.value ?? null);
    } else if (op.op === 'set_rule_block') {
      t = editGroup(t, op.first ?? 0, op.above, op.below);
    } else {
      const path = (op.section ?? 'rules').split('.');
      const rules = (path.reduce<Json | undefined>((v, k) => (v as JsonObject | undefined)?.[k], value) ??
        []) as JsonObject[];
      const find = (r: string | number | undefined) =>
        typeof r === 'number' ? r : rules.findIndex((x) => x.name === r);
      if (op.op === 'insert_rule') {
        let at = rules.length;
        if (op.before !== undefined) at = find(op.before);
        else if (op.after !== undefined) at = find(op.after) + 1;
        const root = parsePositions(t).root;
        const next = nodeAt(root, [...path, at]);
        if (!next) t = setIn(t, [...path, rules.length], op.value ?? null);
        else {
          const lineStart = t.lastIndexOf('\n', next.from - 1) + 1;
          const indent = t.slice(lineStart, next.from);
          const insert = `${formatValue(op.value ?? null, indent, indentUnit(t))},\n${indent}`;
          t = t.slice(0, next.from) + insert + t.slice(next.from);
        }
        if (op.section === 'rules' && op.comment) t = editComment(t, at, op.comment);
      } else if (op.op === 'replace_rule') {
        const at = find(op.rule);
        const comment = op.section === 'rules' ? (op.comment ?? commentAt(t, at)) : undefined;
        t = setIn(t, [...path, at], op.value ?? null);
        if (comment) t = editComment(t, at, comment);
      } else t = removeIn(t, [...path, find(op.rule)]);
    }
  }
  return t;
}

// ---------------------------------------------------------------------------
// Patches

const NAMED = ['nodes', 'groups', 'subscriptions', 'endpoints', 'rule_sets', 'dns.servers'];
const WHOLE = [
  'nodes',
  'groups',
  'subscriptions',
  'endpoints',
  'rule_sets',
  'rules',
  'final',
  'dns',
  'managed',
  'latency_test',
];
const RULES = ['rules', 'dns.rules'];

/** The list a section names, created when missing: `dns.servers` is `servers` in `dns`. */
function list(config: JsonObject, section: string): JsonObject[] {
  const [first, second] = section.split('.') as [string, string | undefined];
  if (second === undefined) return (config[first] ??= []) as JsonObject[];
  const parent = (config[first] ??= {}) as JsonObject;
  return (parent[second] ??= []) as JsonObject[];
}

/** The targets every profile has without declaring them. */
const BUILTINS: JsonObject[] = [
  { name: 'direct', type: 'direct' },
  { name: 'block', type: 'block' },
];

/**
 * A subscription's nodes after cleaning, under stable tags, and the manual group the kernel
 * makes of them under the subscription's name.
 */
function subscriptionTargets(config: JsonObject): { nodes: JsonObject[]; groups: JsonObject[] } {
  const nodes: JsonObject[] = [];
  const groups: JsonObject[] = [];
  for (const s of (config.subscriptions ?? []) as JsonObject[]) {
    const name = s.name as string;
    let cleaned: ReturnType<typeof runSteps>;
    try {
      cleaned = runSteps(rawNodes(name), (s.process ?? []) as ProcessStep[]);
    } catch {
      cleaned = { nodes: [], effects: [] };
    }
    for (const n of cleaned.nodes) {
      nodes.push({
        type: 'naive',
        name: n.tag,
        server: `n${n.tag.split('/')[1]}.sub.example.com:443`,
        display: n.name,
        subscription: name,
      });
    }
    groups.push({ type: 'selector', name, members: cleaned.nodes.map((n) => n.tag), subscription: name });
  }
  return { nodes, groups };
}

/** Nodes, groups (a selector unless typed), the built-ins and endpoints: what rules can name. */
function targets(config: JsonObject): JsonObject[] {
  const subscribed = subscriptionTargets(config);
  const nodes = [...((config.nodes ?? []) as JsonObject[]), ...subscribed.nodes];
  const groups = [
    ...((config.groups ?? []) as JsonObject[]).map((g): JsonObject => ({ type: 'selector', ...g })),
    ...subscribed.groups,
  ];
  const endpoints = (config.endpoints ?? []) as JsonObject[];
  const declared = new Set([...nodes, ...groups].map((o) => o.name));
  return [...nodes, ...groups, ...BUILTINS.filter((b) => !declared.has(b.name)), ...endpoints];
}

const AUTO_TYPES = ['urltest', 'fallback'];

export interface PatchOp {
  op:
    | 'upsert'
    | 'remove'
    | 'rename'
    | 'set'
    | 'remove_section'
    | 'insert_rule'
    | 'replace_rule'
    | 'remove_rule'
    | 'set_rule_block';
  first?: number;
  above?: string;
  below?: string;
  comment?: string;
  name?: string;
  to?: string;
  section?: string;
  value?: Json;
  /** Rule operations: the rule by position or unique name. */
  rule?: number | string;
  before?: number | string;
  after?: number | string;
}

export function parsePatch(text: string): PatchOp[] {
  const ops = parseJsonc(text);
  if (!Array.isArray(ops)) {
    throw new MockRpcError(INVALID_CONFIG, 'invalid patch', {
      diagnostics: [{ line: 1, column: 1, path: '', message: 'patch 应当是一个数组' }],
    });
  }
  return ops as unknown as PatchOp[];
}

export function applyPatch(config: JsonObject, ops: PatchOp[]): JsonObject {
  const next = clone(config);
  ops.forEach((op, i) => {
    const fail = (message: string) => {
      throw new MockRpcError(INVALID_CONFIG, 'invalid patch', {
        diagnostics: [{ line: 1, column: 1, path: `/${i}`, message }],
      });
    };
    if (op.op === 'set' || op.op === 'remove_section') {
      if (!WHOLE.includes(op.section ?? '')) fail(`section 不能是 ${String(op.section)}`);
      if (op.op === 'set') next[op.section as string] = clone(op.value ?? null);
      else Reflect.deleteProperty(next, op.section as string);
    } else if (op.op === 'rename') {
      const { section = '', name = '', to = '' } = op;
      const sections = NAMED.slice(0, 4);
      if (!sections.includes(section) || !name || !to) fail('模拟内核只会给节点、组、订阅和端点改名');
      const places = namePlaces(next, section, name);
      if (!list(next, section).some((c) => c.name === name)) fail(`没有叫 ${name} 的组件`);
      if (sections.some((s) => list(next, s).some((c) => c.name === to))) fail(`已经有组件叫 ${to}`);
      for (const path of places) {
        const host = path.slice(0, -1).reduce<Json>((v, k) => (v as JsonObject)[k as string] as Json, next);
        (host as JsonObject)[path.at(-1) as string] = to;
      }
    } else if (op.op === 'upsert' || op.op === 'remove') {
      if (!NAMED.includes(op.section ?? '') || !op.name) fail('缺少 section 或 name');
      const items = list(next, op.section as string);
      const at = items.findIndex((c) => c.name === op.name);
      if (op.op === 'remove') {
        if (at >= 0) items.splice(at, 1);
      } else {
        const value = op.value as JsonObject;
        if (!value || typeof value !== 'object' || value.name !== op.name)
          fail('value.name 必须和 name 一致');
        if (at < 0) items.push(clone(value));
        else items[at] = clone(value);
      }
    } else if (op.op === 'insert_rule' || op.op === 'replace_rule' || op.op === 'remove_rule') {
      if (!RULES.includes(op.section ?? '')) fail('section 只能是 rules 或 dns.rules');
      const rules = list(next, op.section as string);
      const find = (ref: number | string | undefined): number => {
        if (typeof ref === 'number') return ref >= 0 && ref <= rules.length ? ref : -1;
        const named = rules.map((r, j) => (r.name === ref ? j : -1)).filter((j) => j >= 0);
        if (named.length > 1) fail(`有不止一条规则叫 ${ref}`);
        return named[0] ?? -1;
      };
      if (op.op === 'insert_rule') {
        const value = op.value as JsonObject;
        if (typeof value?.name === 'string' && rules.some((r) => r.name === value.name))
          fail(`已经有规则叫 ${value.name}`);
        let at = rules.length;
        if (op.before !== undefined) at = find(op.before);
        else if (op.after !== undefined) at = find(op.after) + 1;
        if (at < 0) fail('找不到要插在旁边的规则');
        rules.splice(at, 0, clone(value));
      } else {
        const at = find(op.rule);
        if (at < 0 || at >= rules.length) fail(`没有规则 ${String(op.rule)}`);
        if (op.op === 'remove_rule') rules.splice(at, 1);
        else rules[at] = clone(op.value as JsonObject);
      }
    } else if (op.op !== 'set_rule_block') fail('op 不认识');
  });
  validate(next);
  return next;
}

const SCHEMA = new SchemaIndex(configSchema as Record<string, unknown>);

/**
 * A whole configuration text checked like the kernel: syntax, the schema, then
 * references. Diagnostics carry the line and column of the offending value.
 */
function checkText(text: string): JsonObject {
  const config = parseJsonc(text) as JsonObject;
  const { root } = parsePositions(text);
  const at = (path: (string | number)[]) => {
    const node = nodeAt(root, path);
    return lineCol(text, node?.from ?? 0);
  };
  const diagnostics = SCHEMA.validate(config).map((i) => ({
    ...at(i.path),
    path: i.path.length ? `/${i.path.join('/')}` : '',
    message: i.message,
  }));
  if (diagnostics.length) throw new MockRpcError(INVALID_CONFIG, 'invalid configuration', { diagnostics });
  try {
    validate(config);
  } catch (e) {
    if (e instanceof MockRpcError) {
      const list = ((e.data as { diagnostics?: { path: string; message: string }[] }).diagnostics ?? []).map(
        (d) => ({
          ...d,
          ...at(
            d.path
              .split('/')
              .slice(1)
              .map((x) => (/^\d+$/.test(x) ? Number(x) : x)),
          ),
        }),
      );
      throw new MockRpcError(INVALID_CONFIG, 'invalid configuration', { diagnostics: list });
    }
    throw e;
  }
  return config;
}

function validate(config: JsonObject): void {
  const names = new Set(targets(config).map((o) => o.name as string));
  const rules = (config.rules ?? []) as JsonObject[];
  const diagnostics: { line: number; column: number; path: string; message: string }[] = [];
  rules.forEach((r, i) => {
    if (typeof r.to === 'string' && !names.has(r.to)) {
      diagnostics.push({ line: 1, column: 1, path: `/rules/${i}/to`, message: `没有出口 ${r.to}` });
    }
  });
  if (typeof config.final === 'string' && !names.has(config.final)) {
    diagnostics.push({ line: 1, column: 1, path: '/final', message: `没有出口 ${config.final}` });
  }
  if (diagnostics.length) throw new MockRpcError(INVALID_CONFIG, 'invalid configuration', { diagnostics });
}

const KIND_OF: [ComponentKind, string][] = [
  ['outbound', 'nodes'],
  ['outbound', 'groups'],
  ['endpoint', 'endpoints'],
  ['rule_set', 'rule_sets'],
  ['dns_server', 'dns.servers'],
];

export function diffConfigs(before: JsonObject, after: JsonObject): Plan {
  const components: Changed[] = [];
  for (const [kind, section] of KIND_OF) {
    const a = new Map(list(clone(before), section).map((c) => [c.name as string, JSON.stringify(c)]));
    const b = new Map(list(clone(after), section).map((c) => [c.name as string, JSON.stringify(c)]));
    for (const [tag, v] of b) {
      if (!a.has(tag)) components.push({ kind, name: tag, change: 'added' });
      else if (a.get(tag) !== v) components.push({ kind, name: tag, change: 'modified' });
    }
    for (const tag of a.keys()) if (!b.has(tag)) components.push({ kind, name: tag, change: 'removed' });
  }
  const dns = (c: JsonObject) => (c.dns ?? {}) as JsonObject;
  const same = (x: Json | undefined, y: Json | undefined) =>
    JSON.stringify(x ?? null) === JSON.stringify(y ?? null);
  const dnsRest = (c: JsonObject) => ({ ...dns(c), rules: null, servers: null });
  return {
    components,
    affected: components
      .filter((c) => c.change !== 'added')
      .map((c) => ({
        kind: c.kind,
        name: c.name,
        reasons: [c.change === 'removed' ? 'removed' : 'configuration changed'],
      })),
    route_rules_changed: !same(before.rules, after.rules),
    route_settings_changed: !same(before.final, after.final),
    dns_rules_changed: !same(dns(before).rules, dns(after).rules),
    dns_settings_changed: !same(dnsRest(before), dnsRest(after)),
  };
}

/** What a version's changes come to in `config.history`. */
function summarize(before: JsonObject, after: JsonObject): HistoryChanges {
  const { route_rules_changed, route_settings_changed, dns_rules_changed, dns_settings_changed } =
    diffConfigs(before, after);
  const items: HistoryChange[] = [];
  const add = (kind: HistoryChange['kind'], change: HistoryChange['change'], names: string[]) => {
    if (names.length) items.push({ kind, change, count: names.length, names: names.slice(0, 8) });
  };
  const named = (c: JsonObject, section: string) =>
    new Map(list(clone(c), section).flatMap((o) => (typeof o.name === 'string' ? [[o.name, o]] : [])));
  const sections = {
    node: 'nodes',
    group: 'groups',
    endpoint: 'endpoints',
    dns_server: 'dns.servers',
    rule_set: 'rule_sets',
    rule: 'rules',
  } as const;
  for (const [kind, section] of Object.entries(sections) as [keyof typeof sections, string][]) {
    const [a, b] = [named(before, section), named(after, section)];
    const kept = [...b.keys()].filter((n) => a.has(n));
    const off = (m: typeof a, n: string) => m.get(n)?.disabled === true;
    const rest = (o: JsonObject | undefined) => JSON.stringify({ ...o, disabled: null });
    add(
      kind,
      'added',
      [...b.keys()].filter((n) => !a.has(n)),
    );
    add(
      kind,
      'modified',
      kept.filter((n) => rest(a.get(n)) !== rest(b.get(n))),
    );
    add(
      kind,
      'removed',
      [...a.keys()].filter((n) => !b.has(n)),
    );
    add(
      kind,
      'enabled',
      kept.filter((n) => off(a, n) && !off(b, n)),
    );
    add(
      kind,
      'disabled',
      kept.filter((n) => !off(a, n) && off(b, n)),
    );
  }
  const order = (c: JsonObject) => [...named(c, 'rules').keys()];
  return {
    items,
    final: before.final !== after.final ? (after.final as string) : null,
    rules_moved:
      order(before).toSorted().join() === order(after).toSorted().join() &&
      order(before).join() !== order(after).join(),
    route_rules_changed,
    route_settings_changed,
    dns_rules_changed,
    dns_settings_changed,
    control_changed: false,
    latency_test_changed: false,
    subscriptions_changed: JSON.stringify(before.subscriptions) !== JSON.stringify(after.subscriptions),
  };
}

const slim = (o: Overlay): HistoryOverlay => {
  const ops = o.ops as { op: string; section?: string; name?: string; value?: { name?: string } }[];
  return {
    id: o.id,
    note: o.note,
    count: ops.length,
    ops: ops.slice(0, 8).map(({ value, ...op }) => ({ ...op, name: op.name ?? value?.name })),
  };
};

/** Characters in a page of `config.get`; the real kernel's are larger. */
const PAGE = 16_384;

// ---------------------------------------------------------------------------
// Routing

interface Hop {
  outbound: string;
  chain: string[];
  selectors: { group: string; member: string }[];
}

function isIp(host: string): boolean {
  return /^\d+\.\d+\.\d+\.\d+$/.test(host) || host.includes(':');
}

function isPrivate(host: string): boolean {
  return /^(10\.|127\.|192\.168\.|172\.(1[6-9]|2\d|3[01])\.)/.test(host);
}

function found<T>(value: T | null, what: string): T {
  if (value === null) throw new MockRpcError(NOT_FOUND, what);
  return value;
}

function hostOf(destination: string): { host: string; port: number } {
  const i = destination.lastIndexOf(':');
  return { host: destination.slice(0, i).replace(/^\[|\]$/g, ''), port: Number(destination.slice(i + 1)) };
}

const suffixMatch = (host: string, suffix: string) => {
  const s = suffix.replace(/^\./, '');
  return host === s || host.endsWith('.' + s);
};

// ---------------------------------------------------------------------------
// The daemon

interface MockFlow extends Flow {
  openedAt: number;
  /** A name the first data will reveal, announced in the next `traffic` event. */
  sniffed?: string;
}

function addBytes(map: Map<string, TrafficBytes>, tag: string, down: number, up: number): void {
  const b = map.get(tag) ?? { downloaded_bytes: 0, uploaded_bytes: 0 };
  map.set(tag, { downloaded_bytes: b.downloaded_bytes + down, uploaded_bytes: b.uploaded_bytes + up });
}

interface Generation {
  text: string;
  fromFile: boolean;
  entry: HistoryEntry;
  file: JsonObject;
}

export interface MockKernelOptions {
  now?: () => number;
  random?: () => number;
  /** Start the Tailscale endpoint logged in instead of waiting for approval. */
  tailscale?: 'needs_login' | 'needs_approval' | 'running';
  /** What `daemon.info` reports as the build. */
  build?: string;
  /** `drift`: the system proxy was turned off behind Rivulet's back. */
  capture?: 'drift';
  /** The configuration follows a provider (`managed.status`). */
  managed?: boolean;
  /** `fixture`: the cross-client sample of conclusions instead of the one node down. */
  conclusions?: 'fixture';
  /** So many connections to well known sites, with a day of 洞察 behind them. */
  connections?: number;
}

/** What an automatic group uses and when it last probed. */
interface AutoState {
  tcp: string | null;
  udp: string | null;
  probed: number | null;
}

export class MockKernel {
  private networks = new Map<string, NetworkIdentity>([[MOCK_NETWORK.id, MOCK_NETWORK]]);
  private readonly now: () => number;
  private readonly random: () => number;
  private file: JsonObject;
  /** This machine's settings, outside the shared profile and its history. */
  private device: JsonObject = baseDevice();
  /** The file's text, edited in place by writes. */
  private text = '';
  private fromFile = true;
  private overlays: Overlay[] = [];
  private generations: Generation[] = [];
  private generation = 44;
  private mode = 'rule';
  private selectors = new Map<string, string>();
  private latency = new Map<string, LatencyResult>();
  private readonly ruleSets: MockRuleSets;
  private flows = new Map<number, MockFlow>();
  private nextFlowId = 4801;
  private nextOverlayId = 7;
  private uploaded = 0;
  private downloaded = 0;
  private rejected = 0;
  private dropped = 0;
  private readonly started: number;
  private lastTick: number;
  private readonly listeners = new Set<(e: Notice) => void>();
  /** Per-second samples of the last minute, as emitted. */
  private seconds: TrafficPoint[] = [];
  /** Recently closed and rejected flows, newest first, as `flows.list` returns them. */
  private closed: Flow[] = [];
  private refused: Flow[] = [];
  private outboundBytes = new Map<string, TrafficBytes>();
  private logs: LogEntry[] = [];
  private logSeq = 0;
  /** Like `rivulet run --log-level debug`, so the log page has something to show. */
  private logLevel: LogLevel = 'debug';
  private readonly tailscale: MockTailscale;
  /** Route rule matches by the rule's content, so they follow a rule that moves. */
  private hits = new Map<string, { hits: number; last: number | null }>();
  private readonly build: string;
  /** Device capture as asked for and as the system shows it. */
  private captureActual: { system_proxy: boolean | null; tun: boolean | null };
  private captureOwned = true;
  private auto = new Map<string, AutoState>();
  /** When each subscription last downloaded, and whether the last try failed. */
  private subscriptionUpdated = new Map<string, number>();
  private subscriptionFailed = new Set<string>();
  private managed: ManagedStatus | null;
  /** The provider the configuration followed until it was taken over. */
  private provider: ManagedStatus | null = null;
  /** The conclusion sample, when the mock shows it. */
  private conclusionSample: Sample | null = null;
  private readonly insight: MockInsight;
  private readonly connections: number;

  constructor(options: MockKernelOptions = {}) {
    this.now = options.now ?? Date.now;
    this.random = options.random ?? Math.random;
    this.ruleSets = new MockRuleSets(this.now);
    this.build = options.build ?? '0.1.0-mock+0000000';
    this.tailscale = new MockTailscale({
      tag: 'ts',
      now: this.now,
      start: options.tailscale ?? 'needs_login',
    });
    this.connections = options.connections ?? 0;
    this.insight = new MockInsight({
      now: this.now,
      home: MOCK_NETWORK,
      selected: (g) => this.selectors.get(g) ?? g,
      flows: () => this.closed,
    });
    if (this.connections) this.networks.set(OFFICE.id, OFFICE);
    this.started = this.now() - 3 * 3600_000;
    this.lastTick = this.now();
    this.file = baseConfig();
    this.text = initialText(this.file);
    const desired = this.captureDesired();
    this.captureActual = { ...desired };
    if (options.capture === 'drift') {
      this.device.capture = { system_proxy: true, tun: true };
      this.captureActual = { system_proxy: false, tun: true };
      this.captureOwned = false;
    }
    this.managed = options.managed ? managedStatus(this.now()) : null;
    if (options.conclusions === 'fixture') {
      this.conclusionSample = sample(this.now());
      for (const n of this.conclusionSample.networks) this.networks.set(n.id, n);
    }
    for (const s of (this.file.subscriptions ?? []) as JsonObject[])
      this.subscriptionUpdated.set(s.name as string, this.now() - 3 * 3_600_000);
    this.seedHistory();
    for (const o of this.outboundList()) {
      if (o.type === 'selector')
        this.selectors.set(o.name as string, (o.default ?? ((o.members ?? []) as string[])[0]) as string);
    }
    this.probeAutoGroups(true);
    // The last test the kernel kept: the first group's members, a while ago.
    for (const r of seeded(
      ['东京 01', '东京 02', '香港 01', '新加坡 01', '美国 01'],
      this.now(),
      this.connections > 0,
    ))
      this.latency.set(r.outbound, r);
    if (this.connections) this.seedConnections();
    for (let i = 0; i < 36 && !this.connections; i++)
      this.openFlow(i % DESTINATIONS.length, false, this.now() - (i * 37_000 + 3000));
    // Some history for the closed and rejected lists.
    for (const id of [...this.flows.keys()].slice(0, this.connections ? 0 : 6))
      this.closeFlow(id, id % 5 ? 'completed' : 'idle_timeout');
    for (let i = 5; i > 0; i--) this.reject(this.now() - (this.connections ? i * 47_000 : 0));
    this.seedHits();
    this.downloaded = 27.4e9;
    this.uploaded = 0.46e9;
    this.rejected = 23;
    this.dropped = 23;
    const sec = Math.floor(this.now() / 1000);
    for (let i = 60; i >= 1; i--) {
      const r = rateAt(sec - i);
      this.seconds.push({
        time_ms: (sec - i) * 1000,
        interval_ms: 1000,
        downloaded_bytes: Math.round(r.down),
        uploaded_bytes: Math.round(r.up),
      });
    }
    for (const o of this.outboundList()) {
      if (o.type === 'selector' || o.type === 'block') continue;
      const share = o.type === 'direct' ? 0.35 : 0.65 / 6;
      this.outboundBytes.set(o.name as string, {
        downloaded_bytes: Math.round(this.downloaded * share),
        uploaded_bytes: Math.round(this.uploaded * share),
      });
    }
    const t = this.now();
    const g = this.generation;
    const day = 86_400_000;
    // Yesterday's start, then today's lines: one without an event, a run of the same error.
    const seed: [number, EventBody][] = [
      [
        t - day - 3_600_000,
        {
          kind: 'lifecycle',
          data: {
            kind: 'started',
            build: this.build,
            generation: g - 1,
            config: CONFIG_PATH,
            control_socket: '/var/run/rivulet.sock',
          },
        },
      ],
      [t - day - 3_590_000, { kind: 'rule_set_updated', data: 'geoip-cn' }],
      [t - 600_000, { kind: 'config_applied', data: { generation: g, actor: 'admin', source: 'write' } }],
      [t - 540_000, { kind: 'selector_changed', data: { group: '节点选择', member: '东京 01' } }],
      [t - 480_000, { kind: 'rule_set_updated', data: 'geosite-cn' }],
      [
        t - 420_000,
        {
          kind: 'overlay_added',
          data: {
            id: 6,
            actor: 'admin',
            created_at_ms: t - 420_000,
            note: '香港 01 临时换到备用端口',
            ops: [],
          },
        },
      ],
      [
        t - 300_000,
        {
          kind: 'observation_added',
          data: {
            id: 3,
            evidence: 4,
            fact: { kind: 'quic_unreachable' },
            path: { kind: 'direct', network: 1 },
            started_ms: t - 300_000,
          },
        },
      ],
      [
        t - 240_000,
        {
          kind: 'latency_tested',
          data: {
            outbound: '香港 01',
            url: TEST_URL,
            tested_at_ms: t - 240_000,
            error: {
              kind: 'tls',
              code: 'latency.tls',
              params: {},
              message: 'TLS handshake failed: unknown certificate authority',
            },
          },
        },
      ],
      [
        t - 200_000,
        {
          kind: 'group_switched',
          data: {
            group: '自动选择',
            network: 'tcp',
            member: '东京 01',
            previous: '香港 01',
            reason: 'failure',
            code: 'group.failure',
            params: {},
          },
        },
      ],
    ];
    for (const [at, e] of seed) this.logEvent(e, at);
    this.log('info', 'tun: refreshed 3 routes on utun9', t - 150_000);
    for (const dt of [90_000, 80_000, 70_000])
      this.logEvent(
        {
          kind: 'component_error',
          data: {
            name: '香港 01',
            target: 'video.example.com:443',
            category: 'timeout',
            message: 'timeout',
            code: 'outbound.timeout',
            params: {},
          },
        },
        t - dt,
      );
    this.logEvent(
      {
        kind: 'routing_problem',
        data: {
          kind: 'resolve_failed',
          name: 'api.example.com',
          category: 'timeout',
          reason: { code: 'dns.timeout', params: {} },
        },
      },
      t - 40_000,
    );
    // The seeds and the flows above were logged out of order; the kernel's log is in time order.
    this.logs.sort((a, b) => a.time_ms - b.time_ms);
    this.logs.forEach((e, i) => (e.seq = i + 1));
  }

  private log(level: LogLevel, message: string, time_ms = this.now(), event?: KernelEvent): void {
    if (LOG_ORDER.indexOf(level) > LOG_ORDER.indexOf(this.logLevel)) return;
    const entry: LogEntry = { seq: ++this.logSeq, time_ms, level, message, ...(event ? { event } : {}) };
    this.logs.push(entry);
    if (this.logs.length > LOG_CAPACITY) this.logs.shift();
    for (const l of this.listeners) l({ kind: 'log', data: entry, generation: this.generation });
  }

  /** The line an event is logged as, with the event, like the daemon's log. */
  private logEvent(e: EventBody, time_ms = this.now()): void {
    const line = this.describe(e);
    if (line) this.log(line[0], line[1], time_ms, e as KernelEvent);
  }

  /**
   * A log line for an event, roughly as the daemon writes it, at the level the daemon's
   * `level_of` gives it; null for the kinds it does not log.
   */
  private describe(e: EventBody): [LogLevel, string] | null {
    switch (e.kind) {
      case 'flow_opened':
        return [
          'debug',
          `flow opened #${e.data.id}: ${e.data.network} ${e.data.inbound} ${e.data.source} -> ${e.data.destination} via ${e.data.route.outbound}`,
        ];
      case 'flow_closed':
        return [
          'debug',
          `flow closed #${e.data.id} (${e.data.reason}) via ${e.data.route.outbound}: ${e.data.uploaded_bytes} B up, ${e.data.downloaded_bytes} B down${e.data.error ? `, ${e.data.error}` : ''}`,
        ];
      case 'flow_rejected':
        return [
          'debug',
          `flow ${e.data.method === 'drop' ? 'dropped' : 'rejected'} #${e.data.id}: ${e.data.network} ${e.data.inbound} ${e.data.source} -> ${e.data.destination} by ${e.data.reason}`,
        ];
      case 'config_applied':
        return [
          'info',
          `configuration generation ${e.data.generation} applied${e.data.actor ? ` by ${e.data.actor}` : ''}`,
        ];
      case 'mode_changed':
        return ['info', `mode changed from ${e.data.previous} to ${e.data.mode}`];
      case 'selector_changed':
        return ['info', `selector ${e.data.group} selects ${e.data.member}`];
      case 'group_switched':
        return [
          'info',
          `group ${e.data.group} switched ${e.data.network} to ${e.data.member ?? 'none'} (${e.data.reason})`,
        ];
      case 'latency_tested':
        return [
          'info',
          `latency test of ${e.data.outbound}: ${e.data.error ? `failed, ${e.data.error.message}` : `${e.data.unified_ms ?? e.data.cold_ms} ms`}`,
        ];
      case 'rule_set_updated':
        return ['info', `rule set ${e.data} updated`];
      case 'subscription_updated':
        return ['info', `subscription ${e.data.name} updated: +${e.data.added} -${e.data.removed}`];
      case 'subscription_failed':
        return ['warn', `subscription ${e.data.name} failed: ${e.data.error}`];
      case 'managed_failed':
        return ['warn', `managed configuration update failed: ${e.data.error}`];
      case 'overlay_added':
      case 'overlay_removed':
      case 'overlay_expired':
        return [
          'info',
          `temporary modification ${e.data.id}${e.data.actor ? ` by ${e.data.actor}` : ''} ${e.kind.slice(8)}`,
        ];
      case 'observation_added':
        return ['info', `observation ${e.data.id} added: ${e.data.fact.kind.replace('_', ' ')}`];
      case 'capture_changed':
        return ['info', `capture changed${e.data.external ? ' externally' : ''}`];
      case 'routing_problem':
        return e.data.kind === 'resolve_failed'
          ? ['warn', `routing resolution of ${e.data.name} failed: ${e.data.category}`]
          : ['warn', e.data.kind.replace('_', ' ')];
      case 'system_resumed':
        return ['info', `system resumed after sleeping ${(e.data.slept_ms / 1000).toFixed(1)} s`];
      case 'component_error':
        return [
          'error',
          `outbound ${e.data.name}: ${e.data.category ?? e.data.message}${e.data.target ? ` (${e.data.target})` : ''}`,
        ];
      case 'lifecycle':
        return e.data.kind === 'started'
          ? ['info', `rivulet ${e.data.build} started with generation ${e.data.generation}`]
          : ['info', e.data.kind.replace('_', ' ')];
      default:
        return null;
    }
  }

  /** Emitted events, before any subscription filter. */
  onEvent(listener: (e: Notice) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  private emit(e: EventBody): void {
    const notice = { ...e, generation: this.generation } as Notice;
    for (const l of this.listeners) l(notice);
    this.logEvent(e);
  }

  // --- configuration layers

  private effective(file = this.file, overlays = this.overlays): JsonObject {
    let config = clone(file);
    for (const o of overlays) config = applyPatch(config, o.ops as PatchOp[]);
    return config;
  }

  private outboundList(config = this.effective()): JsonObject[] {
    return targets(config).filter((o) => o.type !== 'tailscale' && o.type !== 'wireguard');
  }

  private seedHistory(): void {
    const t = this.now();
    const min = 60_000;
    const base = clone(this.file);
    // Generation 37: no 美国 01, no 开发 rule, IPv4 only.
    const f37 = clone(base);
    f37.nodes = (f37.nodes as JsonObject[]).filter((o) => o.name !== '美国 01');
    const group = (f37.groups as JsonObject[]).find((o) => o.name === '节点选择') as JsonObject;
    group.members = (group.members as string[]).filter((m) => m !== '美国 01');
    f37.rules = (f37.rules as JsonObject[]).filter((r) => r.name !== '开发');
    (f37.dns as JsonObject).strategy = 'ipv4_only';
    // 38 adds 美国 01, 39 switches DNS to prefer_ipv4, 42 adds the 开发 rule.
    const f38 = clone(base);
    f38.rules = f37.rules as JsonObject[];
    (f38.dns as JsonObject).strategy = 'ipv4_only';
    const f39 = clone(f38);
    (f39.dns as JsonObject).strategy = 'prefer_ipv4';
    const files = [f37, f38, f39, f39, f39, f39, base, base];

    const statusOverlay: Overlay = {
      id: 5,
      actor: 'agent',
      note: 'status.example.net 改走直连',
      created_at_ms: t - 22 * min,
      expires_at_ms: t + 52 * min,
      ops: [
        {
          op: 'insert_rule',
          section: 'rules',
          before: 0,
          value: {
            name: '服务状态',
            domain: ['status.example.net'],
            to: 'direct',
          },
        },
      ],
      requires: [],
    };
    const portOverlay: Overlay = {
      id: 6,
      actor: 'admin',
      note: '香港 01 临时换到备用端口',
      created_at_ms: t - 8 * min,
      expires_at_ms: t + 52 * min,
      ops: [
        {
          op: 'upsert',
          section: 'nodes',
          name: '香港 01',
          value: { type: 'naive', name: '香港 01', server: 'hk-01.example.net:8443' },
        },
      ],
      requires: [{ section: 'nodes', name: '香港 01' }],
    };
    const expired: Overlay = {
      id: 4,
      actor: 'admin',
      note: 'example.org 临时直连',
      created_at_ms: t - 80 * min,
      expires_at_ms: t - 20 * min,
      ops: [
        {
          op: 'insert_rule',
          section: 'rules',
          before: 0,
          value: {
            name: '临时：example.org',
            domain_suffix: ['example.org'],
            to: 'direct',
          },
        },
      ],
      requires: [],
    };
    const steps: {
      gen: number;
      actor: string | null;
      at: number;
      overlays: Overlay[];
      source: HistorySource;
    }[] = [
      { gen: 37, actor: 'startup', at: t - 2 * 86_400_000, overlays: [], source: 'startup' },
      { gen: 38, actor: 'admin', at: t - 30 * 3600_000, overlays: [], source: 'write' },
      { gen: 39, actor: 'admin', at: t - 26 * 3600_000, overlays: [], source: 'write' },
      { gen: 40, actor: 'admin', at: t - 80 * min, overlays: [expired], source: 'overlay_added' },
      {
        gen: 41,
        actor: 'agent',
        at: t - 22 * min,
        overlays: [expired, statusOverlay],
        source: 'overlay_added',
      },
      { gen: 42, actor: null, at: t - 20 * min, overlays: [statusOverlay], source: 'overlay_expired' },
      { gen: 43, actor: 'admin', at: t - 12 * min, overlays: [statusOverlay], source: 'write' },
      {
        gen: 44,
        actor: 'admin',
        at: t - 8 * min,
        overlays: [statusOverlay, portOverlay],
        source: 'overlay_added',
      },
    ];
    let previous = this.effective(files[0], []);
    steps.forEach((s, i) => {
      const file = files[i] as JsonObject;
      const overlays = s.overlays;
      const config = this.effective(file, overlays);
      const entry: HistoryEntry = {
        actor: s.actor,
        source: s.source,
        applied_at_ms: s.at,
        changes: summarize(previous, config),
        generation: s.gen,
        overlays: overlays.map(slim),
      };
      this.generations.push({
        entry,
        file: clone(file),
        text: initialText(file),
        fromFile: true,
      });
      previous = config;
    });
    this.overlays = [statusOverlay, portOverlay];
    this.nextOverlayId = 7;
  }

  /** What is picked follows a new name. */
  private carryPicks(ops: PatchOp[]): void {
    for (const { op, name, to = '' } of ops) {
      if (op !== 'rename') continue;
      const now = (n: string) => (n === name ? to : n);
      this.selectors = new Map([...this.selectors].map(([group, member]) => [now(group), now(member)]));
    }
  }

  private commit(
    actor: string | null,
    file: JsonObject,
    overlays: Overlay[],
    fromFile: boolean,
    source: HistorySource,
    restored: number | null = null,
  ): number {
    const before = this.effective();
    const after = this.effective(file, overlays);
    this.file = file;
    this.overlays = overlays;
    this.fromFile = fromFile;
    this.generation++;
    this.generations.push({
      entry: {
        actor,
        source,
        applied_at_ms: this.now(),
        changes: summarize(before, after),
        generation: this.generation,
        overlays: overlays.map(slim),
        ...(source === 'rollback' ? { restored } : {}),
      },
      file: clone(file),
      text: this.text,
      fromFile,
    });
    if (this.generations.length > 50) this.generations.shift();
    for (const o of this.outboundList(after)) {
      if (o.type !== 'selector') continue;
      const members = (o.members ?? []) as string[];
      const tag = o.name as string;
      if (!members.includes(this.selectors.get(tag) ?? ''))
        this.selectors.set(tag, (o.default ?? members[0]) as string);
    }
    this.probeAutoGroups(false);
    this.emit({ kind: 'config_applied', data: { generation: this.generation, source, actor } });
    return this.generation;
  }

  // --- device capture

  private captureDesired(): { system_proxy: boolean; tun: boolean } {
    const c = (this.device.capture ?? {}) as JsonObject;
    return { system_proxy: c.system_proxy === true, tun: c.tun === true };
  }

  private proxyListeners(): NonNullable<DaemonInfo['listeners']> {
    const p = activeListener(this.device.proxy);
    return p
      ? [
          {
            kind: 'inbound',
            name: String(p.name ?? 'proxy'),
            protocol: 'mixed',
            addresses: [`127.0.0.1:${String(p.port)}`],
          },
        ]
      : [];
  }

  private captureStatus(): CaptureStatus {
    const proxy = activeListener(this.device.proxy);
    const port = proxy ? Number(proxy.port) : null;
    const desired = this.captureDesired();
    const proxyOff = desired.system_proxy && this.captureActual.system_proxy === false;
    return {
      device_name: 'sandbox-mac',
      platform_controlled: false,
      desired: { ...desired, inbound: desired.system_proxy ? String(proxy?.name ?? 'proxy') : null },
      actual: { ...this.captureActual },
      reason: proxyOff ? 'the effective proxy settings no longer point to mixed-in' : null,
      system_proxy: {
        services: [{ id: 'mock-wifi', name: 'Wi-Fi' }],
        http: { enabled: !!this.captureActual.system_proxy, host: '127.0.0.1', port },
        https: { enabled: !!this.captureActual.system_proxy, host: '127.0.0.1', port },
        socks: { enabled: false, host: null, port: null },
        pac_enabled: false,
        auto_discovery: false,
        owned: this.captureOwned,
      },
      tun: desired.tun
        ? {
            interface: 'utun7',
            interface_present: true,
            routes_present: ['0.0.0.0/1', '128.0.0.0/1'],
            routes_missing: [],
            wake_dns: { code: 'capture.dns_wake_intact', params: {} },
          }
        : null,
    };
  }

  // --- automatic groups

  /**
   * Measures the automatic groups' members: the fastest one known carries TCP, UDP goes to
   * the first member that carries UDP (`香港 02` here, a Snell node), as the kernel would.
   */
  private probeAutoGroups(initial: boolean): void {
    const t = this.now();
    for (const o of this.outboundList()) {
      if (!AUTO_TYPES.includes(o.type as string)) continue;
      const name = o.name as string;
      const members = (o.members ?? []) as string[];
      const was = this.auto.get(name);
      const ms = (m: string) => {
        const r = this.latency.get(m);
        return !r || r.error ? 9999 : (r.unified_ms ?? r.cold_ms ?? 9999);
      };
      let tcp =
        o.type === 'fallback'
          ? (members[0] ?? null)
          : ([...members].sort((a, b) => ms(a) - ms(b))[0] ?? null);
      // Now and then another member measures faster.
      if (!initial && o.type === 'urltest' && this.random() < 0.35)
        tcp = members[(members.indexOf(was?.tcp ?? '') + 1) % members.length] ?? tcp;
      const udp = members.find((m) => m.startsWith('香港 02')) ?? tcp;
      this.auto.set(name, { tcp, udp, probed: initial ? t - 70_000 : t });
      if (was && was.tcp !== tcp)
        this.emit({
          kind: 'group_switched',
          data: { group: name, network: 'tcp', member: tcp, previous: was.tcp, reason: 'probe' },
        });
    }
  }

  private groupStatuses(config = this.effective()): Record<string, GroupStatus> {
    const out: Record<string, GroupStatus> = {};
    const all = this.outboundList(config);
    for (const o of all) {
      const type = o.type as string;
      if (type !== 'selector' && !AUTO_TYPES.includes(type)) continue;
      const name = o.name as string;
      const members = (o.members ?? []) as string[];
      const manual = type === 'selector';
      const a = this.auto.get(name);
      out[name] = {
        kind: type as GroupStatus['kind'],
        manual,
        members,
        tcp: manual ? (this.selectors.get(name) ?? null) : (a?.tcp ?? null),
        udp: manual ? (this.selectors.get(name) ?? null) : (a?.udp ?? null),
        // Probing in the background, as if traffic had used it recently.
        in_use: !manual,
        last_probe_ms: manual ? null : (a?.probed ?? null),
      };
    }
    return out;
  }

  /** What the subscriptions brought, each node once. */
  private importedNodes(config = this.effective()): Record<string, SubscriptionNode[]> {
    const out: Record<string, SubscriptionNode[]> = {};
    for (const o of this.outboundList(config)) {
      if (!o.subscription || o.type === 'selector') continue;
      const node = { name: o.name as string, label: o.display as string, protocol: o.type as string };
      (out[o.subscription as string] ??= []).push(node);
    }
    return out;
  }

  private checkBase(base: number | null | undefined): void {
    if (base !== undefined && base !== null && base !== this.generation) {
      throw new MockRpcError(GENERATION_CONFLICT, 'generation conflict', {
        current_generation: this.generation,
      });
    }
  }

  // --- routing

  private resolveChain(tag: string, config: JsonObject): Hop {
    const chain: string[] = [];
    const selectors: { group: string; member: string }[] = [];
    let current = tag;
    for (let depth = 0; depth < 8; depth++) {
      chain.push(current);
      const o = this.outboundList(config).find((x) => x.name === current);
      if (o && AUTO_TYPES.includes(o.type as string)) {
        const member = this.auto.get(current)?.tcp;
        if (!member) break;
        current = member;
        continue;
      }
      if (!o || o.type !== 'selector') break;
      const member = this.selectors.get(current) ?? (o.default as string);
      selectors.push({ group: current, member });
      current = member;
    }
    return { outbound: current, chain, selectors };
  }

  /**
   * Evaluates the rules like the engine. A rule with `resolve: true` and an IP condition
   * needs the domain's addresses: without `resolve` the explanation stops there.
   */
  private evaluate(
    destination: string,
    network: Network,
    inbound: string | null,
    resolve = true,
    config = this.effective(),
  ) {
    const rules = (config.rules ?? []) as JsonObject[];
    const { host, port } = hostOf(destination);
    const events: Record<string, unknown>[] = [];
    let matched: number | null = null;
    let pending = false;
    let resolution: Record<string, unknown> | null = null;
    for (let i = 0; i < rules.length; i++) {
      const r = rules[i] as JsonObject;
      if (r.resolve === true && r.ip_cidr !== undefined && !isIp(host)) {
        if (!resolve) {
          events.push({ event: 'requested', rule: i, need: 'resolve' });
          pending = true;
          break;
        }
        if (!resolution) {
          const n = [...host].reduce((a, c) => a + c.charCodeAt(0), 0);
          resolution = {
            name: host,
            servers: ['remote-dns'],
            result: { addresses: [`203.0.113.${n % 250}`] },
            elapsed_ms: 24,
          };
          events.push({ event: 'resolved', result: resolution.result, server: 'remote-dns', elapsed_ms: 24 });
        }
      }
      const fail = this.firstFailure(r, { host, port, network, inbound, resolved: resolution !== null });
      if (r.disabled) {
        events.push({
          event: 'rule',
          rule: i,
          name: (r.name as string) ?? null,
          result: 'skipped',
          reason: 'disabled',
        });
        continue;
      }
      events.push({
        event: 'rule',
        rule: i,
        name: (r.name as string) ?? null,
        result: fail ? 'missed' : 'matched',
        reason: fail,
      });
      if (!fail) {
        matched = i;
        break;
      }
    }
    if (pending) return { events, decision: null, hop: null, rule: null, pending: 'resolve', resolution };
    const rule = matched === null ? null : (rules[matched] as JsonObject);
    const rejected = !!rule && rule.action === 'reject';
    const target = (rule ? rule.to : config.final) as string;
    const action = rejected ? { reject: (rule?.method as string) ?? 'default' } : { route: target };
    const hop = rejected ? null : this.resolveChain(target, config);
    return {
      events,
      decision: { rule: matched, action, candidates_disagreed: false, sniff: null },
      hop,
      rule,
      pending: null,
      resolution,
    };
  }

  private firstFailure(
    r: JsonObject,
    f: { host: string; port: number; network: string; inbound: string | null; resolved: boolean },
  ): string | null {
    const arr = (v: Json | undefined) => (Array.isArray(v) ? v : v === undefined ? [] : [v]) as Json[];
    if (Array.isArray(r.any) && !r.any.some((part) => this.firstFailure(part as JsonObject, f) === null))
      return 'any';
    if (r.not && this.firstFailure(r.not as JsonObject, f) === null) return 'not';
    if (r.mode !== undefined && !arr(r.mode).includes(this.mode)) return 'mode';
    if (r.network_type !== undefined && !arr(r.network_type).includes(MOCK_NETWORK.kind))
      return 'network_type';
    if (r.wifi_ssid !== undefined && !arr(r.wifi_ssid).includes(MOCK_NETWORK.wifi_name ?? null))
      return 'wifi_ssid';
    if (r.network !== undefined && !arr(r.network).includes(f.network)) return 'network';
    if (r.ip_protocol !== undefined) {
      const names: Record<string, number> = { tcp: 6, udp: 17, icmp: 1, icmpv6: 58, gre: 47, esp: 50 };
      const own = names[f.network];
      const wanted = arr(r.ip_protocol).map((p) =>
        typeof p === 'string' ? (names[p.toLowerCase()] ?? Number(p)) : p,
      );
      if (own === undefined || !wanted.includes(own)) return 'ip_protocol';
    }
    if (r.inbound !== undefined && !arr(r.inbound).includes(f.inbound)) return 'inbound';
    if (r.port !== undefined && !arr(r.port).includes(f.port)) return 'port';
    if (r.ip_is_private !== undefined) {
      if (!isIp(f.host)) return r.resolve ? 'ip_is_private' : 'resolve_disabled';
      if (isPrivate(f.host) !== r.ip_is_private) return 'ip_is_private';
    }
    if (r.ip_cidr !== undefined) {
      // Only 10.0.0.0/8 in the fixtures; resolved names get documentation addresses outside it.
      if (!isIp(f.host)) return r.resolve && f.resolved ? 'ip_cidr' : 'resolve_disabled';
      const exact = f.host + (f.host.includes(':') ? '/128' : '/32');
      if (!arr(r.ip_cidr).some((v) => v === exact || (v === '10.0.0.0/8' && f.host.startsWith('10.'))))
        return 'ip_cidr';
    }
    if (r.domain !== undefined && !arr(r.domain).includes(f.host)) return 'domain';
    if (
      r.domain_suffix !== undefined &&
      !arr(r.domain_suffix).some((s) => suffixMatch(f.host, s as string))
    ) {
      return 'domain_suffix';
    }
    if (
      r.rule_set !== undefined &&
      !arr(r.rule_set).some((s) => RULE_SET_MEMBERS[s as string]?.includes(f.host))
    ) {
      return 'rule_set';
    }
    return null;
  }

  /** Counts a match of `rule` (null: `final`). */
  private countHit(rule: JsonObject | null, at: number): void {
    // By name, like the kernel; an unnamed rule by its content.
    const key = rule ? ((rule.name as string | undefined) ?? canonical(rule)) : 'final';
    const h = this.hits.get(key) ?? { hits: 0, last: null };
    h.hits++;
    h.last = Math.max(h.last ?? 0, at);
    this.hits.set(key, h);
  }

  /** Matches from before the simulated clients: in proportion to what each rule catches. */
  private seedHits(): void {
    const rules = (this.effective().rules ?? []) as JsonObject[];
    const t = this.now();
    for (const [i, r] of rules.entries()) {
      const h = this.hits.get((r.name as string | undefined) ?? canonical(r));
      if (!h) continue;
      h.hits += Math.round(h.hits * 211 + ((i * 7919) % 400));
      h.last = Math.max(h.last ?? 0, t - ((i * 13_000) % 170_000));
    }
    const f = this.hits.get('final');
    if (f) f.hits += f.hits * 157;
  }

  /** What the rules make of a kept flow: the rule, and where it sends it. */
  private outcome(f: Flow, config: JsonObject): RouteOutcome {
    const port = f.destination.slice(f.destination.lastIndexOf(':') + 1);
    const target = f.domain ? `${f.domain}:${port}` : f.destination;
    const e = this.evaluate(target, f.network === 'udp' ? 'udp' : 'tcp', f.inbound || null, true, config);
    if (!e.rule) return { rule: null, name: null, outbound: (config.final as string) ?? null };
    const index = e.decision?.rule ?? null;
    if (e.rule.action === 'reject') {
      return {
        rule: index,
        name: (e.rule.name as string) ?? null,
        reject: e.rule.method === 'drop' ? 'drop' : 'default',
      };
    }
    return {
      rule: index,
      name: (e.rule.name as string) ?? null,
      outbound: (e.rule.to as string) ?? null,
    };
  }

  /** Shadowed rules: an earlier rule's domain suffixes already cover all of this one's. */
  private findings(config: JsonObject): RuleFinding[] {
    const rules = (config.rules ?? []) as JsonObject[];
    const onlyDomains = (r: JsonObject) =>
      Object.keys(r).every((k) =>
        ['name', 'to', 'action', 'method', 'domain', 'domain_suffix'].includes(k),
      ) &&
      (r.domain !== undefined || r.domain_suffix !== undefined);
    const list = (v: Json | undefined) => (Array.isArray(v) ? v : v === undefined ? [] : [v]) as string[];
    const out: RuleFinding[] = [];
    rules.forEach((r, j) => {
      if (r.ip_cidr !== undefined || r.ip_is_private !== undefined)
        out.push({
          policy: 'route',
          rule: j,
          name: (r.name as string) ?? null,
          level: 'hint',
          message: 'this rule applies only to IP targets',
        });
      if (r.disabled || !onlyDomains(r)) return;
      const names = [...list(r.domain), ...list(r.domain_suffix)];
      const by = rules.findIndex(
        (e, i) =>
          i < j &&
          !e.disabled &&
          Object.keys(e).every((k) => ['name', 'to', 'action', 'method', 'domain_suffix'].includes(k)) &&
          names.every((n) => list(e.domain_suffix).some((s) => suffixMatch(n, s))),
      );
      if (by < 0) return;
      out.push({
        policy: 'route',
        rule: j,
        name: (r.name as string) ?? null,
        level: 'warning',
        message: 'never matches: an earlier rule always matches first',
        shadowed_by: by,
        shadowed_by_name: (rules[by]?.name as string) ?? null,
      });
    });
    return out;
  }

  /** The configuration a `config.plan` or `route.preview` request describes. */
  private candidate(p: PlanRequest): JsonObject {
    const target = 'target' in p ? p.target : null;
    if ('config' in p) return this.effective(checkText(p.config), this.overlays);
    const ops = parsePatch(p.patch);
    if (target === 'overlay')
      return this.effective(this.file, [
        ...this.overlays,
        { id: 0, created_at_ms: this.now(), ops: ops as unknown },
      ]);
    return this.effective(applyPatch(this.file, ops), this.overlays);
  }

  private summaryReason(rule: JsonObject | null, index: number | null, hop: Hop | null): string {
    let text =
      index === null
        ? 'final'
        : rule?.name
          ? `rule ${index + 1} (${rule.name as string})`
          : `rule ${index + 1}`;
    for (const s of hop?.selectors ?? []) text += `, ${s.group} selects ${s.member}`;
    return text;
  }

  // --- simulated clients

  private openFlow(index: number, announce: boolean, openedAt = this.now()): void {
    const [destination, network, inbound, learned] = DESTINATIONS[
      index % DESTINATIONS.length
    ] as (typeof DESTINATIONS)[number];
    const port = destination.slice(destination.lastIndexOf(':') + 1);
    // A reverse-mapped name is known when routing; a sniffed one only after data moved.
    const known = learned?.[1] === 'reverse' ? learned[0] : null;
    const { decision, hop, rule } = this.evaluate(known ? `${known}:${port}` : destination, network, inbound);
    const numeric = /^[\d.]+:\d+$/.test(destination);
    if (!hop) return;
    this.countHit(rule, openedAt);
    const flow: MockFlow = {
      id: this.nextFlowId++,
      destination,
      generation: this.generation,
      inbound,
      network,
      source:
        inbound === 'tun-in'
          ? `198.18.0.1:${50_000 + (this.nextFlowId % 9000)}`
          : `127.0.0.1:${52_000 + (this.nextFlowId % 9000)}`,
      route: {
        outbound: hop.outbound,
        reason: this.summaryReason(rule, decision.rule, hop),
        selectors: hop.selectors,
      },
      state: 'established',
      openedAt,
      started_ms: openedAt,
      domain: numeric ? known : destination.slice(0, destination.lastIndexOf(':')),
      domain_source: numeric ? (known ? 'reverse' : null) : inbound === 'tun-in' ? 'fakeip' : 'request',
      sniffed: learned?.[1] === 'sniff' ? learned[0] : undefined,
      downloaded_bytes: 0,
      uploaded_bytes: 0,
      download_rate: 0,
      upload_rate: 0,
    };
    // Flows that were already open have moved some bytes.
    const age = (this.now() - openedAt) / 1000;
    const r = flowRateAt(flow.id, Math.floor(this.now() / 1000));
    flow.downloaded_bytes = Math.round(r.down * age * 0.6);
    flow.uploaded_bytes = Math.round(r.up * age * 0.6);
    this.flows.set(flow.id, flow);
    if (announce) this.emit({ kind: 'flow_opened', data: this.publicFlow(flow) });
  }

  /** Two in five are still open; the others ended in the last quarter of an hour. */
  private seedConnections(): void {
    const t = this.now();
    for (let i = 0; i < this.connections; i++) {
      const open = i % 5 < 2;
      const ago = open
        ? 2000 + ((i * 37) % 280) * 1000
        : 1000 + Math.floor((i / this.connections) ** 2 * 840_000);
      this.openSite(t - ago - (open ? 0 : 4000 + (i % 6) * 9000), false, open ? null : t - ago);
    }
    this.closed.sort((a, b) => (b.ended_ms ?? 0) - (a.ended_ms ?? 0));
  }

  /** A connection of the sample day, already over when `ended` says when. */
  private openSite(started: number, announce: boolean, ended: number | null = null): void {
    const flow: MockFlow = {
      ...this.insight.open(this.nextFlowId++, this.generation, started),
      openedAt: started,
      downloaded_bytes: 0,
      uploaded_bytes: 0,
      download_rate: 0,
      upload_rate: 0,
    };
    const failed = ended !== null && this.insight.fails(flow);
    if (!failed) {
      flow.downloaded_bytes = 6000 + ((flow.id * 7919) % 5_400_000);
      flow.uploaded_bytes = Math.round(flow.downloaded_bytes / 22) + 900;
    }
    if (ended === null) this.flows.set(flow.id, flow);
    else
      this.closed.push({
        ...this.publicFlow(flow),
        state: 'closed',
        ended_ms: ended,
        timing: failed ? { resolve_ms: 5, failed_stage: 'connect' } : flow.timing,
        end: {
          code: failed ? 'outbound.timeout' : 'flow.completed',
          reason: failed ? 'error' : 'completed',
        },
      });
    if (announce && ended === null) this.emit({ kind: 'flow_opened', data: this.publicFlow(flow) });
  }

  /** As many come as go: one in a hundred of the connections a second. */
  private turnOver(): void {
    const most = Math.max(1, Math.round(this.connections / 100));
    const ids = [...this.flows.keys()];
    for (let i = 0; i < most; i++) {
      this.openSite(this.now(), true);
      const id = ids[Math.floor(this.random() * ids.length)];
      const flow = id === undefined ? undefined : this.flows.get(id);
      if (flow) this.closeFlow(flow.id, this.insight.fails(flow) ? 'error' : 'completed');
    }
  }

  private closeFlow(id: number, reason: FlowEnd['reason']): void {
    const flow = this.flows.get(id);
    if (!flow) return;
    this.flows.delete(id);
    this.closed = [
      {
        ...this.publicFlow(flow),
        state: 'closed' as const,
        download_rate: 0,
        upload_rate: 0,
        ended_ms: this.now(),
        end: { reason, error: reason === 'error' ? 'download: connection reset' : null },
      },
      ...this.closed,
    ].slice(0, Math.max(500, 2 * this.connections));
    this.emit({
      kind: 'flow_closed',
      data: {
        id,
        reason,
        route: flow.route,
        domain: flow.domain ?? null,
        domain_source: flow.domain_source ?? null,
        downloaded_bytes: flow.downloaded_bytes ?? 0,
        uploaded_bytes: flow.uploaded_bytes ?? 0,
        error: reason === 'error' ? 'download: connection reset' : null,
      },
    });
  }

  private publicFlow(f: MockFlow): Flow {
    const { openedAt: _openedAt, sniffed: _sniffed, ...flow } = f;
    return flow;
  }

  /** Advances the simulation; called about once a second. */
  tick(): void {
    const t = this.now();
    this.lastTick = t;
    // The sample's ended conclusions, now and then, for a client that just connected.
    if (this.conclusionSample && Math.floor(t / 1000) % 3 === 0)
      for (const c of this.conclusionSample.ended) this.emit({ kind: 'conclusion_ended', data: c });
    if (this.tailscale.tick())
      this.emit({ kind: 'tailscale_status', data: { ...this.tailscale.status(), complete: true } });
    this.sample(Math.floor(t / 1000) - 1);
    const r = this.random();
    if (this.connections) this.turnOver();
    else if (r < 0.45) this.openFlow(Math.floor(this.random() * DESTINATIONS.length), true);
    if (!this.connections && r > 0.5 && this.flows.size > 24) {
      const ids = [...this.flows.keys()];
      const id = ids[Math.floor(this.random() * ids.length)] as number;
      this.closeFlow(id, this.random() < 0.1 ? 'error' : this.random() < 0.3 ? 'idle_timeout' : 'completed');
    }
    if (this.random() < 0.18) this.reject();
    if ([...this.auto.values()].some((a) => (a.probed ?? 0) < t - 60_000)) this.probeAutoGroups(false);
    for (const o of [...this.overlays]) {
      if (o.expires_at_ms && o.expires_at_ms <= t) {
        this.commit(
          null,
          this.file,
          this.overlays.filter((x) => x.id !== o.id),
          this.fromFile,
          'overlay_expired',
        );
        this.emit({ kind: 'overlay_expired', data: o });
      }
    }
  }

  /** A client tries an address the `广告` rule set refuses. */
  private reject(at = this.now()): void {
    {
      const destination = REJECTED_DESTINATIONS[
        Math.floor(this.random() * REJECTED_DESTINATIONS.length)
      ] as string;
      this.dropped++;
      const rules = (this.effective().rules ?? []) as JsonObject[];
      this.countHit(rules.find((x) => x.name === '广告') ?? null, this.now());
      const data = {
        id: this.nextFlowId++,
        destination,
        inbound: 'tun-in',
        network: 'tcp' as const,
        source: `198.18.0.1:${50_000 + Math.floor(this.random() * 9000)}`,
        cause: 'rule' as const,
        method: 'drop' as const,
        reason: 'rule 3 (广告)',
        // tun-in sees these names through FakeIP.
        domain: destination.slice(0, destination.lastIndexOf(':')),
        domain_source: 'fakeip' as const,
      };
      this.refused = [
        {
          id: data.id,
          destination,
          inbound: data.inbound,
          network: data.network,
          source: data.source,
          generation: this.generation,
          route: { outbound: '', reason: `dropped by ${data.reason}` },
          domain: data.domain,
          domain_source: data.domain_source,
          state: 'rejected',
          started_ms: at,
          ended_ms: at,
          rejection: { cause: data.cause, method: data.method, reason: data.reason },
        } as Flow,
        ...this.refused,
      ].slice(0, 500);
      this.emit({ kind: 'flow_rejected', data });
    }
  }

  /** Samples one second: global and per-flow traffic, then the `traffic` event. */
  private sample(sec: number): void {
    if ((this.seconds.at(-1)?.time_ms ?? 0) >= sec * 1000) return;
    const global = rateAt(sec);
    const outbounds = new Map<string, TrafficBytes>();
    const moved = [];
    for (const f of this.flows.values()) {
      const r = flowRateAt(f.id, sec);
      f.download_rate = Math.round(r.down);
      f.upload_rate = Math.round(r.up);
      if (!r.down && !r.up) continue;
      f.downloaded_bytes = (f.downloaded_bytes ?? 0) + f.download_rate;
      f.uploaded_bytes = (f.uploaded_bytes ?? 0) + f.upload_rate;
      addBytes(outbounds, f.route.outbound, f.download_rate, f.upload_rate);
      const sniffed = f.sniffed;
      if (sniffed) {
        f.domain = sniffed;
        f.domain_source = 'sniff';
        delete f.sniffed;
      }
      moved.push({
        id: f.id,
        ...(sniffed ? { domain: sniffed, domain_source: 'sniff' as const } : {}),
        download_rate: f.download_rate,
        upload_rate: f.upload_rate,
        downloaded_bytes: f.downloaded_bytes,
        uploaded_bytes: f.uploaded_bytes,
      });
    }
    for (const [tag, b] of outbounds) addBytes(this.outboundBytes, tag, b.downloaded_bytes, b.uploaded_bytes);
    const point: TrafficPoint = {
      time_ms: sec * 1000,
      interval_ms: 1000,
      downloaded_bytes: Math.round(global.down),
      uploaded_bytes: Math.round(global.up),
      outbounds: Object.fromEntries(outbounds),
    };
    this.downloaded += point.downloaded_bytes;
    this.uploaded += point.uploaded_bytes;
    this.seconds = [...this.seconds, point].filter((p) => p.time_ms > point.time_ms - 60_000);
    for (const l of this.listeners) {
      l({ kind: 'traffic', data: { point, flows: moved }, generation: this.generation });
      l({ kind: 'traffic_total', data: point, generation: this.generation });
    }
  }

  /** Coarser points: simulated averages for finished intervals, the running one from the seconds. */
  private coarse(step: number, count: number): TrafficPoint[] {
    const t = this.now();
    const current = Math.floor(t / step) * step;
    const out: TrafficPoint[] = [];
    for (let i = count - 1; i >= 1; i--) {
      const start = current - i * step;
      const r = averageAt(start, step);
      out.push({
        time_ms: start,
        interval_ms: step,
        downloaded_bytes: Math.round((r.down * step) / 1000),
        uploaded_bytes: Math.round((r.up * step) / 1000),
      });
    }
    const running = this.seconds.filter((p) => p.time_ms >= current);
    const r = averageAt(current, step);
    const before = Math.max(0, (Math.min(...running.map((p) => p.time_ms), t) - current) / 1000);
    out.push({
      time_ms: current,
      interval_ms: step,
      partial: true,
      downloaded_bytes: Math.round(r.down * before + running.reduce((a, p) => a + p.downloaded_bytes, 0)),
      uploaded_bytes: Math.round(r.up * before + running.reduce((a, p) => a + p.uploaded_bytes, 0)),
    });
    return out;
  }

  /** What the pages of `config.get` hold. */
  view(): ConfigView {
    return {
      ...(this.fromFile && ruleNotes(this.text, (this.effective().rules ?? []) as JsonObject[])),
      config: this.effective() as unknown,
      file: {
        config: clone(this.file) as unknown,
        from_file: this.fromFile,
        path: CONFIG_PATH,
        text: this.fromFile ? this.text : null,
      },
      generation: this.generation,
      overlays: clone(this.overlays),
    };
  }

  // --- methods

  handle<M extends MethodName>(
    method: M,
    params: Methods[M]['params'],
    actor: string | null,
  ): Methods[M]['result'] {
    const fn = (this.methods as Record<string, (p: unknown, actor: string | null) => unknown>)[method];
    if (!fn) throw new MockRpcError(-32601, 'Method not found');
    return fn.call(this, params ?? {}, actor) as Methods[M]['result'];
  }

  // The methods left out use the real kernel for system observations or
  // network I/O.
  private readonly methods: {
    [M in Exclude<MethodName, 'config.import' | 'config.convert' | `profile.${string}`>]: (
      p: Methods[M]['params'],
      actor: string | null,
    ) => Methods[M]['result'];
  } = {
    'daemon.info': (): DaemonInfo => ({
      version: '0.1.0-mock',
      // `RIVULET_MOCK_BUILD` changes it while the mock runs, as a restarted daemon would.
      build: process.env.RIVULET_MOCK_BUILD ?? this.build,
      features: ['panel'],
      generation: this.generation,
      network: this.networks.get(MOCK_NETWORK.id),
      listeners: [
        ...this.proxyListeners(),
        { kind: 'inbound', name: 'tun-in', protocol: 'tun', addresses: [] },
        { kind: 'inbound', name: 'dns-in', protocol: 'dns', addresses: ['127.0.0.1:5353'] },
      ],
      overlays: {
        count: this.overlays.length,
        next_expiry_ms: this.overlays.reduce<number | null>(
          (m, o) => (o.expires_at_ms && (m === null || o.expires_at_ms < m) ? o.expires_at_ms : m),
          null,
        ),
      },
    }),
    // The mock has no new executable to hand over to.
    'daemon.upgrade': (): never => {
      throw new MockRpcError(UNSUPPORTED, 'this daemon cannot upgrade itself');
    },
    'daemon.update': (): never => {
      throw new MockRpcError(UNSUPPORTED, 'this daemon cannot update itself');
    },
    'update.install': localUpdateOnly,
    'update.status': localUpdateOnly,
    'update.check': localUpdateOnly,
    'update.download': localUpdateOnly,
    'update.take': localUpdateOnly,
    'update.cancel': localUpdateOnly,
    'update.set': localUpdateOnly,
    // The mock never stands by.
    'standby.get': (): Standby => ({ standby: false }),
    'standby.set': (): never => {
      throw new MockRpcError(UNSUPPORTED, 'this daemon cannot stand by');
    },
    // The mock is paired with nothing.
    'link.status': () => ({ devices: [] }),
    'follow.status': () => null,
    'link.pair': notPaired,
    'link.cancel_pairing': notPaired,
    'link.join': notPaired,
    'link.rename': notPaired,
    'link.remove': notPaired,
    'link.allow': notPaired,
    'link.disallow': notPaired,
    'link.allow_follow': notPaired,
    'link.disallow_follow': notPaired,
    'link.query': notPaired,
    'link.allow_manage': notPaired,
    'link.change': notPaired,
    'link.profiles': notPaired,
    'follow.start': notPaired,
    'follow.update': notPaired,
    'follow.stop': notPaired,
    'network.list': (): NetworkIdentity[] => [...this.networks.values()],
    'network.set_name': (p: NetworkNaming): NetworkIdentity => {
      const id = p.network === 'current' ? MOCK_NETWORK.id : p.network;
      const n = this.networks.get(id);
      if (!n) throw new MockRpcError(NOT_FOUND, `no network ${id}`);
      const name = p.name?.trim() || null;
      const named: NetworkIdentity = name
        ? { ...n, name, name_source: 'user' }
        : n.wifi_name
          ? { ...n, name: n.wifi_name, name_source: 'wifi' }
          : { ...n, name: `Wi-Fi · ${n.gateway}`, name_source: 'derived' };
      this.networks.set(id, named);
      this.emit({ kind: 'network_named', data: named });
      return named;
    },
    'network.report_wifi_name': (): never => {
      throw new MockRpcError(UNSUPPORTED, 'the mock reads no Wi-Fi name');
    },
    'config.get': ({ generation, offset = 0 }): ConfigPage => {
      if (generation != null && generation !== this.generation)
        throw new MockRpcError(UNSUPPORTED, 'the mock keeps no earlier contents');
      const text = JSON.stringify(this.view());
      const next = offset + PAGE;
      return {
        generation: this.generation,
        revision: `${this.generation}.${text.length}`,
        text: text.slice(offset, next),
        ...(next < text.length ? { next } : {}),
      };
    },
    'device.get': () => ({ generation: this.generation, settings: clone(this.device) as unknown }),
    'device.set': (p, actor) => {
      this.checkBase(p.base_generation);
      const changes = p.changes as Record<string, Json>;
      // Over HTTP the kernel keeps `control` as it is (ControlGuard::Locked).
      if (
        'control' in changes &&
        JSON.stringify(changes.control) !== JSON.stringify(this.device.control ?? null)
      )
        throw new MockRpcError(
          FORBIDDEN,
          'the control section (accounts, local users, HTTP port) can only be changed through the configuration file or the local control socket',
        );
      if (changes.capture && typeof changes.capture === 'object' && 'mode' in changes.capture)
        throw new MockRpcError(INVALID_CONFIG, 'expected the system_proxy and tun switches');
      const next = clone(this.device);
      for (const [key, value] of Object.entries(p.changes as Record<string, Json>)) {
        if (key === 'endpoints' && value !== null && typeof value === 'object' && !Array.isArray(value)) {
          const endpoints = { ...((next.endpoints ?? {}) as JsonObject) };
          for (const [name, identity] of Object.entries(value)) {
            if (identity === null) Reflect.deleteProperty(endpoints, name);
            else endpoints[name] = clone(identity);
          }
          next.endpoints = endpoints;
        } else if (value === null) Reflect.deleteProperty(next, key);
        else next[key] = clone(value);
      }
      this.device = next;
      if (!activeListener(next.proxy)) this.captureActual.system_proxy = false;
      return { generation: this.commit(actor, this.file, this.overlays, this.fromFile, 'device') };
    },
    'capture.get': () => this.captureStatus(),
    'capture.set': (p) => {
      if (p.system_proxy && !activeListener(this.device.proxy))
        throw new MockRpcError(NOT_FOUND, 'no mixed or HTTP inbound for the system proxy');
      const next = { ...this.captureDesired() };
      if (p.system_proxy !== undefined && p.system_proxy !== null) next.system_proxy = p.system_proxy;
      if (p.tun !== undefined && p.tun !== null) next.tun = p.tun;
      this.device = { ...this.device, capture: next };
      // Setting a switch again applies it again: an external change is undone.
      this.captureActual = { ...next };
      this.captureOwned = true;
      const status = this.captureStatus();
      this.emit({ kind: 'capture_changed', data: { external: false, status: clone(status) } });
      return status;
    },
    'managed.status': () => clone(this.managed),
    'managed.update': () => {
      if (!this.managed) throw new MockRpcError(NOT_FOUND, 'no managed configuration source');
      const t = this.now();
      this.managed = { ...this.managed, failure: null, checked_at_ms: t };
      return clone(this.managed);
    },
    'config.takeover': (p, actor) => {
      if (!this.managed) throw new MockRpcError(NOT_FOUND, 'no managed configuration source');
      this.checkBase(p.base_generation);
      this.provider = this.managed;
      this.managed = null;
      return {
        generation: this.commit(
          actor ?? p.actor ?? null,
          this.file,
          this.overlays,
          this.fromFile,
          'takeover',
        ),
      };
    },
    'config.hand_back': (p, actor) => {
      if (!this.provider) throw new MockRpcError(NOT_FOUND, 'the configuration did not come from a provider');
      if (p.base_generation != null) this.checkBase(p.base_generation);
      this.managed = this.provider;
      this.provider = null;
      return {
        generation: this.commit(actor ?? p.actor ?? null, this.file, this.overlays, this.fromFile, 'write'),
      };
    },
    'config.facts': () => ({ generation: this.generation, facts: [] }),
    'config.history': () => this.generations.map((g) => clone(g.entry)),
    'config.plan': (p): Preview => {
      const target = 'target' in p ? p.target : null;
      // Like the kernel: a complete text can be previewed as a write, not as an overlay.
      if (target === 'overlay' && 'config' in p)
        throw new MockRpcError(INVALID_PARAMS, 'target overlay applies to a patch');
      let nextFile = this.file;
      let nextOverlays = this.overlays;
      if ('config' in p) nextFile = checkText(p.config);
      else {
        const ops = parsePatch(p.patch);
        if (target === 'overlay') {
          nextOverlays = [...this.overlays, { id: 0, created_at_ms: this.now(), ops: ops as unknown }];
        } else {
          nextFile = applyPatch(this.file, ops);
          // An insert made permanent invalidates the same named insert above it.
          if (target === 'write')
            nextOverlays = this.overlays.filter(
              (o) =>
                !(o.ops as PatchOp[]).some(
                  (item) =>
                    item.op === 'insert_rule' &&
                    ops.some(
                      (op) =>
                        op.op === 'insert_rule' &&
                        op.section === item.section &&
                        canonical(op.value ?? null) === canonical(item.value ?? null),
                    ),
                ),
            );
        }
      }
      const before = this.effective();
      const after = this.effective(nextFile, nextOverlays);
      const diff = diffConfigs(before, after);
      const touched = new Set(diff.components.filter((c) => c.kind === 'outbound').map((c) => c.name));
      let affected = 0;
      for (const f of this.flows.values()) {
        const hop = this.resolveChain(f.route.outbound, before);
        if (touched.has(f.route.outbound) || hop.chain.some((t) => touched.has(t))) affected++;
        else if (diff.route_rules_changed) {
          const now = this.evaluate(f.destination, f.network, f.inbound);
          const was = now.hop?.outbound;
          if (was !== f.route.outbound) affected++;
        }
      }
      if (diff.route_rules_changed && affected === 0) affected = Math.min(2, this.flows.size);
      const dnsTouched = diff.dns_settings_changed;
      return {
        base_generation: this.generation,
        affected_flows: affected,
        facts: [],
        diff,
        rebuilt: dnsTouched ? [{ kind: 'outbound', name: 'direct', reason: 'dns.strategy changed' }] : [],
        invalidated: [],
        file:
          target !== 'write' || !p.file
            ? null
            : 'patch' in p
              ? editText(this.text, parsePatch(p.patch))
              : p.config,
        findings: this.findings(after),
      };
    },
    'config.apply': (p, actor) => {
      this.checkBase(p.base_generation);
      const next =
        'config' in p.input ? checkText(p.input.config) : applyPatch(this.file, parsePatch(p.input.patch));
      return { generation: this.commit(p.actor ?? actor, next, this.overlays, false, 'apply') };
    },
    'config.rollback': (p, actor) => {
      this.checkBase(p.base_generation);
      const g = this.generations.find((x) => x.entry.generation === p.generation);
      if (!g) throw new MockRpcError(NOT_FOUND, `generation ${p.generation}`);
      this.text = g.text;
      return {
        generation: this.commit(actor, clone(g.file), this.overlays, g.fromFile, 'rollback', p.generation),
      };
    },
    'config.write': (p, actor) => {
      this.checkBase(p.base_generation);
      if ((p.patch == null) === (p.config == null))
        throw new MockRpcError(
          INVALID_PARAMS,
          'config.write takes either a patch or a complete configuration',
        );
      let next: JsonObject;
      if (p.config != null) {
        // Written as given, comments and layout included.
        next = checkText(p.config);
        this.text = p.config;
      } else {
        const ops = parsePatch(p.patch ?? '[]');
        next = applyPatch(this.file, ops);
        this.text = editText(this.text, ops);
        this.carryPicks(ops);
      }
      return {
        generation: this.commit(
          p.actor ?? actor,
          next,
          this.overlays.filter((o) => !p.replaces_overlays?.includes(o.id)),
          true,
          'write',
        ),
      };
    },
    'overlay.add': (p, actor) => {
      this.checkBase(p.base_generation);
      const ops = parsePatch(p.patch);
      const overlay: Overlay = {
        id: this.nextOverlayId++,
        actor: p.actor ?? actor,
        note: p.note ?? null,
        created_at_ms: this.now(),
        expires_at_ms: p.expires_in_ms ? this.now() + p.expires_in_ms : null,
        ops: ops as unknown,
        requires: ops
          .filter((o) => (o.op === 'upsert' || o.op === 'remove' || o.op === 'rename') && o.section && o.name)
          .map((o) => ({ section: o.section as OverlayTarget['section'], name: o.name as string })),
      };
      this.effective(this.file, [...this.overlays, overlay]);
      this.carryPicks(ops);
      const generation = this.commit(
        overlay.actor ?? null,
        this.file,
        [...this.overlays, overlay],
        this.fromFile,
        'overlay_added',
      );
      this.emit({ kind: 'overlay_added', data: clone(overlay) });
      return { id: overlay.id, generation, expires_at_ms: overlay.expires_at_ms };
    },
    'overlay.list': () => clone(this.overlays),
    'overlay.remove': (p, actor) => {
      const o = this.overlays.find((x) => x.id === p.id);
      if (!o) throw new MockRpcError(NOT_FOUND, `overlay ${p.id}`);
      const generation = this.commit(
        p.actor ?? actor,
        this.file,
        this.overlays.filter((x) => x.id !== p.id),
        this.fromFile,
        'overlay_removed',
      );
      this.emit({ kind: 'overlay_removed', data: clone(o) });
      return { generation };
    },
    // The node 「UDP 节点」 starts on, failing since a few minutes before the start.
    'conclusions.list': (p) => {
      if (!this.conclusionSample) return [nodeDown(this.started - 4 * 60_000)];
      return this.conclusionSample.holding.filter((c) => p.all || c.level !== 'record_only');
    },
    'attention.list': (): AttentionItem[] => {
      const since = this.started - 4 * 60_000;
      return [
        {
          key: 'node_down:香港 02',
          level: 'connectivity',
          conclusion_level: 'needs_you',
          since_ms: since,
          updated_ms: since,
          text: 'conclusion.node_down',
          kind: 'node_down',
          data: { outbound: '香港 02', group: 'UDP 节点', stage: 'tls', failures: 8, window_ms: 42_000 },
        },
      ];
    },
    // The mock makes no connections, so it never has an observation.
    'observations.list': () => [],
    'observations.clear': (p) => {
      throw new MockRpcError(NOT_FOUND, `observation ${p.id}`);
    },
    'agent.changes': (): AgentChange[] => [],
    'agent.undo': () => {
      throw new MockRpcError(NOT_FOUND, 'no such change');
    },
    'captive.bypass': () => {
      throw new MockRpcError(INVALID_PARAMS, 'the network has no captive portal');
    },
    'state.get': (): RuntimeState => {
      const config = this.effective();
      const t = this.now();
      const components = [
        ...['mixed-in', 'tun-in', 'dns-in'].map((name) => ({ kind: 'inbound', name, status: 'running' })),
        ...this.outboundList(config)
          .filter((c) => !c.subscription || c.type === 'selector')
          .map((c) => ({
            kind: 'outbound',
            name: c.name as string,
            status: 'ready',
          })),
        { kind: 'endpoint', name: 'ts', status: 'running' },
        // `listen_port: 0` in the device settings: the system chose the port.
        {
          kind: 'endpoint',
          name: 'wg',
          status: 'running',
          listen_port: 51820,
          peers: [
            {
              public_key: 'bWlycm9yLWV4YW1wbGUtcHVibGljLWtleS0wMDAwMDA9',
              online: true,
              last_handshake_ms: t - 42_000,
              rx_bytes: 18_400_000,
              tx_bytes: 2_100_000,
            },
          ],
        },
      ];
      return {
        components,
        mode: this.mode,
        selectors: Object.fromEntries(this.selectors),
        latency: Object.fromEntries(this.latency),
        modes: modes(config, this.mode),
        groups: this.groupStatuses(config),
        subscriptions: this.importedNodes(config),
      };
    },
    // Each outbound's result arrives as a `latency_tested` event when its test ends; the
    // reply comes once all have.
    'outbounds.test': (p) => {
      const all = this.outboundList();
      const byTag = new Map(all.map((o) => [o.name as string, o]));
      const roots = p.outbounds?.length
        ? p.outbounds
        : all.filter((o) => o.type === 'selector').map((o) => o.name as string);
      for (const tag of roots)
        if (!byTag.has(tag)) throw new MockRpcError(NOT_FOUND, `outbound or endpoint '${tag}'`);
      const seen = new Set<string>();
      const tested: string[] = [];
      const visit = (tag: string): void => {
        if (seen.has(tag)) return;
        seen.add(tag);
        const o = byTag.get(tag);
        if (o?.type === 'selector') ((o.members ?? []) as string[]).forEach(visit);
        else if (o) tested.push(tag);
      };
      roots.forEach(visit);
      const url = p.url ?? TEST_URL;
      const runs = tested.map(
        (tag) =>
          new Promise<LatencyResult>((done) => {
            const { result, takes } = simulate(tag, url, this.now(), this.random(), this.connections > 0);
            setTimeout(() => {
              this.latency.set(tag, result);
              this.emit({ kind: 'latency_tested', data: clone(result) });
              done(result);
            }, takes);
          }),
      );
      return Promise.all(runs) as unknown as LatencyResult[];
    },
    'selector.select': (p) => {
      const group = this.outboundList().find((o) => o.name === p.group && o.type === 'selector');
      if (!group) {
        if (this.auto.has(p.group))
          throw new MockRpcError(INVALID_PARAMS, `group ${p.group} chooses its members automatically`);
        throw new MockRpcError(NOT_FOUND, `selector ${p.group}`);
      }
      if (!((group.members ?? []) as string[]).includes(p.member)) {
        throw new MockRpcError(INVALID_PARAMS, `${p.member} is not a member of ${p.group}`);
      }
      const old = this.selectors.get(p.group);
      this.selectors.set(p.group, p.member);
      this.emit({ kind: 'selector_changed', data: { group: p.group, member: p.member } });
      const policy = p.connection_policy ?? group.connection_policy ?? 'disconnect';
      if (old !== p.member && policy === 'disconnect') {
        for (const f of [...this.flows.values()])
          if (f.route.outbound === old) this.closeFlow(f.id, 'selector_changed');
      }
      return {};
    },
    'mode.set': (p, actor) => {
      const previous = this.mode;
      this.mode = p.mode;
      if (previous !== p.mode)
        this.emit({
          kind: 'mode_changed',
          data: { mode: p.mode, previous, actor: actor ?? p.actor ?? null },
        });
      return {};
    },
    'flows.list': (p) => {
      const filter = p?.filter ?? {};
      const scope = p?.scope ?? 'active';
      const source: Flow[] =
        scope === 'closed' ? this.closed : scope === 'rejected' ? this.refused : [...this.flows.values()];
      const { since_ms: since, until_ms: until } = p ?? {};
      const all = source.filter(
        (f) =>
          (filter.id == null || f.id === filter.id) &&
          (filter.inbound == null || f.inbound === filter.inbound) &&
          (filter.network == null || f.network === filter.network) &&
          (filter.network_id == null || f.network_id === filter.network_id) &&
          (filter.service == null || f.target?.site?.key === filter.service) &&
          (filter.origin_key == null || f.origin?.key === filter.origin_key) &&
          (filter.outbound == null || f.route.outbound === filter.outbound) &&
          (scope === 'active' ||
            ((since == null || (f.ended_ms ?? 0) >= since) && (until == null || (f.ended_ms ?? 0) < until))),
      );
      const offset = p?.offset ?? 0;
      const limit = p?.limit ?? 100;
      return {
        total: all.length,
        flows: all.slice(offset, offset + limit).map((f) => this.publicFlow(f as MockFlow)),
      };
    },
    'flows.groups': (p) => {
      const by = p?.by ?? 'origin';
      const kept = [...this.flows.values(), ...this.closed, ...this.refused].filter(
        (f) => !(p?.exclude_rivulet && f.origin?.kind === 'rivulet'),
      );
      const ends = (f: Flow) => (by === 'origin' ? [f.origin, f.target] : [f.target, f.origin]);
      const label = (end: { kind: string; key: string } | null | undefined) =>
        end ? `${end.kind}\0${end.key}` : '';
      const count = (group: FlowGroup, f: Flow) => {
        const ended = f.state === 'closed' || f.state === 'rejected';
        group.flows += 1;
        if (f.state === 'rejected') group.rejected = (group.rejected ?? 0) + 1;
        else if (f.state === 'closed') group.failed = (group.failed ?? 0) + (f.timing?.failed_stage ? 1 : 0);
        else group.active = (group.active ?? 0) + 1;
        group.uploaded_bytes = (group.uploaded_bytes ?? 0) + (f.uploaded_bytes ?? 0);
        group.downloaded_bytes = (group.downloaded_bytes ?? 0) + (f.downloaded_bytes ?? 0);
        const last = ended ? (f.ended_ms ?? f.started_ms ?? 0) : (f.started_ms ?? 0);
        group.last_ms = Math.max(group.last_ms ?? 0, last);
      };
      const make = (axis: 'origin' | 'target', end: Flow['origin'] | Flow['target']): FlowGroup =>
        axis === 'origin'
          ? { origin: end as Flow['origin'], flows: 0, groups: [] }
          : {
              target: end ? { ...(end as NonNullable<Flow['target']>), host: null } : null,
              flows: 0,
              groups: [],
            };
      const other = by === 'origin' ? 'target' : 'origin';
      const top = new Map<string, { group: FlowGroup; inner: Map<string, FlowGroup> }>();
      for (const f of kept) {
        const [first, second] = ends(f);
        const outer = top.get(label(first)) ?? { group: make(by, first), inner: new Map() };
        top.set(label(first), outer);
        count(outer.group, f);
        const inner = outer.inner.get(label(second)) ?? make(other, second);
        outer.inner.set(label(second), inner);
        count(inner, f);
      }
      const recent = (a: FlowGroup, b: FlowGroup) => (b.last_ms ?? 0) - (a.last_ms ?? 0);
      const groups = [...top.values()]
        .map(({ group, inner }) => ({ ...group, groups: [...inner.values()].sort(recent) }))
        .sort(recent);
      return { by, groups: groups.slice(0, p?.limit ?? 500), total: groups.length };
    },
    'flows.close': (p) => {
      if ('flow_id' in p.selection) {
        if (!this.flows.has(p.selection.flow_id))
          throw new MockRpcError(NOT_FOUND, `flow ${p.selection.flow_id}`);
        this.closeFlow(p.selection.flow_id, 'closed');
        return { closed: 1 };
      }
      const page = this.methods['flows.list'](p.selection.page, null);
      for (const f of page.flows) this.closeFlow(f.id, 'closed');
      return { closed: page.flows.length };
    },
    'route.explain': (p) => {
      if ('flow_id' in p) {
        const f = this.flows.get(p.flow_id);
        if (!f) throw new MockRpcError(NOT_FOUND, `flow ${p.flow_id}`);
        const e = this.evaluate(f.destination, f.network, f.inbound);
        return {
          flow: f.id,
          generation: f.generation,
          inbound: f.inbound,
          destination: f.destination,
          state: f.state,
          trace: { events: e.events, decision: e.decision },
          pending: null,
          route: e.hop,
          resolution: null,
          summary: f.route,
        };
      }
      if (!/:\d+$/.test(p.destination)) {
        throw new MockRpcError(INVALID_PARAMS, `expected host:port, got '${p.destination}'`);
      }
      const network = p.network ?? 'tcp';
      const e = this.evaluate(p.destination, network, p.inbound ?? null, p.resolve === true);
      return {
        generation: this.generation,
        destination: p.destination,
        network,
        inbound: p.inbound ?? null,
        mode: this.mode,
        trace: { events: e.events, decision: e.decision },
        pending: e.pending,
        route: e.hop,
        resolution: e.resolution,
      };
    },
    'dns.query': (p) => {
      const cn = RULE_SET_MEMBERS['geosite-cn']?.includes(p.domain) ?? false;
      const lan = /\.(lan|local|home\.arpa)$/.test(p.domain);
      const server = cn || lan ? 'lan-dns' : 'remote-dns';
      const n = [...p.domain].reduce((a, c) => a + c.charCodeAt(0), 0);
      return {
        generation: this.generation,
        name: p.domain,
        query_type: (p.query_type ?? 'A').toUpperCase(),
        origin: p.origin ?? 'route',
        shortcut: null,
        rules: {
          events: [
            {
              event: 'rule',
              rule: 0,
              name: null,
              result: lan ? 'matched' : 'missed',
              reason: lan ? null : 'domain_suffix',
            },
            ...(lan
              ? []
              : [
                  {
                    event: 'rule',
                    rule: 1,
                    name: null,
                    result: cn ? 'matched' : 'missed',
                    reason: cn ? null : 'rule_set',
                  },
                ]),
          ],
          decision: { rule: lan ? 0 : cn ? 1 : null, action: { server }, candidates_disagreed: false },
        },
        selection: { action: 'server', server },
        answer_server: server,
        servers: [
          server === 'lan-dns'
            ? {
                name: 'lan-dns',
                kind: 'udp',
                address: '192.168.1.1',
                detour: null,
                cache: { enabled: true, min_ttl: 0, serve_stale: false, max_stale_secs: 0 },
                encrypted: false,
                egress: 'direct',
                plaintext_direct: true,
              }
            : {
                name: 'remote-dns',
                kind: 'doh',
                address: 'dns.example.net',
                detour: '节点选择',
                cache: { enabled: true, min_ttl: 0, serve_stale: false, max_stale_secs: 0 },
                encrypted: true,
                egress: '节点选择',
                plaintext_direct: false,
              },
        ],
        cache: n % 3 === 0 ? 'hit' : 'miss',
        group: null,
        result: {
          rcode: 'noerror',
          kind: 'real',
          addresses: [`203.0.113.${n % 250}`],
          ttl: 300,
          error: null,
        },
        elapsed_ms: n % 3 === 0 ? 0 : 18 + (n % 40),
      };
    },
    'stats.get': (): Stats => ({
      active_flows: this.flows.size,
      downloaded_bytes: Math.round(this.downloaded),
      uploaded_bytes: Math.round(this.uploaded),
      rejected_flows: this.rejected,
      dropped_flows: this.dropped,
      resident_bytes: 18_400_000 + (Math.floor((this.now() - this.started) / 7000) % 9) * 120_000,
      outbounds: [...this.outboundBytes].map(([tag, b]) => ({
        name: tag,
        ...b,
        active_flows: [...this.flows.values()].filter((f) => f.route.outbound === tag).length,
      })),
    }),
    // Not asked by the panel: nothing measured.
    'insight.services': () => {
      const now = this.now();
      return {
        rows: [],
        since_ms: now - 900_000,
        until_ms: now,
      };
    },
    'insight.history': () => ({ series: [] }),
    'insight.export': () => ({}),
    'insight.timeline': () => {
      const now = this.now();
      return { entries: [], since_ms: now - 3600_000, until_ms: now };
    },
    'insight.review': (q) => {
      const now = this.now();
      const until = Math.min(q.until_ms ?? now + 1, now + 1);
      const start = q.since_ms ?? Math.max(0, until - 900_000);
      const since = Math.min(until, Math.max(start, now - 3600_000));
      return {
        since_ms: since,
        until_ms: until,
        closed: 0,
        failed: 0,
        partial: since !== start,
        burst_count: 0,
        bursts: [],
        history: [],
        history_truncated: false,
      };
    },
    'insight.incidents': (q) => {
      const now = this.now();
      const since = Math.max(q.since_ms ?? 0, now - 7 * 86_400_000);
      return { as_of_ms: now, since_ms: since, truncated: false, routing_loops: [] };
    },
    'insight.findings': () => ({ at_ms: this.now(), findings: [] }),
    'insight.outbounds': () => ({ at_ms: this.now(), outbounds: [] }),
    'insight.nodes': () => {
      const today = new Date(this.now()).toISOString().slice(0, 10);
      return { at_ms: this.now(), since_day: today, until_day: today, nodes: [] };
    },
    'insight.node': (q: { outbound: string }) => ({
      at_ms: this.now(),
      outbound: q.outbound,
      hour_stage: 'node_rtt',
      days: [],
      hours: [],
      networks: [],
    }),
    'insight.networks': () => {
      const now = this.now();
      return { at_ms: now, since_ms: now - 7 * 86_400_000, until_ms: now, networks: [] };
    },
    'insight.report': () => {
      const now = this.now();
      const report = { version: 1, at_ms: now, since_ms: now - 3_600_000, until_ms: now, records: {} };
      return { lines: [JSON.stringify({ kind: 'report', report })] };
    },
    'insight.overview': (q) => this.insight.overview(q),
    'insight.problems': (q) => ({ at_ms: this.now(), problems: this.insight.problems(q.network_id) }),
    'insight.problem': (q) => found(this.insight.problem(q.id), `problem ${q.id}`),
    'insight.sites': (q) => this.insight.sites(q),
    'insight.site': (q) => found(this.insight.site(q), `site ${q.site}`),
    'insight.outbound_usage': (q) => this.insight.outbounds(q),
    'insight.origins': (q) => this.insight.origins(q),
    'insight.apps': (q) => this.insight.apps(q),
    // The mock opens no connection of its own, so it knows no site's picture.
    'insight.icon': (q) => ({ domain: q.service, image: null }),
    'diagnose.run': (q) => {
      const target = q.target.replace(/^\w+:\/\//, '').replace(/\/.*$/, '');
      const { decision, hop, rule } = this.evaluate(
        /:\d+$/.test(target) ? target : `${target}:443`,
        q.network ?? 'tcp',
        'tun-in',
      );
      return this.insight.diagnosis(target, this.generation, {
        chain: hop?.chain ?? [],
        outbound: hop?.outbound ?? null,
        rule: decision?.rule ?? null,
        rule_name: (rule?.name as string | undefined) ?? null,
        reject: hop ? null : 'default',
        trace: {},
      });
    },
    'insight.targets': () => {
      const now = this.now();
      return { at_ms: now, since_ms: now - 86_400_000, until_ms: now, targets: [] };
    },
    'traffic.history': (q: TrafficQuery) => {
      const resolution = q.resolution ?? 'second';
      const points =
        resolution === 'second'
          ? this.seconds
          : resolution === 'minute'
            ? this.coarse(60_000, 60)
            : resolution === 'hour'
              ? this.coarse(3_600_000, 35 * 24)
              : this.coarse(15 * 60_000, 48 * 4);
      return {
        resolution,
        points: points.filter(
          (p) =>
            (q.since_ms == null || p.time_ms >= q.since_ms) && (q.until_ms == null || p.time_ms < q.until_ms),
        ),
      };
    },
    'traffic.minute': (q) => {
      const point = this.coarse(60_000, 60).find((p) => p.time_ms === q.time_ms);
      return {
        point,
        flows: [],
        other: { uploaded_bytes: point?.uploaded_bytes ?? 0, downloaded_bytes: point?.downloaded_bytes ?? 0 },
      };
    },
    'logs.read': (q) => {
      const max = LOG_ORDER.indexOf(q.level ?? this.logLevel);
      const matching = this.logs.filter(
        (e) => LOG_ORDER.indexOf(e.level) <= max && (q.before_seq == null || e.seq < q.before_seq),
      );
      return { level: this.logLevel, capacity: LOG_CAPACITY, entries: matching.slice(-(q.limit ?? 100)) };
    },
    'tailscale.status': (p) => {
      if (p.name && p.name !== this.tailscale.tag) throw new MockRpcError(NOT_FOUND, `endpoint ${p.name}`);
      return [this.tailscale.status()];
    },
    'tailscale.login': (p) => {
      if (p.name !== this.tailscale.tag) throw new MockRpcError(NOT_FOUND, `endpoint ${p.name}`);
      const status = this.tailscale.login();
      this.emit({ kind: 'tailscale_status', data: { ...status, complete: true } });
      return status;
    },
    'tailscale.set_exit_node': (p) => {
      if (p.name !== this.tailscale.tag) throw new MockRpcError(NOT_FOUND, `endpoint ${p.name}`);
      const status = this.tailscale.setExitNode(p.node ?? null, p.off ?? false);
      this.emit({ kind: 'tailscale_status', data: { ...status, complete: true } });
      return status;
    },
    'tailscale.ping': (p) => {
      if (p.name !== this.tailscale.tag) throw new MockRpcError(NOT_FOUND, `endpoint ${p.name}`);
      const result = this.tailscale.ping(p.peer, p.type);
      if (!result) throw new MockRpcError(INVALID_PARAMS, `no answer from ${p.peer} within 10s`);
      return result;
    },
    'tailscale.file.list': (p) => {
      if (p.name && p.name !== this.tailscale.tag) throw new MockRpcError(NOT_FOUND, `endpoint ${p.name}`);
      return [...this.tailscale.waiting];
    },
    // Files pass as descriptors on the local socket only; over HTTP these always fail.
    'tailscale.file.take': () => {
      throw new MockRpcError(INVALID_PARAMS, 'this method needs a file passed on the local control socket');
    },
    'tailscale.file.send': () => {
      throw new MockRpcError(INVALID_PARAMS, 'this method needs a file passed on the local control socket');
    },
    'tailscale.file.delete': (p) => {
      const i = this.tailscale.waiting.findIndex((f) => f.name === p.name);
      if (i < 0) throw new MockRpcError(NOT_FOUND, `no waiting file '${p.name}'`);
      this.tailscale.waiting.splice(i, 1);
      return {};
    },
    'tailscale.file.cancel': (p) => {
      throw new MockRpcError(NOT_FOUND, `no transfer '${p.id}' is running`);
    },
    'logs.set_level': (p) => {
      const previous = this.logLevel;
      this.logLevel = p.level ?? 'debug';
      return { previous, level: this.logLevel, default: 'debug' };
    },
    // The configuration has no rule sets yet, so there is nothing to list or update.
    'rule_set.list': () => this.ruleSets.list(),
    'rule_set.update': (p) => {
      for (const tag of p.names ?? [])
        if (!this.ruleSets.has(tag)) throw new MockRpcError(NOT_FOUND, `rule set '${tag}'`);
      const { states, updated, failed } = this.ruleSets.update(p.names ?? []);
      for (const tag of updated) this.emit({ kind: 'rule_set_updated', data: tag });
      for (const tag of failed) {
        const state = states.find((s) => s.name === tag);
        this.emit({
          kind: 'rule_set_failed',
          data: {
            name: tag,
            category: 'status',
            error: 'HTTP 404',
            fallback: 'cached',
            next_attempt_ms: state?.next_update_ms ?? null,
          },
        });
      }
      return states;
    },
    // Sample data, not the public suffix list: the real one is the kernel's.
    'domain.registrable': (p) =>
      p.names.map((name) => {
        const labels = name.toLowerCase().split('.');
        const two = ['com.cn', 'co.uk', 'github.io'].includes(labels.slice(-2).join('.'));
        const suffix = labels.slice(two ? -2 : -1).join('.');
        const size = suffix.split('.').length + 1;
        return labels.length >= size
          ? { name, public_suffix: suffix, registrable_domain: labels.slice(-size).join('.') }
          : { name, public_suffix: suffix };
      }),
    'rule_set.match': (p) => {
      const target = p.target
        .trim()
        .replace(/^\[|\]$/g, '')
        .toLowerCase();
      if (!target) throw new MockRpcError(INVALID_PARAMS, 'empty target');
      const matches = Object.entries(RULE_SET_MEMBERS)
        .sort(([a], [b]) => a.localeCompare(b))
        .flatMap(([tag, members]) =>
          members
            .map((m, i) => ({ m, i }))
            .filter(({ m }) => suffixMatch(target, m))
            .map(({ m, i }) => ({
              name: tag,
              entry: Math.floor(i / 2),
              field: target === m ? 'domain' : 'domain_suffix',
              value: m,
              other_conditions: false,
            })),
        );
      return { target: p.target, matches, unavailable: [] };
    },
    'config.schema': () => structuredClone(configSchema) as unknown,
    'route.hits': () => {
      const config = this.effective();
      const all = (config.rules ?? []) as JsonObject[];
      const at = (key: string) => this.hits.get(key);
      return {
        rules: all.map((r, index) => {
          const h = at((r.name as string | undefined) ?? canonical(r));
          return {
            index,
            name: (r.name as string) ?? null,
            hits: h?.hits ?? 0,
            last_hit_ms: h?.last ?? null,
          };
        }),
        final: { hits: at('final')?.hits ?? 0, last_hit_ms: at('final')?.last ?? null },
      };
    },
    // Every kept flow, evaluated under the rules in effect and the candidate's.
    'route.preview': (p) => {
      const before = this.effective();
      const after = this.candidate(p);
      const kept = [
        ...[...this.flows.values()].map((f) => ({ f: this.publicFlow(f), scope: 'active' as const })),
        ...this.closed.slice(0, 200).map((f) => ({ f, scope: 'closed' as const })),
        ...this.refused.slice(0, 200).map((f) => ({ f, scope: 'rejected' as const })),
      ];
      const changed: RouteChange[] = [];
      for (const { f, scope } of kept) {
        const was = this.outcome(f, before);
        const now = this.outcome(f, after);
        if (was.outbound === now.outbound && (was.reject ?? null) === (now.reject ?? null)) continue;
        changed.push({
          flow: f.id,
          destination: f.destination,
          domain: f.domain ?? null,
          network: f.network,
          scope,
          before: was,
          after: now,
        });
      }
      return { base_generation: this.generation, flows: kept.length, changed };
    },
    'subscription.list': () =>
      ((this.effective().subscriptions ?? []) as JsonObject[]).map((s) =>
        subscriptionStatus(
          s,
          this.subscriptionUpdated.get(s.name as string) ?? null,
          this.now(),
          this.subscriptionFailed.has(s.name as string),
        ),
      ),
    'subscription.update': (p) => {
      const entry = ((this.effective().subscriptions ?? []) as JsonObject[]).find((s) => s.name === p.name);
      if (!entry) throw new MockRpcError(NOT_FOUND, `subscription '${p.name}'`);
      this.subscriptionUpdated.set(p.name, this.now());
      this.subscriptionFailed.delete(p.name);
      this.emit({ kind: 'subscription_updated', data: { name: p.name, added: 0, removed: 0, renamed: 0 } });
      return subscriptionStatus(entry, this.now(), this.now(), false);
    },
    'subscription.parse': () => {
      throw new MockRpcError(UNSUPPORTED, 'subscription parsing requires the kernel');
    },
    'subscription.preview': (p) => {
      const entry = ((this.effective().subscriptions ?? []) as JsonObject[]).find((s) => s.name === p.name);
      if (!entry) throw new MockRpcError(NOT_FOUND, `subscription '${p.name}'`);
      try {
        return { process: runSteps(rawNodes(p.name), p.process).effects };
      } catch (e) {
        throw new MockRpcError(INVALID_PARAMS, e instanceof Error ? e.message : String(e));
      }
    },
    'events.subscribe': () => ({}),
  };
}

/**
 * Whether a subscription with `kinds` accepts `event`. `traffic` and `log` only go to
 * subscribers that name them; `log_<level>` takes that level and more severe ones.
 */
export function accepts(kinds: EventKind[] | undefined, event: Notice): boolean {
  const list = kinds ?? [];
  if (event.kind === 'traffic' || event.kind === 'traffic_total') return list.includes(event.kind);
  if (event.kind === 'log') {
    if (list.includes('log')) return true;
    const level = LOG_ORDER.indexOf(event.data.level);
    return list.some((k) => k.startsWith('log_') && LOG_ORDER.indexOf(k.slice(4) as LogLevel) >= level);
  }
  return list.length === 0 || list.includes(event.kind);
}
