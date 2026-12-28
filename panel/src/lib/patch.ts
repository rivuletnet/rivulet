// Turning an edited configuration into patch operations (`config.write`, `overlay.add`):
// the kernel writes patches into the file in place, keeping comments and formatting
// wherever the content did not change, but it takes no whole file text. Components go by
// section and name, rules one by one, and the other sections whole.
import type { ConnectionPolicy } from './api/schema.gen';

type Obj = Record<string, unknown>;
const isObj = (v: unknown): v is Obj => typeof v === 'object' && v !== null && !Array.isArray(v);
const same = (a: unknown, b: unknown) => canonical(a) === canonical(b);

/** JSON text with object keys sorted, so key order alone is no difference. */
export function canonical(v: unknown): string {
  if (Array.isArray(v)) return `[${v.map(canonical).join(',')}]`;
  if (isObj(v))
    return `{${Object.keys(v)
      .sort()
      .map((k) => `${JSON.stringify(k)}:${canonical(v[k])}`)
      .join(',')}}`;
  return JSON.stringify(v) ?? 'null';
}

/** Sections of named components, addressed by `name`. */
export type NamedSection = 'nodes' | 'groups' | 'subscriptions' | 'endpoints' | 'rule_sets' | 'dns.servers';
/** Sections set or removed whole. */
export type WholeSection =
  | 'nodes'
  | 'groups'
  | 'subscriptions'
  | 'endpoints'
  | 'rule_sets'
  | 'rules'
  | 'final'
  | 'dns'
  | 'managed'
  | 'latency_test';
export type RuleSection = 'rules' | 'dns.rules';

export type RuleRef = number | string;
export type PatchOp =
  | { op: 'upsert'; section: NamedSection; name: string; value: unknown }
  | { op: 'remove'; section: NamedSection; name: string }
  | { op: 'rename'; section: NamedSection; name: string; to: string }
  | { op: 'set'; section: WholeSection; value: unknown }
  | { op: 'remove_section'; section: WholeSection }
  | {
      op: 'insert_rule';
      section: RuleSection;
      before?: RuleRef;
      after?: RuleRef;
      value: unknown;
      comment?: string;
    }
  | { op: 'replace_rule'; section: RuleSection; rule: RuleRef; value: unknown; comment?: string }
  | { op: 'set_rule_block'; section: 'rules'; first: number; last?: number; above?: string; below?: string }
  | { op: 'remove_rule'; section: RuleSection; rule: RuleRef };

/** A change of the rules cuts the connections it sends another way: a browser would keep using them. */
export const policyOf = (ops: PatchOp[]): ConnectionPolicy | null =>
  ops.some((op) => op.section === 'rules') ? 'disconnect' : null;

export interface Derived {
  ops: PatchOp[];
  /** Top-level fields whose changes no patch operation carries, such as `managed`. */
  unsupported: string[];
}

const NAMED: NamedSection[] = ['nodes', 'groups', 'subscriptions', 'endpoints', 'rule_sets', 'dns.servers'];
const WHOLE: WholeSection[] = ['final', 'latency_test'];

/** The host object and key of a section: `dns.servers` is `servers` in `dns`. */
function place(config: Obj, section: string, create: boolean): [Obj | undefined, string] {
  const dot = section.indexOf('.');
  if (dot < 0) return [config, section];
  const parent = section.slice(0, dot);
  if (create && !isObj(config[parent])) config[parent] = {};
  const host = config[parent];
  return [isObj(host) ? host : undefined, section.slice(dot + 1)];
}

function list(config: Obj, section: string): Obj[] {
  const [host, key] = place(config, section, false);
  const v = host?.[key];
  return Array.isArray(v) ? v.filter(isObj) : [];
}

/** Patch operations that turn `before` into `after`. */
export function derivePatch(before: unknown, after: unknown): Derived {
  const ops: PatchOp[] = [];
  const unsupported: string[] = [];
  const b = isObj(before) ? before : {};
  const a = isObj(after) ? after : {};

  const rest = (s: unknown) =>
    isObj(s)
      ? Object.fromEntries(Object.entries(s).filter(([k]) => k !== 'servers' && k !== 'rules'))
      : undefined;
  // DNS whose settings changed is set whole; the kernel still writes it field by field.
  const setDns = !same(rest(b.dns), rest(a.dns));

  for (const section of NAMED) {
    if (section === 'dns.servers' && setDns) continue;
    const old = new Map(list(b, section).map((o) => [String(o.name), o]));
    const now = new Map(list(a, section).map((o) => [String(o.name), o]));
    for (const name of old.keys()) if (!now.has(name)) ops.push({ op: 'remove', section, name });
    for (const [name, o] of now)
      if (!same(old.get(name), o)) ops.push({ op: 'upsert', section, name, value: o });
  }

  const rulesOf = (c: Obj, s: RuleSection) => {
    const [host, key] = place(c, s, false);
    const v = host?.[key];
    return Array.isArray(v) ? (v as unknown[]) : [];
  };
  ops.push(...ruleOps('rules', rulesOf(b, 'rules'), rulesOf(a, 'rules')));
  if (setDns) {
    if (a.dns === undefined) ops.push({ op: 'remove_section', section: 'dns' });
    else ops.push({ op: 'set', section: 'dns', value: a.dns });
  } else {
    ops.push(...ruleOps('dns.rules', rulesOf(b, 'dns.rules'), rulesOf(a, 'dns.rules')));
  }

  for (const section of WHOLE) {
    if (same(b[section], a[section])) continue;
    if (a[section] === undefined) ops.push({ op: 'remove_section', section });
    else ops.push({ op: 'set', section, value: a[section] });
  }

  const handled = new Set<string>([
    'nodes',
    'groups',
    'subscriptions',
    'endpoints',
    'rule_sets',
    'rules',
    'dns',
    ...WHOLE,
  ]);
  for (const k of new Set([...Object.keys(b), ...Object.keys(a)])) {
    if (!handled.has(k) && !same(b[k], a[k])) unsupported.push(k);
  }
  return { ops, unsupported };
}

/**
 * Rule operations that turn `before` into `after`: rules kept as they were stay, a
 * changed one is replaced, the rest inserted or removed. Rules are addressed by position,
 * which is exact at the moment each operation runs.
 */
export function ruleOps(section: RuleSection, before: unknown[], after: unknown[]): PatchOp[] {
  const bk = before.map(canonical);
  const ak = after.map(canonical);
  // Longest common subsequence: the rules that stay.
  const n = bk.length;
  const m = ak.length;
  const dp = Array.from({ length: n + 1 }, () => new Array<number>(m + 1).fill(0));
  for (let i = n - 1; i >= 0; i--)
    for (let j = m - 1; j >= 0; j--)
      (dp[i] as number[])[j] =
        bk[i] === ak[j]
          ? ((dp[i + 1] as number[])[j + 1] as number) + 1
          : Math.max((dp[i + 1] as number[])[j] as number, (dp[i] as number[])[j + 1] as number);
  // Hunks: runs of removed and inserted rules between kept ones.
  const hunks: { b: number; removed: number; inserted: unknown[] }[] = [];
  let i = 0;
  let j = 0;
  let cur: { b: number; removed: number; inserted: unknown[] } | null = null;
  while (i < n || j < m) {
    if (i < n && j < m && bk[i] === ak[j]) {
      if (cur) hunks.push(cur);
      cur = null;
      i++;
      j++;
      continue;
    }
    cur ??= { b: i, removed: 0, inserted: [] };
    if (
      j < m &&
      (i >= n || ((dp[i] as number[])[j + 1] as number) >= ((dp[i + 1] as number[])[j] as number))
    ) {
      cur.inserted.push(after[j]);
      j++;
    } else {
      cur.removed++;
      i++;
    }
  }
  if (cur) hunks.push(cur);

  const ops: PatchOp[] = [];
  let len = n;
  // From the end, so the positions of earlier hunks stay what they were.
  for (const h of hunks.reverse()) {
    const pairs = Math.min(h.removed, h.inserted.length);
    for (let k = 0; k < pairs; k++)
      ops.push({ op: 'replace_rule', section, rule: h.b + k, value: h.inserted[k] });
    for (let k = pairs; k < h.removed; k++) {
      ops.push({ op: 'remove_rule', section, rule: h.b + pairs });
      len--;
    }
    for (let k = pairs; k < h.inserted.length; k++) {
      const at = h.b + k;
      ops.push(
        at < len
          ? { op: 'insert_rule', section, before: at, value: h.inserted[k] }
          : { op: 'insert_rule', section, value: h.inserted[k] },
      );
      len++;
    }
  }
  return ops;
}

export type GroupMember =
  string | { subscription: string; include?: string; exclude?: string; sort?: string };
export const groupMembers = (group: Obj): GroupMember[] =>
  Array.isArray(group.members) ? (group.members as GroupMember[]) : [];

/**
 * Saves a node, new or in place of `original`, in the groups `memberOf` says. A new name
 * is given by the kernel, which changes it wherever the configuration uses it.
 */
export function saveNode(
  value: Obj,
  original: Obj | null,
  groups: Obj[],
  memberOf: Record<string, boolean>,
): PatchOp[] {
  const name = String(value.name);
  const old = original ? String(original.name) : name;
  const ops: PatchOp[] = [];
  if (old !== name) ops.push({ op: 'rename', section: 'nodes', name: old, to: name });
  if (old === name || !same({ ...original, name }, value))
    ops.push({ op: 'upsert', section: 'nodes', name, value });
  for (const g of groups) {
    const members = groupMembers(g).map((m) => (m === old ? name : m));
    const want = memberOf[String(g.name)] ?? false;
    if (want === members.includes(name)) continue;
    const next = want ? [...members, name] : members.filter((m) => m !== name);
    if (!next.length) continue;
    const updated: Obj = { ...g, members: next };
    const first = g.default === old ? name : g.default;
    if (first === name && !want) {
      if (typeof next[0] === 'string') updated.default = next[0];
      else Reflect.deleteProperty(updated, 'default');
    } else if (first !== undefined) updated.default = first;
    ops.push({ op: 'upsert', section: 'groups', name: String(g.name), value: updated });
  }
  return ops;
}

/** Applies operations the way the kernel does, for previews the panel computes itself. */
export function applyOps(config: unknown, ops: PatchOp[]): unknown {
  const c = structuredClone(isObj(config) ? config : {}) as Obj;
  for (const op of ops) {
    if (op.op === 'set_rule_block') continue;
    if (op.op === 'rename') throw new Error('only the kernel knows everything that uses a name');
    if (op.op === 'set') c[op.section] = structuredClone(op.value);
    else if (op.op === 'remove_section') Reflect.deleteProperty(c, op.section);
    else if (op.op === 'upsert' || op.op === 'remove') {
      const [host, key] = place(c, op.section, true) as [Obj, string];
      const items = Array.isArray(host[key]) ? (host[key] as Obj[]) : [];
      const at = items.findIndex((o) => isObj(o) && o.name === op.name);
      if (op.op === 'remove') {
        if (at >= 0) items.splice(at, 1);
      } else if (at >= 0) items[at] = structuredClone(op.value) as Obj;
      else items.push(structuredClone(op.value) as Obj);
      host[key] = items;
    } else {
      const [host, key] = place(c, op.section, true) as [Obj, string];
      const rules = Array.isArray(host[key]) ? (host[key] as Obj[]) : [];
      const find = (r: RuleRef) =>
        typeof r === 'number' ? r : rules.findIndex((x) => isObj(x) && x.name === r);
      if (op.op === 'insert_rule') {
        const at =
          op.before !== undefined
            ? find(op.before)
            : op.after !== undefined
              ? find(op.after) + 1
              : rules.length;
        rules.splice(at, 0, structuredClone(op.value) as Obj);
      } else if (op.op === 'replace_rule') rules[find(op.rule)] = structuredClone(op.value) as Obj;
      else rules.splice(find(op.rule), 1);
      host[key] = rules;
    }
  }
  return c;
}
