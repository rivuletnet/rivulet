import { locale, language, tr } from './locale';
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
import { fill, message } from './text';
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
  inbound: tr('入站', 'Inbound', 'Вход'),
  outbound: tr('出站', 'Outbound', 'Выход'),
  endpoint: WORDS.endpoint,
  dns_server: tr('DNS 服务器', 'DNS server', 'Сервер DNS'),
  rule_set: WORDS.ruleSet,
};
export function kindLabel(kind: ComponentKind | string): string {
  return KIND_LABELS[kind] ?? kind;
}

const SECTION_LABELS: Record<string, string> = {
  nodes: WORDS.node,
  groups: tr('组', 'Groups', 'Группы'),
  subscriptions: WORDS.subscription,
  endpoints: WORDS.endpoint,
  rule_sets: WORDS.ruleSet,
  rules: WORDS.rule,
  final: tr('默认出口', 'Default outbound', 'Выход по умолчанию'),
  dns: tr('DNS 设置', 'DNS settings', 'Настройки DNS'),
  'dns.servers': tr('DNS 服务器', 'DNS server', 'Сервер DNS'),
  managed: tr('订阅地址', 'Subscription URL', 'Адрес подписки'),
  latency_test: tr('测速设置', 'Latency test settings', 'Настройки проверки задержки'),
};
/** `节点`, `规则集`…: a profile section as patch operations address it. */
export function sectionLabel(section: string): string {
  return SECTION_LABELS[section] ?? section;
}

const CHANGE_LABELS: Record<HistoryVerb, string> = {
  added: WORDS.added,
  removed: tr('删除', 'Delete', 'Удалить'),
  modified: tr('修改', 'Edit', 'Изменить'),
  enabled: tr('启用', 'Enable', 'Включить'),
  disabled: tr('停用', 'Disable', 'Отключить'),
};

function list(items: string[], count = items.length): string {
  if (count <= 2) return items.join(tr('、', ', ', ', '));
  return tr(
    '$1 等 $2 项',
    '$1 ($2 total)',
    '$1 (всего $2)',
    items.slice(0, 2).join(tr('、', ', ', ', ')),
    count,
  );
}

/** What a diff changes, such as `新增出站 香港 03、修改路由规则`. */
export function describePlan(plan: Plan): string {
  const items = plan.components.map((c) =>
    tr('$1$2 $3', '$1 $2 $3', '$1 $2 $3', CHANGE_LABELS[c.change], kindLabel(c.kind), c.name),
  );
  if (plan.route_rules_changed)
    items.push(tr('修改路由规则', 'Edit routing rules', 'Изменить правила маршрутизации'));
  if (plan.route_settings_changed)
    items.push(tr('修改路由设置', 'Edit routing settings', 'Изменить настройки маршрутизации'));
  if (plan.dns_rules_changed) items.push(tr('修改 DNS 规则', 'Edit DNS rules', 'Изменить правила DNS'));
  if (plan.dns_settings_changed)
    items.push(tr('修改 DNS 设置', 'Edit DNS settings', 'Изменить настройки DNS'));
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
  if (typeof o.rule === 'string') return tr('$1规则「$2」', '$1rule “$2”', '$1правило «$2»', dns, o.rule);
  if (typeof o.rule === 'number') return tr('$1第 $2 条规则', '$1rule #$2', '$1правило №$2', dns, o.rule + 1);
  return tr('$1规则', '$1rule', '$1правило', dns);
}

/**
 * What the patch operations of a temporary modification do: `count` of them, when `ops` holds
 * only the first.
 */
export function describeOps(ops: unknown, count?: number): string {
  if (!Array.isArray(ops)) return WORDS.overlays;
  const items = (ops as Op[]).map((o) => {
    const what = sectionLabel(o.section ?? '');
    if (o.op === 'set') return tr('替换$1', 'Replace $1', 'Заменить: $1', what);
    if (o.op === 'remove_section') return tr('删除$1', 'Delete $1', 'Удалить: $1', what);
    if (o.op === 'insert_rule') {
      // The history says the new rule's name in place of the rule.
      const named = o.value?.name ?? o.name;
      const name = typeof named === 'string' ? tr('「$1」', ' “$1”', ' «$1»', named) : '';
      return tr(
        '新增$1规则$2',
        'Add $1rule$2',
        'Добавить $1правило$2',
        o.section === 'dns.rules' ? ' DNS ' : '',
        name,
      );
    }
    if (o.op === 'set_rule_block')
      return tr('修改规则注释', 'Edit rule comments', 'Изменить комментарии к правилу');
    if (o.op === 'replace_rule') return tr('修改$1', 'Edit $1', 'Изменить: $1', ruleRef(o));
    if (o.op === 'remove_rule') return tr('删除$1', 'Delete $1', 'Удалить: $1', ruleRef(o));
    if (o.op === 'rename')
      return tr(
        '$1 $2 改名为 $3',
        'Rename $1 $2 to $3',
        'Переименовать $1 $2 в $3',
        what,
        o.name ?? '',
        o.to ?? '',
      );
    return o.op === 'remove'
      ? tr('删除$1 $2', 'Delete $1 $2', 'Удалить: $1 $2', what, o.name ?? '')
      : tr('修改$1 $2', 'Edit $1 $2', 'Изменить: $1 $2', what, o.name ?? '');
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
  if (account) return tr('面板', 'Panel', 'Панель');
  if (!actor) return tr('未注明', 'Unspecified', 'Не указано');
  // The daemon records its first generation as applied by `startup`.
  if (actor === 'startup') return tr('启动', 'Startup', 'Запуск');
  return actor === me ? tr('你', 'You', 'Вы') : actor;
}

/** `面板 · 账户：admin`: who made a change, with the account when one made it over HTTP. */
export function withAccount(who: string, account: string | null | undefined): string {
  return account ? tr('$1 · 账户：$2', '$1 · Account: $2', '$1 · Учётная запись: $2', who, account) : who;
}

/** `你添加`, `agent 添加`: a space only after a Latin name. */
export function byActor(who: string, verb: string): string {
  return language !== 'zh' || /[\x21-\x7e]$/.test(who) ? `${who} ${verb}` : `${who}${verb}`;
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
  inbound: tr('入站', 'Inbound', 'Вход'),
  node: WORDS.node,
  group: WORDS.group,
  subscription: WORDS.subscription,
  endpoint: WORDS.endpoint,
  dns_server: tr('DNS 服务器', 'DNS server', 'Сервер DNS'),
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
  return `${plain ? '' : `${fieldOf(r.field).label} `}${values.join(tr('、', ', ', ', '))}${count > values.length ? tr(' 等 $1 个', ' ($1 total)', ' (всего $1)', count) : ''}`;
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
    const args = { name: c.names.join(tr('」「', '”, “', '», «')), count: `${c.nodes ?? 0}` };
    return [said(`history_source_${c.change}${counted ? '' : '/unknown'}`, args)];
  }
  const what = HISTORY_NOUNS[c.kind];
  return [
    c.count === 1
      ? tr('$1$2 $3', '$1 $2 $3', '$1 $2 $3', change, what, c.names[0] ?? '')
      : tr('$1 $2 个$3', '$1 $3 × $2', '$1: $3 × $2', change, c.count, what),
  ];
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
    items.push(tr('修改路由规则', 'Edit routing rules', 'Изменить правила маршрутизации'));
  if (changes.final != null) items.push(said('history_final', { outbound: outbound(changes.final) }));
  if (changes.dns_rules_changed) items.push(tr('修改 DNS 规则', 'Edit DNS rules', 'Изменить правила DNS'));
  if (changes.dns_settings_changed)
    items.push(tr('修改 DNS 设置', 'Edit DNS settings', 'Изменить настройки DNS'));
  if (changes.subscriptions_changed && !changes.items.some((c) => c.kind === 'subscription'))
    items.push(tr('修改$1', 'Edit $1', 'Изменить: $1', WORDS.subscription));
  if (changes.latency_test_changed)
    items.push(tr('修改测速设置', 'Edit latency test settings', 'Изменить настройки проверки задержки'));
  if (changes.control_changed)
    items.push(
      tr('修改控制接口设置', 'Edit control interface settings', 'Изменить настройки интерфейса управления'),
    );
  if (items.length > 4)
    return tr(
      '$1 等 $2 项',
      '$1 ($2 total)',
      '$1 (всего $2)',
      items.slice(0, 3).join(tr('、', ', ', ', ')),
      items.length,
    );
  return items.join(tr('、', ', ', ', '));
}

const LAYER_LABELS: Record<string, string> = {
  device: tr('本机设置变了', 'Device settings changed', 'Настройки устройства изменены'),
  overlays: tr('临时修改变了', 'Temporary changes updated', 'Временные изменения обновлены'),
  base_dir: tr('规则集目录变了', 'Rule set directory changed', 'Каталог наборов правил изменён'),
  managed: tr('订阅地址变了', 'Subscription URL changed', 'Адрес подписки изменён'),
  config: tr('配置变了', 'Configuration changed', 'Конфигурация изменена'),
};
/** What a version changed besides what its diff itemizes, such as `本机设置变了`. */
export function describeLayers(e: HistoryEntry): string {
  return (e.changed ?? []).map((l) => LAYER_LABELS[l] ?? l).join(tr('、', ', ', ', '));
}

type Base = { generation: number; at: number; who: string; account?: string };

/** A summary by what made the version. */
function describeSource(sorted: HistoryEntry[], i: number, base: Base): VersionView {
  const e = sorted[i] as HistoryEntry;
  const prev = sorted[i - 1];
  const { added, removed } = overlayChanges(prev, e);
  switch (e.source) {
    case 'startup':
      return {
        ...base,
        who: tr('启动', 'Startup', 'Запуск'),
        kind: 'change',
        what: tr('启动时的配置', 'Startup configuration', 'Начальная конфигурация'),
      };
    case 'startup_changed':
      return {
        ...base,
        who: tr('启动', 'Startup', 'Запуск'),
        kind: 'change',
        what: tr(
          '启动时发现配置改过',
          'Configuration change detected at startup',
          'При запуске обнаружены изменения конфигурации',
        ),
      };
    case 'overlay_added':
      return {
        ...base,
        kind: 'overlay',
        what: tr(
          '临时修改：$1',
          'Temporary change: $1',
          'Временное изменение: $1',
          added.map(overlayTitle).join(tr('；', '; ', '; ')) || WORDS.added,
        ),
      };
    case 'overlay_removed':
      return {
        ...base,
        kind: 'removal',
        what: tr(
          '撤销临时修改：$1',
          'Undid temporary change: $1',
          'Отменено временное изменение: $1',
          removed.map(overlayTitle).join(tr('；', '; ', '; ')) || '',
        ),
      };
    case 'overlay_expired':
      return {
        ...base,
        who: tr('自动', 'Automatic', 'Авто'),
        kind: 'expiry',
        what: tr(
          '临时修改到期：$1',
          'Temporary change expired: $1',
          'Истекло временное изменение: $1',
          removed.map(overlayTitle).join(tr('；', '; ', '; ')) || '',
        ),
      };
    case 'rollback': {
      const restored = sorted.find((v) => v.generation === e.restored);
      return {
        ...base,
        kind: 'rollback',
        what: restored?.applied_at_ms
          ? tr(
              '回到 $1 的配置',
              'Restore configuration from $1',
              'Восстановить конфигурацию от $1',
              new Date(restored.applied_at_ms).toLocaleString(locale, { hour12: false }),
            )
          : tr('回到较早的一版', 'Restore an earlier version', 'Восстановить предыдущую версию'),
      };
    }
    case 'conversion':
      return {
        ...base,
        who: tr('启动', 'Startup', 'Запуск'),
        kind: 'change',
        what: tr('转换旧格式', 'Convert legacy format', 'Преобразовать старый формат'),
      };
    case 'device':
      return { ...base, kind: 'change', what: tr('本机设置', 'Device settings', 'Настройки устройства') };
    case 'profile_switch':
      return {
        ...base,
        kind: 'change',
        what: e.profile
          ? said('history_switched', { profile: e.profile })
          : tr('切换配置', 'Switch configuration', 'Сменить конфигурацию'),
      };
    case 'takeover':
      return {
        ...base,
        kind: 'change',
        what: tr('改成自定义', 'Switched to custom', 'Переход на собственную конфигурацию'),
      };
    case 'hand_back':
      return {
        ...base,
        kind: 'change',
        what: tr('改回跟随机场', 'Resume provider updates', 'Возобновить обновления от поставщика'),
      };
    case 'managed_update':
      return { ...base, kind: 'change', what: tr('订阅更新', 'Subscription update', 'Обновление подписки') };
    case 'follow_update':
      return { ...base, kind: 'change', what: tr('跟随更新', 'Provider update', 'Обновление от поставщика') };
    case 'write':
      return { ...base, kind: 'change', what: tr('写进配置文件', 'Save to file', 'Записать в файл') };
    default:
      return {
        ...base,
        kind: 'change',
        what: tr('应用配置', 'Apply configuration', 'Применить конфигурацию'),
      };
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
    const detail = [summarizeChange(e), describeLayers(e)].filter(Boolean).join(tr('、', ', ', ', '));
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
    out.push(
      dropped
        ? {
            ...v,
            what: tr(
              '$1；$2 条临时修改因此失效',
              '$1. Temporary changes invalidated: $2',
              '$1. Отменено временных изменений: $2',
              v.what,
              dropped,
            ),
          }
        : v,
    );
  });
  return out;
}
