import { tr } from './locale.ts';
// Read-only views over the configuration document, which the protocol carries as plain
// JSON. Only the fields the panel shows are read; everything else is left alone. What a
// type is called and how it is treated comes from the schema's catalog.

import { typeOf, type Catalog, type Kind, type Role } from './catalog.ts';
import { WORDS } from './words.ts';

/** A node, group or built-in target (`direct`, `block`) that rules and groups can name. */
export interface OutboundView {
  name: string;
  type: string;
  /** Its profile section; built-ins have none. */
  kind: Kind | null;
  /** How the panel treats it: a node, a selector group, direct, block or an endpoint. */
  role: Role;
  /** The type's display name: `Shadowsocks`, `直连`… */
  label: string;
  /** `host:port` of a node. */
  address: string | null;
  /** The node leaves its server's certificate unchecked. */
  insecure: boolean;
  /** Members, for a selector. */
  members: string[];
  /** Selector default member. */
  default: string | null;
  /** Selector policy for flows on the previous member. */
  policy: 'disconnect' | 'preserve' | 'drain' | null;
}

export interface RuleView {
  index: number;
  name: string | null;
  disabled: boolean;
  /** Where the rule sends connections (`to`). */
  outbound: string | null;
  reject: 'default' | 'drop' | null;
  raw: Record<string, unknown>;
}

type Obj = Record<string, unknown>;
const isObj = (v: unknown): v is Obj => typeof v === 'object' && v !== null && !Array.isArray(v);
const str = (v: unknown): string | null => (typeof v === 'string' ? v : null);
const strings = (v: unknown): string[] =>
  Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : typeof v === 'string' ? [v] : [];

/** Components of a profile section (`nodes`, `groups`, `endpoints`…), objects only. */
export function section(config: unknown, name: string): Obj[] {
  const v = isObj(config) ? config[name] : undefined;
  return Array.isArray(v) ? v.filter(isObj) : [];
}

/** The targets every profile has without declaring them. */
export const BUILTINS = ['direct', 'block'] as const;

/** Nodes, then groups, then the built-ins a profile does not declare itself. */
export function outbounds(config: unknown, catalog: Catalog): OutboundView[] {
  const declared = (['node', 'group'] as const).flatMap((kind) =>
    section(config, `${kind}s`).map((o) => view(o, kind, catalog)),
  );
  const names = new Set(declared.map((o) => o.name));
  const builtins = BUILTINS.filter((b) => !names.has(b)).map((b) =>
    view({ name: b, type: b }, null, catalog),
  );
  return [...declared, ...builtins];
}

/** Endpoints, which rules and groups can name too. */
export function endpoints(config: unknown, catalog: Catalog): OutboundView[] {
  return section(config, 'endpoints').map((o) => view(o, 'endpoint', catalog));
}

function view(o: Obj, kind: Kind | null, catalog: Catalog): OutboundView {
  {
    const policy = str(o.connection_policy);
    const type = typeOf(o, kind ?? undefined);
    const role = kind === 'group' ? 'group' : catalog.role(type);
    return {
      name: str(o.name) ?? '',
      type,
      kind,
      role,
      label: catalog.labelOf({ ...o, type }),
      address: catalog.address(o),
      insecure: (o.tls as Obj | undefined)?.insecure === true,
      members: strings(o.members),
      default: str(o.default),
      policy:
        role === 'group'
          ? policy === 'preserve' || policy === 'drain' || policy === 'disconnect'
            ? policy
            : 'disconnect'
          : null,
    };
  }
}

export function selectors(config: unknown, catalog: Catalog): OutboundView[] {
  return outbounds(config, catalog).filter((o) => o.role === 'group');
}

/** Whether a latency test of the outbound means anything: not for groups or `block`. */
export function testable(o: Pick<OutboundView, 'role'> | undefined): boolean {
  return !!o && o.role !== 'group' && o.role !== 'block';
}

export function rules(config: unknown): RuleView[] {
  if (!isObj(config) || !Array.isArray(config.rules)) return [];
  return config.rules.map((r, index) => {
    const raw = isObj(r) ? r : {};
    const reject = raw.action === 'reject' ? (raw.method === 'drop' ? 'drop' : 'default') : null;
    return {
      index,
      name: str(raw.name),
      disabled: raw.disabled === true,
      outbound: reject ? null : str(raw.to),
      reject,
      raw,
    };
  });
}

export function finalOutbound(config: unknown): string | null {
  return isObj(config) ? str(config.final) : null;
}

/** `base`, or `base 2`, `base 3`… when a rule already has that name. */
export function uniqueRuleName(config: unknown, base: string): string {
  const taken = new Set(rules(config).map((r) => r.name));
  if (!taken.has(base)) return base;
  let n = 2;
  while (taken.has(`${base} ${n}`)) n++;
  return `${base} ${n}`;
}

/** The kernel's mode when none was chosen (`DEFAULT_MODE` in the engine). */
export const DEFAULT_MODE = 'rule';

/** Mode names that rules refer to, the default one and the current one, in a stable order. */
export function modes(config: unknown, current: string | null): string[] {
  const found = new Set<string>();
  const visit = (cond: unknown) => {
    if (!isObj(cond)) return;
    for (const m of strings(cond.mode)) found.add(m);
    for (const k of ['any', 'all']) if (Array.isArray(cond[k])) (cond[k] as unknown[]).forEach(visit);
    visit(cond.not);
  };
  for (const r of rules(config)) visit(r.raw);
  // The kernel's default mode needs no rule mentioning it, and it must stay
  // reachable after switching away from it.
  found.add(DEFAULT_MODE);
  if (current) found.add(current);
  const preferred = ['rule', 'global', 'direct'];
  return [
    ...preferred.filter((m) => found.has(m)),
    ...[...found].filter((m) => !preferred.includes(m)).sort(),
  ];
}

const MODE_LABELS: Record<string, string> = { rule: WORDS.rule, global: WORDS.global, direct: WORDS.direct };
export function modeLabel(mode: string): string {
  return MODE_LABELS[mode] ?? mode;
}

const POLICY_LABELS = {
  disconnect: tr('断开旧连接', 'Close existing connections', 'Закрыть подключения'),
  preserve: tr('保留旧连接', 'Keep existing connections', 'Сохранить подключения'),
  drain: tr('旧连接自然结束', 'Let existing connections finish', 'Дождаться завершения'),
} as const;
export function policyLabel(p: OutboundView['policy']): string {
  return p ? POLICY_LABELS[p] : '';
}

/** Where a selector's choice leads, following nested selectors, given the current selections. */
export function leafOf(
  name: string,
  config: unknown,
  chosen: Record<string, string>,
  catalog: Catalog,
): string {
  const all = new Map(outbounds(config, catalog).map((o) => [o.name, o]));
  let current = name;
  for (let i = 0; i < 8; i++) {
    const o = all.get(current);
    if (!o || o.role !== 'group') return current;
    current = chosen[current] ?? o.default ?? current;
  }
  return current;
}
