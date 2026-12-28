// Plain-language summaries of configuration generations and temporary modifications.
import type {
  ComponentKind,
  HistoryChange,
  HistoryEntry,
  HistoryOverlay,
  HistoryRule,
  HistoryVerb,
  Overlay,
  Plan,
} from './api/schema.gen';
import type { Catalog } from './catalog';
import { REROUTE } from './insight/subjects';
import { fieldOf } from './rule-edit';
import { fill, message } from './text.gen';
import { WORDS } from './words';

/** `removal`: a temporary modification undone by hand, shown grey like an expiry. */
export type VersionKind = 'change' | 'overlay' | 'removal' | 'expiry' | 'rollback';

export interface VersionView {
  generation: number;
  what: string;
  who: string;
  /** The account logged in over HTTP that made it, when `who` is `面板`. */
  account?: string;
  at: number;
  kind: VersionKind;
  /** What the configuration change amounts to, when the title does not say it. */
  detail?: string;
}

const KIND_LABELS: Record<string, string> = {
  inbound: '入站',
  outbound: '出站',
  endpoint: WORDS.endpoint,
  dns_server: 'DNS 服务器',
  rule_set: WORDS.ruleSet,
};
export function kindLabel(kind: ComponentKind | string): string {
  return KIND_LABELS[kind] ?? kind;
}

const SECTION_LABELS: Record<string, string> = {
  nodes: WORDS.node,
  groups: '组',
  subscriptions: WORDS.subscription,
  endpoints: WORDS.endpoint,
  rule_sets: WORDS.ruleSet,
  rules: WORDS.rule,
  final: '默认出口',
  dns: 'DNS 设置',
  'dns.servers': 'DNS 服务器',
  managed: '订阅地址',
  latency_test: '测速设置',
};
/** `节点`, `规则集`…: a profile section as patch operations address it. */
export function sectionLabel(section: string): string {
  return SECTION_LABELS[section] ?? section;
}

const CHANGE_LABELS: Record<HistoryVerb, string> = {
  added: WORDS.added,
  removed: '删除',
  modified: '修改',
  enabled: '启用',
  disabled: '停用',
};

function list(items: string[], count = items.length): string {
  if (count <= 2) return items.join('、');
  return `${items.slice(0, 2).join('、')} 等 ${count} 项`;
}

/** What a diff changes, such as `新增出站 香港 03、修改路由规则`. */
export function describePlan(plan: Plan): string {
  const items = plan.components.map((c) => `${CHANGE_LABELS[c.change]}${kindLabel(c.kind)} ${c.name}`);
  if (plan.route_rules_changed) items.push('修改路由规则');
  if (plan.route_settings_changed) items.push('修改路由设置');
  if (plan.dns_rules_changed) items.push('修改 DNS 规则');
  if (plan.dns_settings_changed) items.push('修改 DNS 设置');
  return list(items);
}

type Op = {
  op?: string;
  name?: string;
  to?: string;
  section?: string;
  rule?: string | number;
  value?: { name?: unknown };
};

function ruleRef(o: Op): string {
  const dns = o.section === 'dns.rules' ? ' DNS ' : '';
  if (typeof o.rule === 'string') return `${dns}规则「${o.rule}」`;
  if (typeof o.rule === 'number') return `${dns}第 ${o.rule + 1} 条规则`;
  return `${dns}规则`;
}

/**
 * What the patch operations of a temporary modification do: `count` of them, when `ops` holds
 * only the first.
 */
export function describeOps(ops: unknown, count?: number): string {
  if (!Array.isArray(ops)) return WORDS.overlays;
  const items = (ops as Op[]).map((o) => {
    const what = sectionLabel(o.section ?? '');
    if (o.op === 'set') return `替换${what}`;
    if (o.op === 'remove_section') return `删除${what}`;
    if (o.op === 'insert_rule') {
      // The history says the new rule's name in place of the rule.
      const named = o.value?.name ?? o.name;
      const name = typeof named === 'string' ? `「${named}」` : '';
      return `新增${o.section === 'dns.rules' ? ' DNS ' : ''}规则${name}`;
    }
    if (o.op === 'set_rule_block') return '修改规则注释';
    if (o.op === 'replace_rule') return `修改${ruleRef(o)}`;
    if (o.op === 'remove_rule') return `删除${ruleRef(o)}`;
    if (o.op === 'rename') return `${what} ${o.name ?? ''} 改名为 ${o.to ?? ''}`;
    return o.op === 'remove' ? `删除${what} ${o.name ?? ''}` : `修改${what} ${o.name ?? ''}`;
  });
  return list(items, count) || WORDS.overlays;
}

export function overlayTitle(o: Overlay | HistoryOverlay): string {
  return o.note?.trim() || describeOps(o.ops, 'count' in o ? o.count : undefined);
}

/** Who made a change: `面板` for an account logged in over HTTP (shown beside it), else the actor. */
export function actorLabel(
  actor: string | null | undefined,
  me: string | null,
  account?: string | null,
): string {
  if (account) return '面板';
  if (!actor) return '未注明';
  // The daemon records its first generation as applied by `startup`.
  if (actor === 'startup') return '启动';
  return actor === me ? '你' : actor;
}

/** `面板 · 账户：admin`: who made a change, with the account when one made it over HTTP. */
export function withAccount(who: string, account: string | null | undefined): string {
  return account ? `${who} · 账户：${account}` : who;
}

/** `你添加`, `agent 添加`: a space only after a Latin name. */
export function byActor(who: string, verb: string): string {
  return /[\x21-\x7e]$/.test(who) ? `${who} ${verb}` : `${who}${verb}`;
}

function overlayChanges(
  prev: HistoryEntry | undefined,
  e: HistoryEntry,
): { added: HistoryOverlay[]; removed: HistoryOverlay[] } {
  const before = new Map((prev?.overlays ?? []).map((o) => [o.id, o]));
  const after = new Map((e.overlays ?? []).map((o) => [o.id, o]));
  return {
    added: [...after.values()].filter((o) => !before.has(o.id)),
    removed: [...before.values()].filter((o) => !after.has(o.id)),
  };
}

/** `节点`, `选择组`, `端点`…: what people call a component, by its kind and its type's role. */
export function noun(kind: string, type: string | null | undefined, catalog: Catalog): string {
  if (kind === 'outbound') return type && catalog.role(type) === 'group' ? WORDS.group : WORDS.node;
  return kindLabel(kind);
}

const HISTORY_NOUNS: Record<HistoryChange['kind'], string> = {
  inbound: '入站',
  node: WORDS.node,
  group: WORDS.group,
  subscription: WORDS.subscription,
  endpoint: WORDS.endpoint,
  dns_server: 'DNS 服务器',
  rule_set: WORDS.ruleSet,
  rule: WORDS.rule,
};

const said = (key: string, args: Record<string, string> = {}): string => fill(message[key] ?? key, args);
const outbound = (tag: string): string => (tag === 'direct' ? WORDS.direct : tag);

/** What a rule is about: its name, else what its telling condition holds. */
function briefRule(r: HistoryRule): string {
  if (r.name) return r.name.startsWith(REROUTE) ? r.name.slice(REROUTE.length) : r.name;
  const values = r.values ?? [];
  if (!r.field || !values.length) return said('history_rule_some');
  // A domain, an app or a rule set says itself what it is.
  const plain = /^(domain.*|rule_set|ip_cidr|process_name|process_path|package_name)$/.test(r.field);
  const count = r.count ?? 0;
  return `${plain ? '' : `${fieldOf(r.field).label} `}${values.join('、')}${count > values.length ? ` 等 ${count} 个` : ''}`;
}

/** `example.com 改走 直连`. */
function describeRule(change: HistoryVerb, r: HistoryRule): string {
  const what = briefRule(r);
  if (change !== 'added' && change !== 'modified') return said(`history_rule_${change}`, { what });
  if (r.rejects || r.to === 'block') return said('history_rule_blocked', { what });
  return r.to
    ? said('history_rule_to', { what, outbound: outbound(r.to) })
    : said('history_rule_modified', { what });
}

function describeItem(c: HistoryChange): string[] {
  const change = CHANGE_LABELS[c.change];
  if (c.kind === 'rule') {
    const rules = c.rules ?? [];
    // Of a few each, of more how many.
    if (c.count > 2 || !rules.length) return [said(`history_rules_${c.change}`, { count: `${c.count}` })];
    return rules.map((r) => describeRule(c.change, r));
  }
  if (c.kind === 'subscription') {
    const counted = c.nodes != null || c.change === 'modified';
    const args = { name: c.names.join('」「'), count: `${c.nodes ?? 0}` };
    return [said(`history_source_${c.change}${counted ? '' : '/unknown'}`, args)];
  }
  const what = HISTORY_NOUNS[c.kind];
  return [c.count === 1 ? `${change}${what} ${c.names[0] ?? ''}` : `${change} ${c.count} 个${what}`];
}

/**
 * One sentence for what a version changed, such as `新增 3 个节点、默认出口改为 hk`: what was
 * added, changed or removed counted by kind (named when there is one), rules by what they are
 * about, the default outbound and the other sections.
 */
export function summarizeChange({ changes }: HistoryEntry): string {
  const items = changes.items.flatMap(describeItem);
  for (const { first, last, below } of changes.rule_notes ?? []) {
    const key = first === last ? 'history_rule_note' : below ? 'history_rule_footer' : 'history_rule_heading';
    items.push(said(key, { first: String(first + 1), last: String(last + 1) }));
  }
  if (changes.rules_moved) items.push(said('history_rules_moved'));
  else if (changes.route_rules_changed && !changes.items.some((c) => c.kind === 'rule'))
    items.push('修改路由规则');
  if (changes.final != null) items.push(said('history_final', { outbound: outbound(changes.final) }));
  if (changes.dns_rules_changed) items.push('修改 DNS 规则');
  if (changes.dns_settings_changed) items.push('修改 DNS 设置');
  if (changes.subscriptions_changed && !changes.items.some((c) => c.kind === 'subscription'))
    items.push(`修改${WORDS.subscription}`);
  if (changes.latency_test_changed) items.push('修改测速设置');
  if (changes.control_changed) items.push('修改控制接口设置');
  if (items.length > 4) return `${items.slice(0, 3).join('、')} 等 ${items.length} 项`;
  return items.join('、');
}

const LAYER_LABELS: Record<string, string> = {
  device: '本机设置变了',
  overlays: '临时修改变了',
  base_dir: '规则集目录变了',
  managed: '订阅地址变了',
  config: '配置变了',
};
/** What a version changed besides what its diff itemizes, such as `本机设置变了`. */
export function describeLayers(e: HistoryEntry): string {
  return (e.changed ?? []).map((l) => LAYER_LABELS[l] ?? l).join('、');
}

type Base = { generation: number; at: number; who: string; account?: string };

/** A summary by what made the version. */
function describeSource(sorted: HistoryEntry[], i: number, base: Base): VersionView {
  const e = sorted[i] as HistoryEntry;
  const prev = sorted[i - 1];
  const { added, removed } = overlayChanges(prev, e);
  switch (e.source) {
    case 'startup':
      return { ...base, who: '启动', kind: 'change', what: '启动时的配置' };
    case 'startup_changed':
      return { ...base, who: '启动', kind: 'change', what: '启动时发现配置改过' };
    case 'overlay_added':
      return {
        ...base,
        kind: 'overlay',
        what: `临时修改：${added.map(overlayTitle).join('；') || WORDS.added}`,
      };
    case 'overlay_removed':
      return {
        ...base,
        kind: 'removal',
        what: `撤销临时修改：${removed.map(overlayTitle).join('；') || ''}`,
      };
    case 'overlay_expired':
      return {
        ...base,
        who: '自动',
        kind: 'expiry',
        what: `临时修改到期：${removed.map(overlayTitle).join('；') || ''}`,
      };
    case 'rollback': {
      const restored = sorted.find((v) => v.generation === e.restored);
      return {
        ...base,
        kind: 'rollback',
        what: restored?.applied_at_ms
          ? `回到 ${new Date(restored.applied_at_ms).toLocaleString('zh-CN', { hour12: false })} 的配置`
          : '回到较早的一版',
      };
    }
    case 'conversion':
      return { ...base, who: '启动', kind: 'change', what: '转换旧格式' };
    case 'device':
      return { ...base, kind: 'change', what: '本机设置' };
    case 'profile_switch':
      return {
        ...base,
        kind: 'change',
        what: e.profile ? said('history_switched', { profile: e.profile }) : '切换配置',
      };
    case 'takeover':
      return { ...base, kind: 'change', what: '改成自定义' };
    case 'hand_back':
      return { ...base, kind: 'change', what: '改回跟随机场' };
    case 'managed_update':
      return { ...base, kind: 'change', what: '订阅更新' };
    case 'follow_update':
      return { ...base, kind: 'change', what: '跟随更新' };
    case 'write':
      return { ...base, kind: 'change', what: '写进配置文件' };
    default:
      return { ...base, kind: 'change', what: '应用配置' };
  }
}

/**
 * Summaries in chronological order; `entries` as `config.history` returns them. A restart
 * that found the configuration as it was is left out: it changed nothing.
 */
export function versions(entries: HistoryEntry[], me: string | null): VersionView[] {
  const sorted = [...entries].sort((a, b) => a.generation - b.generation);
  const out: VersionView[] = [];
  sorted.forEach((e, i) => {
    const prev = sorted[i - 1];
    const detail = [summarizeChange(e), describeLayers(e)].filter(Boolean).join('、');
    if (e.source === 'startup' && prev && !detail) return;
    const base: Base = {
      generation: e.generation,
      at: e.applied_at_ms,
      who: actorLabel(e.actor, me, e.account),
      ...(e.account ? { account: e.account } : {}),
    };
    let v = describeSource(sorted, i, base);
    // The title says what happened; the detail says what it changed, when it does not.
    if (
      prev &&
      detail &&
      e.source !== 'startup' &&
      v.kind !== 'overlay' &&
      v.kind !== 'removal' &&
      v.kind !== 'expiry'
    )
      v = { ...v, detail };
    const dropped = e.invalidated?.length ?? 0;
    out.push(dropped ? { ...v, what: `${v.what}；${dropped} 条临时修改因此失效` } : v);
  });
  return out;
}
