import { tr } from './locale';
// Route rules as the rules page edits them: conditions one row at a time ("当 域名后缀
// example.com", "且不 模式 全局"), where each rule in effect comes from (the file or a
// temporary modification) and the patch operations a change becomes.

import type { Overlay, RuleBlock, RuleFinding } from './api/schema.gen';
import { KINDS } from './networks';
import { word } from './text';
import { modeLabel } from './config-model';
import { canonical, type PatchOp, type RuleRef } from './patch';
import { ruleNumber, WORDS } from './words';

type Obj = Record<string, unknown>;
const isObj = (v: unknown): v is Obj => typeof v === 'object' && v !== null && !Array.isArray(v);

export type FieldKind = 'text' | 'bool' | 'port' | 'network' | 'ref';
export interface ConditionField {
  key: string;
  label: string;
  kind: FieldKind;
  placeholder?: string;
}

/** Condition fields in the order the field menu lists them. */
export const CONDITION_FIELDS: ConditionField[] = [
  {
    key: 'domain_suffix',
    label: tr('域名后缀', 'Domain suffix', 'Суффикс домена'),
    kind: 'text',
    placeholder: 'example.com',
  },
  { key: 'domain', label: tr('域名', 'Domain', 'Домен'), kind: 'text', placeholder: 'www.example.com' },
  {
    key: 'domain_keyword',
    label: tr('域名关键字', 'Domain keyword', 'Ключевое слово домена'),
    kind: 'text',
    placeholder: 'example',
  },
  {
    key: 'domain_wildcard',
    label: tr('域名通配', 'Domain wildcard', 'Маска домена'),
    kind: 'text',
    placeholder: '*.example.com',
  },
  {
    key: 'domain_regex',
    label: tr('域名正则', 'Domain regex', 'Регулярное выражение домена'),
    kind: 'text',
    placeholder: '^api\\.',
  },
  { key: 'rule_set', label: WORDS.ruleSet, kind: 'ref' },
  { key: 'ip_cidr', label: tr('IP 段', 'IP range', 'Диапазон IP'), kind: 'text', placeholder: '10.0.0.0/8' },
  { key: 'ip_is_private', label: tr('私有地址', 'Private address', 'Частный адрес'), kind: 'bool' },
  { key: 'port', label: tr('端口', 'Port', 'Порт'), kind: 'port', placeholder: '443' },
  {
    key: 'port_range',
    label: tr('端口范围', 'Port range', 'Диапазон портов'),
    kind: 'text',
    placeholder: '8000:9000',
  },
  { key: 'network', label: tr('协议', 'Protocol', 'Протокол'), kind: 'network' },
  { key: 'network_type', label: tr('网络类型', 'Network type', 'Тип сети'), kind: 'ref' },
  { key: 'wifi_ssid', label: tr('Wi-Fi 名', 'Wi-Fi name', 'Имя Wi-Fi'), kind: 'text' },
  {
    key: 'protocol',
    label: tr('应用协议', 'App protocol', 'Протокол приложения'),
    kind: 'text',
    placeholder: 'tls',
  },
  {
    key: 'process_name',
    label: tr('进程名', 'Process name', 'Имя процесса'),
    kind: 'text',
    placeholder: 'curl',
  },
  {
    key: 'process_path',
    label: tr('进程路径', 'Process path', 'Путь процесса'),
    kind: 'text',
    placeholder: '/usr/bin/curl',
  },
  {
    key: 'package_name',
    label: tr('应用标识', 'App ID', 'ID приложения'),
    kind: 'text',
    placeholder: 'com.example.app',
  },
  {
    key: 'ip_protocol',
    label: tr('IP 协议', 'IP protocol', 'Протокол IP'),
    kind: 'text',
    placeholder: 'gre',
  },
  { key: 'inbound', label: tr('入站', 'Inbound', 'Вход'), kind: 'ref' },
  { key: 'mode', label: tr('模式', 'Mode', 'Режим'), kind: 'ref' },
  { key: 'preferred_by', label: tr('组件认领', 'Claimed by', 'Выбран компонентом'), kind: 'ref' },
  {
    key: 'source_ip_cidr',
    label: tr('来源 IP 段', 'Source IP range', 'Диапазон IP источника'),
    kind: 'text',
    placeholder: '192.168.1.0/24',
  },
  {
    key: 'source_ip_is_private',
    label: tr('来源是私有地址', 'Private source address', 'Частный адрес источника'),
    kind: 'bool',
  },
  {
    key: 'source_port',
    label: tr('来源端口', 'Source port', 'Порт источника'),
    kind: 'port',
    placeholder: '53',
  },
  {
    key: 'source_port_range',
    label: tr('来源端口范围', 'Source port range', 'Диапазон портов источника'),
    kind: 'text',
    placeholder: ':1024',
  },
  {
    key: 'auth_user',
    label: tr('认证用户', 'Authenticated user', 'Пользователь'),
    kind: 'text',
    placeholder: 'alice',
  },
];
const FIELD = new Map(CONDITION_FIELDS.map((f) => [f.key, f]));
export function fieldOf(key: string): ConditionField {
  return FIELD.get(key) ?? { key, label: key, kind: 'text' };
}

/** Rule fields that are not conditions. */
const RULE_FIELDS = ['name', 'disabled', 'resolve', 'action', 'to', 'method'];

export interface ConditionRow {
  /** `且不`: the rule matches only when this does not hold. */
  negate: boolean;
  field: string;
  /** Values as text; `true`/`false` for a yes-or-no field. */
  values: string[];
}

export interface RuleDraft {
  name: string;
  rows: ConditionRow[];
  either: boolean;
  action: 'route' | 'reject';
  outbound: string;
  method: 'default' | 'drop';
  resolve: boolean;
  disabled: boolean;
  /** Conditions the rows cannot show (`any`, `all`, a `not` of several fields), kept as they are. */
  extra: Obj;
}

const asList = (v: unknown): unknown[] => (Array.isArray(v) ? v : v === undefined ? [] : [v]);
const isSingle = (c: unknown): c is Obj =>
  isObj(c) && Object.keys(c).length === 1 && !['any', 'all', 'not'].includes(Object.keys(c)[0] as string);

function rowOf(field: string, value: unknown, negate: boolean): ConditionRow {
  const kind = fieldOf(field).kind;
  if (kind === 'bool') return { negate, field, values: [String(value === true)] };
  return { negate, field, values: asList(value).map((v) => String(v)) };
}

/** Only a standalone list of simple alternatives can be edited as rows. */
function alternative(condition: unknown): ConditionRow | null {
  const negated = isObj(condition) && Object.keys(condition).length === 1 && 'not' in condition;
  const part = negated ? condition.not : condition;
  if (!isSingle(part)) return null;
  const [field, value] = Object.entries(part)[0] as [string, unknown];
  return FIELD.has(field) ? rowOf(field, value, negated) : null;
}

export function toDraft(rule: unknown): RuleDraft {
  const r = isObj(rule) ? rule : {};
  const rows: ConditionRow[] = [];
  const extra: Obj = {};
  let either = false;
  if (
    Array.isArray(r.any) &&
    r.any.length > 1 &&
    Object.keys(r).every((k) => k === 'any' || RULE_FIELDS.includes(k))
  ) {
    const alternatives = r.any.map(alternative);
    if (alternatives.every((row) => row !== null)) {
      rows.push(...alternatives);
      either = true;
    }
  }
  for (const [k, v] of Object.entries(r)) {
    if (RULE_FIELDS.includes(k) || (either && k === 'any')) continue;
    if (k === 'not') {
      // `not: {f: v}` is one row; `not: {any: [{f: v}, …]}` is one row each.
      if (isSingle(v)) {
        const [f, val] = Object.entries(v)[0] as [string, unknown];
        rows.push(rowOf(f, val, true));
      } else if (isObj(v) && Object.keys(v).length === 1 && Array.isArray(v.any) && v.any.every(isSingle)) {
        for (const c of v.any as Obj[]) {
          const [f, val] = Object.entries(c)[0] as [string, unknown];
          rows.push(rowOf(f, val, true));
        }
      } else extra[k] = v;
      continue;
    }
    if (k === 'any' || k === 'all' || !FIELD.has(k)) {
      extra[k] = v;
      continue;
    }
    rows.push(rowOf(k, v, false));
  }
  return {
    name: typeof r.name === 'string' ? r.name : '',
    rows,
    either,
    action: r.action === 'reject' ? 'reject' : 'route',
    outbound: typeof r.to === 'string' ? r.to : '',
    method: r.method === 'drop' ? 'drop' : 'default',
    resolve: r.resolve === true,
    disabled: r.disabled === true,
    extra,
  };
}

function valueOf(row: ConditionRow): unknown {
  const kind = fieldOf(row.field).kind;
  const values = row.values.map((v) => (row.field === 'wifi_ssid' ? v : v.trim())).filter(Boolean);
  if (kind === 'bool') return values[0] !== 'false';
  if (kind === 'port') {
    const nums = values.map(Number).filter((n) => Number.isInteger(n));
    return nums.length === 1 ? nums[0] : nums;
  }
  return values;
}

/**
 * The rule a draft describes, fields in the usual order: name, conditions, action. Rows
 * without values are left out; rows on the same field are merged ("or").
 */
export function fromDraft(d: RuleDraft): Obj {
  const out: Obj = {};
  if (d.name.trim()) out.name = d.name.trim();
  if (d.disabled) out.disabled = true;
  const alternatives: Obj[] = [];
  const positive: Obj = {};
  const negative: Obj[] = [];
  for (const row of d.rows) {
    const v = valueOf(row);
    if (Array.isArray(v) && !v.length) continue;
    if (d.either) {
      const condition = { [row.field]: v };
      alternatives.push(row.negate ? { not: condition } : condition);
    } else if (row.negate) negative.push({ [row.field]: v });
    else if (Array.isArray(v) && Array.isArray(positive[row.field]))
      positive[row.field] = [...(positive[row.field] as unknown[]), ...v];
    else positive[row.field] = v;
  }
  if (alternatives.length > 1) out.any = alternatives;
  else Object.assign(out, alternatives[0] ?? positive);
  for (const [k, v] of Object.entries(d.extra)) if (k !== 'not' || !negative.length) out[k] = v;
  if (negative.length === 1) out.not = negative[0];
  else if (negative.length > 1) out.not = { any: negative };
  if (d.resolve) out.resolve = true;
  if (d.action === 'reject') {
    out.action = 'reject';
    if (d.method === 'drop') out.method = 'drop';
  } else out.to = d.outbound;
  return out;
}

/** Whether a draft says something a rule can be: at least an outbound or a rejection. */
export function draftProblem(d: RuleDraft, names: string[]): string {
  if (d.action === 'route' && !d.outbound) return tr('选一个走向', 'Choose an action', 'Выберите действие');
  if (d.name.trim() && names.includes(d.name.trim()))
    return tr(
      '已经有一条规则叫「$1」',
      'A rule named “$1” already exists',
      'Правило «$1» уже существует',
      d.name.trim(),
    );
  return '';
}

// --- describing

const NETWORK_LABELS: Record<string, string> = { tcp: 'TCP', udp: 'UDP', icmp: 'ICMP' };

function rowText(row: ConditionRow): string {
  const f = fieldOf(row.field);
  if (f.kind === 'bool') {
    const yes = row.values[0] !== 'false';
    const label =
      row.field === 'ip_is_private'
        ? tr('私有地址', 'Private address', 'Частный адрес')
        : row.field === 'source_ip_is_private'
          ? tr('来源是私有地址', 'Private source address', 'Частный адрес источника')
          : f.label;
    return yes ? label : tr('非$1', 'Not $1', 'Не $1', label);
  }
  if (row.field === 'network_type')
    return row.values.map((v) => KINDS[v as keyof typeof KINDS] ?? v).join(tr('、', ', ', ', '));
  if (row.field === 'protocol')
    return row.values.map((v) => word['protocol.' + v] ?? v).join(tr('、', ', ', ', '));
  const values =
    row.field === 'network'
      ? row.values.map((v) => NETWORK_LABELS[v] ?? v)
      : row.field === 'mode'
        ? row.values.map(modeLabel)
        : row.values;
  if (row.field === 'network') return values.join(tr('、', ', ', ', '));
  return `${f.label} ${values.join(tr('、', ', ', ', '))}`;
}

/** Whether what was found means the rule never matches; the other findings only say that it
 * matches less than it may look. */
export const neverMatches = (f: RuleFinding): boolean => f.level !== 'hint';

/** `被第 2 条「example sites」挡住`. */
export function findingNote(f: RuleFinding): string {
  if (!neverMatches(f))
    return tr(
      '只对直接用 IP 访问的连接有效',
      'Only applies to connections using IP addresses directly',
      'Только для подключений по IP-адресу',
    );
  if (f.shadowed_by === null || f.shadowed_by === undefined)
    return tr('不会命中', 'Never matches', 'Совпадений не будет');
  return tr(
    '被$1$2挡住',
    'Shadowed by $1$2',
    'Перекрывает $1$2',
    ruleNumber(f.shadowed_by + 1),
    f.shadowed_by_name ? tr('「$1」', ' “$1”', ' «$1»', f.shadowed_by_name) : '',
  );
}

/** One line for a rule's conditions: `域名后缀 claude.ai`, `UDP，端口 443`, `所有连接`. */
export function describeConditions(rule: unknown): string {
  const d = toDraft(rule);
  if (d.either)
    return d.rows
      .map((r) => (r.negate ? tr('不含', 'Excluding ', 'Кроме ') : '') + rowText(r))
      .join(tr(' 或 ', ' or ', ' или '));
  const parts: string[] = [];
  const positive = d.rows.filter((r) => !r.negate);
  const negative = d.rows.filter((r) => r.negate);
  parts.push(...positive.map(rowText));
  if (negative.length)
    parts.push(tr('不含$1', 'Excluding $1', 'Кроме $1', negative.map(rowText).join(tr('、', ', ', ', '))));
  if (Object.keys(d.extra).length)
    parts.push(
      tr(
        '另有 $1 条件',
        'Additional conditions: $1',
        'Другие условия: $1',
        Object.keys(d.extra).join(tr('、', ', ', ', ')),
      ),
    );
  return parts.join(tr('，', ', ', ', ')) || tr('所有连接', 'All connections', 'Все подключения');
}

// --- where rules come from

export interface RuleOrigin {
  /** Position in the effective `rules`. */
  index: number;
  rule: Obj;
  /** Position in the file's `rules`, if the file has this rule. */
  fileIndex: number | null;
  /** The temporary modification that put it there. */
  overlay: Overlay | null;
  /** Start of a titled block in the original list, even while reordering the file. */
  heading?: number;
}

/** Values rule operations of an overlay put into `rules`. */
function overlayRules(o: Overlay): string[] {
  const ops = Array.isArray(o.ops) ? (o.ops as unknown[]) : [];
  return ops
    .filter(
      (op): op is Obj =>
        isObj(op) && (op.op === 'insert_rule' || op.op === 'replace_rule') && op.section === 'rules',
    )
    .map((op) => canonical(op.value));
}

/**
 * Where each rule in effect comes from: a temporary modification that inserted or
 * replaced it, else the file's rule it equals (in order).
 */
export function origins(
  effective: unknown,
  file: unknown,
  overlays: Overlay[],
  blocks: RuleBlock[] = [],
): RuleOrigin[] {
  const rulesOf = (c: unknown): Obj[] =>
    isObj(c) && Array.isArray(c.rules) ? (c.rules as unknown[]).map((r) => (isObj(r) ? r : {})) : [];
  const eff = rulesOf(effective);
  const fileRules = rulesOf(file).map(canonical);
  const byOverlay = overlays.map((o) => ({ o, values: overlayRules(o) }));
  let next = 0;
  let block = 0;
  let heading: number | undefined;
  return eff.map((rule, index) => {
    if (blocks[block]?.first === index) {
      heading = blocks[block]?.above ? index : undefined;
      block++;
    }
    const key = canonical(rule);
    // The newest overlay that put this exact rule here.
    const from = [...byOverlay].reverse().find((x) => x.values.includes(key));
    if (from) return { index, rule, fileIndex: null, overlay: from.o };
    const at = fileRules.indexOf(key, next);
    if (at >= 0) next = at + 1;
    return {
      index,
      rule,
      fileIndex: at >= 0 ? at : null,
      overlay: null,
      heading: at >= 0 ? heading : undefined,
    };
  });
}

/** How to address a rule: by its name when unique in `names`, else by position. */
export function refOf(rule: Obj, index: number, names: (string | null)[]): RuleRef {
  const name = typeof rule.name === 'string' ? rule.name : null;
  return name && names.filter((n) => n === name).length === 1 ? name : index;
}

const namesOf = (rules: Obj[]) => rules.map((r) => (typeof r.name === 'string' ? r.name : null));

export interface RuleChange {
  /** Operations against the configuration in effect, for a temporary modification. */
  overlay: PatchOp[];
  /** Operations against the file, for writing; null when the file has no such rule. */
  write: PatchOp[] | null;
}

/** Replacing the rule at an effective position with `value`. */
export function replaceChange(
  list: RuleOrigin[],
  fileRules: Obj[],
  index: number,
  value: Obj,
  comment?: string,
): RuleChange {
  const o = list[index] as RuleOrigin;
  const eff = list.map((x) => x.rule);
  return {
    overlay: [{ op: 'replace_rule', section: 'rules', rule: refOf(o.rule, index, namesOf(eff)), value }],
    write:
      o.fileIndex === null
        ? null
        : [
            {
              op: 'replace_rule',
              section: 'rules',
              rule: refOf(o.rule, o.fileIndex, namesOf(fileRules)),
              value,
              ...(comment !== undefined && { comment }),
            },
          ],
  };
}

export function removeChange(list: RuleOrigin[], fileRules: Obj[], index: number): RuleChange {
  const o = list[index] as RuleOrigin;
  const eff = list.map((x) => x.rule);
  return {
    overlay: [{ op: 'remove_rule', section: 'rules', rule: refOf(o.rule, index, namesOf(eff)) }],
    write:
      o.fileIndex === null
        ? null
        : [{ op: 'remove_rule', section: 'rules', rule: refOf(o.rule, o.fileIndex, namesOf(fileRules)) }],
  };
}

/** Inserting `value` so it lands at effective position `at` (the end when past it). */
export function insertChange(
  list: RuleOrigin[],
  fileRules: Obj[],
  at: number,
  value: Obj,
  comment?: string,
): RuleChange {
  const eff = list.map((x) => x.rule);
  const next = list[at];
  const overlay: PatchOp[] = [
    next
      ? { op: 'insert_rule', section: 'rules', before: refOf(next.rule, at, namesOf(eff)), value }
      : { op: 'insert_rule', section: 'rules', value },
  ];
  return { overlay, write: fileInsertion(list, fileRules, at, value, comment) };
}

/** A lone rule owns its heading. Insert after it, then move the old first
 * rule behind the new one while the pair shares the heading. The kernel
 * carries the original spelling and side notes inside this single patch. */
function fileInsertion(
  list: RuleOrigin[],
  file: Obj[],
  at: number,
  value: Obj,
  comment?: string,
  removed?: number,
): PatchOp[] {
  const insert = { op: 'insert_rule', section: 'rules', value, ...(comment && { comment }) } as const;
  const anchor = list.slice(at).find((o) => o.fileIndex !== null);
  if (anchor?.fileIndex == null) return [insert];
  const index = anchor.fileIndex - (removed !== undefined && removed < anchor.fileIndex ? 1 : 0);
  if (anchor.heading !== undefined && !list.some((o) => o !== anchor && o.heading === anchor.heading)) {
    return [
      { ...insert, after: index },
      { op: 'remove_rule', section: 'rules', rule: index },
      { op: 'insert_rule', section: 'rules', after: index, value: anchor.rule },
    ];
  }
  return [{ ...insert, before: refOf(anchor.rule, index, namesOf(file)) }];
}

/**
 * Moving the rule at effective position `from` to position `to` (in the list without it).
 * Only rules the file has can move; the temporary ones stay where their modification
 * put them.
 */
export function moveChange(
  list: RuleOrigin[],
  fileRules: Obj[],
  from: number,
  to: number,
): RuleChange | null {
  const moving = list[from];
  if (!moving || moving.fileIndex === null) return null;
  const rest = list.filter((_, i) => i !== from);
  const effRest = rest.map((x) => x.rule);
  const eff = list.map((x) => x.rule);
  const next = rest[to];
  const removeEff: PatchOp = {
    op: 'remove_rule',
    section: 'rules',
    rule: refOf(moving.rule, from, namesOf(eff)),
  };
  const insertEff: PatchOp = next
    ? {
        op: 'insert_rule',
        section: 'rules',
        before: refOf(next.rule, rest.indexOf(next), namesOf(effRest)),
        value: moving.rule,
      }
    : { op: 'insert_rule', section: 'rules', value: moving.rule };
  const fileRest = fileRules.filter((_, i) => i !== moving.fileIndex);
  const write: PatchOp[] = [
    { op: 'remove_rule', section: 'rules', rule: refOf(moving.rule, moving.fileIndex, namesOf(fileRules)) },
    ...fileInsertion(rest, fileRest, to, moving.rule, undefined, moving.fileIndex),
  ];
  return { overlay: [removeEff, insertEff], write };
}

// --- rules from a connection

export const isIpAddress = (host: string) => /^[\d.]+$/.test(host) || host.includes(':');

/**
 * The rule "以后这个走…" adds: exactly this domain, or with `broad` the domain and all
 * its subdomains (a suffix); the address for a flow without a name.
 */
export function quickRule(
  host: string | string[],
  name: string,
  target: { outbound: string } | 'reject',
  broad = false,
): Obj {
  const domains: string[] = [],
    addresses: string[] = [];
  for (const item of Array.isArray(host) ? host : host.split(/[,，、\s]+/).filter(Boolean)) {
    const address = item.replace(/^\[(.+)\]$/, '$1');
    if (isIpAddress(address.replace(/\/\d+$/, ''))) {
      addresses.push(address.includes('/') ? address : address + (address.includes(':') ? '/128' : '/32'));
    } else domains.push(item);
  }
  const names = broad ? { domain_suffix: domains } : { domain: domains };
  const ips = { ip_cidr: addresses };
  const cond = addresses.length && domains.length ? { any: [names, ips] } : addresses.length ? ips : names;
  return target === 'reject' ? { name, ...cond, action: 'reject' } : { name, ...cond, to: target.outbound };
}
