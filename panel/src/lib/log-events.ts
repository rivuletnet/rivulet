import { locale, plural, tr } from './locale';
// Localized kernel log lines: each line is read from the event it carries (`LogEntry.event`,
// the event `events.subscribe` sends), never from the English message, in the words of the
// text table (`apps/text.toml`). A line without an event stays as the kernel wrote it, of
// kind `other`. Every event kind and lifecycle step has its sentence here; the switches end
// in `never`, so a new kind fails the type check.
import { networkName } from './networks';
import * as text from './text.gen';
import type {
  AttentionItem,
  AttentionResolution,
  Conclusion,
  ConclusionEnd,
  ConfigChange,
  ConfigProblem,
  ControlProblem,
  Event,
  InsightFinding,
  Lifecycle,
  LogEntry,
  LogLevel,
  Overlay,
  PathObservation,
  RejectCause,
  ResourceProblem,
  RoutesChange,
  RoutingProblem,
  StateProblem,
  StateStore,
  SystemProblem,
} from './api/schema.gen';
import { captureLabel } from './capture';
import type { IconName } from './components/Icon.svelte';
import { conclusionArgs, duration, headline, pick, type Sentence } from './conclusions';
import { size } from './format';
import { phrase, reasonText } from './reasons';
import { skipReason } from './sources';
import { href } from './stores/router.svelte';
import { bare, WORDS } from './words';

export type LogKind = 'config' | 'node' | 'ruleSet' | 'tailscale' | 'dns' | 'system' | 'other';

/** Each kind's name and the icon a line shows. */
export const KINDS: { readonly [K in LogKind]: { title: string; icon: IconName } } = {
  config: { title: tr('配置', 'Configuration', 'Конфигурация'), icon: 'config' },
  node: { title: tr('节点和选择组', 'Nodes and groups', 'Узлы и группы'), icon: 'nodes' },
  ruleSet: { title: text.objectKind.rule_set ?? '', icon: 'rules' },
  tailscale: { title: 'Tailscale', icon: 'tailnet' },
  dns: { title: 'DNS', icon: 'dns' },
  system: { title: tr('系统和服务', 'System and service', 'Система и служба'), icon: 'device' },
  other: { title: tr('其他', 'Other', 'Другое'), icon: 'logs' },
};

/** An object a line names, which the panel may open. */
export type LogLink =
  | { kind: 'outbound'; name: string }
  | { kind: 'ruleSet'; name: string }
  | { kind: 'peer'; name: string }
  | { kind: 'network'; name: string }
  | { kind: 'service'; name: string };

export type Part = string | { text: string; link: LogLink };

export interface Field {
  label: string;
  value: string;
}

export interface LogEvent {
  kind: LogKind;
  parts: Part[];
  fields: Field[];
}

export const partText = (p: Part) => (typeof p === 'string' ? p : p.text);
export const eventText = (e: LogEvent) => e.parts.map(partText).join('');

/** Where a named object opens in the panel; networks and services have no page here. */
export function linkHref(link: LogLink): string | null {
  switch (link.kind) {
    case 'outbound':
      return href('nodes', link.name);
    case 'ruleSet':
      return href('config');
    case 'peer':
      return href('tailscale');
    case 'network':
    case 'service':
      return null;
  }
}

// --- words

const out = (tag: string): Part => ({ text: tag, link: { kind: 'outbound', name: tag } });
const ruleSet = (tag: string): Part => ({ text: tag, link: { kind: 'ruleSet', name: tag } });
const peer = (name: string): Part => ({ text: name, link: { kind: 'peer', name } });
const net = (id: string, name = id): Part => ({ text: name, link: { kind: 'network', name: id } });
const service = (name: string, called?: string | null): Part => ({
  text: called ?? name,
  link: { kind: 'service', name },
});

/** The fields that have a value. */
function f(...pairs: [string, string | null | undefined][]): Field[] {
  return pairs.filter((p): p is [string, string] => !!p[1]).map(([label, value]) => ({ label, value }));
}

const ev = (kind: LogKind, parts: Part[], fields: Field[] = []): LogEvent => ({ kind, parts, fields });

type Arg = Part | null | undefined;

/**
 * A phrase of the text table filled into parts, so a named object stays a link: as
 * `text.fill`, a ` · ` part whose placeholder has no value is left out.
 */
export function say(phrase: string | undefined, args: Readonly<Record<string, Arg>>): Part[] {
  const parts: Part[] = [];
  for (const piece of (phrase ?? '').split(' · ')) {
    const filled: Part[] = [];
    let at = 0;
    let missing = false;
    for (const m of piece.matchAll(/\{(\w+)\}/g)) {
      const value = args[m[1] as string];
      if (value === null || value === undefined || partText(value) === '') {
        missing = true;
        break;
      }
      filled.push(piece.slice(at, m.index), value);
      at = (m.index ?? 0) + m[0].length;
    }
    if (missing) continue;
    filled.push(piece.slice(at));
    if (parts.length) parts.push(' · ');
    parts.push(...filled);
  }
  // Adjacent text as one string, no empty ones.
  return parts.reduce<Part[]>((all, p) => {
    if (p === '') return all;
    const last = all.at(-1);
    if (typeof p === 'string' && typeof last === 'string') all[all.length - 1] = last + p;
    else all.push(p);
    return all;
  }, []);
}

const word = (key: string): string => text.word[key] ?? key.slice(key.indexOf('.') + 1);
const sideWord = (side: 'upload' | 'download') => word(`side.${side}`);
const stageWord = (s: string) => text.stage[s] ?? s;
const conclusionWord = (k: string) => text.conclusion[k] ?? k;

/** A flow error's category, as the kernel writes it: `timeout`, `io (connection reset)`. */
const ERRORS: Record<string, string> = {
  refused: tr('被拒绝', 'Rejected', 'Отклонено'),
  timeout: word('io_kind.timed out'),
  dns: bare('latency.resolve'),
  rejected: tr('被拦截', 'Blocked', 'Заблокировано'),
  dropped: tr('被丢弃', 'Dropped', 'Отброшено'),
  certificate: tr('证书出错', 'Certificate error', 'Ошибка сертификата'),
  auth: bare('outbound.auth'),
  protocol: bare('outbound.protocol'),
  unsupported: bare('import.unsupported'),
  cancelled: tr('被取消', 'Cancelled', 'Отменено'),
  io: tr('出错', 'Error', 'Ошибка'),
};
export const LEVELS: { readonly [L in LogLevel]: string } = {
  error: tr('错误', 'Error', 'Ошибка'),
  warn: tr('警告', 'Warning', 'Предупреждение'),
  info: tr('信息', 'Info', 'Информация'),
  debug: tr('调试', 'Debug', 'Отладка'),
  trace: tr('跟踪', 'Trace', 'Трассировка'),
};

function errorWord(category: string): string {
  const head = category.split(' ')[0] ?? category;
  return ERRORS[head] ?? category;
}

/**
 * Who did it, as the kernel records it: the apps name themselves `macOS App`, the command
 * line `rivulet …` or `SIGHUP`; an account over HTTP is recorded as its own name, kept.
 */
export function who(actor: string | null | undefined): string | null {
  if (!actor) return null;
  if (actor === 'App' || actor.endsWith(' App')) return 'App';
  if (actor.startsWith('rivulet ') || actor === 'SIGHUP')
    return tr('命令行', 'Command line', 'Командная строка');
  if (actor === 'startup') return tr('启动', 'Startup', 'Запуск');
  if (actor === 'expiry') return tr('到期', 'Expired', 'Истёк срок');
  if (actor.startsWith('rollback to ')) return tr('回滚', 'Rollback', 'Откат');
  return actor;
}

/**
 * Who made a change: `面板` when an account logged in over HTTP made it (the account then
 * shows as its own field), else the actor as `who` reads it.
 */
export function source(actor: string | null | undefined, account: string | null | undefined): string | null {
  return account ? tr('面板', 'Panel', 'Панель') : who(actor);
}

/** Where a configuration generation came from: its history source, else who applied it. */
export function origin(c: ConfigChange): string | null {
  switch (c.source) {
    case 'startup':
    case 'startup_changed':
      return tr('启动', 'Startup', 'Запуск');
    case 'managed_update':
      return text.objectKind.subscription ?? null;
    case 'conversion':
      return tr('导入', 'Import', 'Импорт');
    case 'device':
      return tr('本机设置', 'Device settings', 'Настройки устройства');
    case 'write':
      return source(c.actor, c.account) ?? tr('写入文件', 'Write to file', 'Запись в файл');
    case 'profile_switch':
      return tr('切换配置', 'Switch configuration', 'Сменить конфигурацию');
    case 'rollback':
      return tr('回滚', 'Rollback', 'Откат');
    case 'takeover':
      return tr('改成自定义', 'Switched to custom', 'Переход на собственную конфигурацию');
    case 'hand_back':
      return tr('改回跟随机场', 'Resume provider updates', 'Возобновить обновления от поставщика');
    case 'follow_update':
      return tr('跟随更新', 'Provider update', 'Обновление от поставщика');
    case 'overlay_added':
    case 'overlay_removed':
    case 'overlay_expired':
      return word('state_store.overlays');
    default:
      return source(c.actor, c.account);
  }
}

const by = (actor: string | null | undefined, account: string | null | undefined): Part[] => {
  const w = source(actor, account);
  return w ? [` · ${w}`] : [];
};

export { duration };

/** What became of a temporary change, by what it is for. */
function temporary(key: string, o: Overlay): Part[] {
  if (!o.note) return say(E[`${key}/unnamed`], { id: String(o.id) });
  if (key !== 'overlay_added') return say(E[key], { note: o.note });
  const { expires_at_ms: end, created_at_ms: start } = o;
  if (end == null || end <= start) return say(E[`${key}/lasting`], { note: o.note });
  return say(E[key], { note: o.note, duration: duration(end - start) });
}

const reason = (
  code: string | null | undefined,
  params: Record<string, unknown> | null | undefined,
  message: string,
) => reasonText(code, params, message);

// --- refusals, also used by the connections page

/** What refused a flow. Every cause is listed. */
export const REJECT_CAUSES: { readonly [C in RejectCause]: string } = {
  rule: bare('route.rule_rejected'),
  flow_limit: bare('route.flow_limit'),
  block: bare('route.blocked'),
  unsupported: bare('route.unsupported'),
  observation: tr('路径不通', 'Path unreachable', 'Путь недоступен'),
};

/** What refused a flow; a cause this panel does not know reads as itself. */
export function rejectCause(cause: RejectCause): string {
  return REJECT_CAUSES[cause] ?? cause;
}

// --- events

const E = text.event;

/** The sentence for an event; null for the kinds that never come as a log line. */
export function render(event: Event): LogEvent | null {
  switch (event.kind) {
    case 'fakeip_changed': {
      const r = event.data;
      return ev('dns', say(E.fakeip_changed, { reason: reason(r.code, r.params, r.code) }));
    }
    case 'flow_opened': {
      const flow = event.data;
      return ev(
        'node',
        say(E.flow_opened, { destination: flow.destination, outbound: out(flow.route.outbound) }),
        f(
          [tr('来源', 'Source', 'Источник'), flow.source],
          [tr('入站', 'Inbound', 'Вход'), flow.inbound],
          [tr('连接', 'Connections', 'Подключения'), `#${flow.id}`],
        ),
      );
    }
    case 'flow_closed': {
      const end = event.data;
      return ev(
        'node',
        say(E.flow_closed, { id: String(end.id), outbound: out(end.route.outbound) }),
        f(
          [sideWord('upload'), size(end.uploaded_bytes)],
          [sideWord('download'), size(end.downloaded_bytes)],
          [tr('错误', 'Error', 'Ошибка'), end.error ? reason(end.code, end.params, end.error) : null],
        ),
      );
    }
    case 'flow_rejected': {
      const r = event.data;
      return ev(
        'node',
        say(E.flow_rejected, { destination: r.destination }),
        f(
          [tr('来源', 'Source', 'Источник'), r.source],
          [tr('入站', 'Inbound', 'Вход'), r.inbound],
          [tr('原因', 'Reason', 'Причина'), reason(r.code, r.params, rejectCause(r.cause))],
        ),
      );
    }
    case 'config_applied': {
      const c = event.data;
      const from = origin(c);
      return ev(
        'config',
        [...say(E.config_applied, {}), ...(from ? [` · ${from}`] : [])],
        f(
          [tr('发起', 'Initiator', 'Инициатор'), source(c.actor, c.account)],
          [tr('账户', 'Account', 'Учётная запись'), c.account],
        ),
      );
    }
    case 'profile_changed':
      return ev('config', say(E.profile_changed, { name: event.data.name }));
    case 'profile_list_changed':
      return ev('config', say(E.profile_list_changed, {}));
    case 'agent_changes':
      return ev('config', say(E.agent_changes, {}));
    case 'link_changed':
      return ev('config', say(E.link_changed, {}));
    case 'link_viewed': {
      const v = event.data;
      return ev('config', say(E.link_viewed, { device: v.name, viewer: v.viewer ?? '' }));
    }
    case 'follow_changed': {
      const s = event.data;
      const args = { device: s.source.device_name ?? '', profile: s.source.profile };
      const p = s.problem;
      return p
        ? ev(
            'config',
            say(E['follow_changed/problem'], { ...args, reason: reason(p.code, p.params, p.error) }),
          )
        : ev('config', say(E.follow_changed, args));
    }
    case 'component_error': {
      const e = event.data;
      const why = (e.code ? phrase(e.code, e.params) : undefined) ?? errorWord(e.category ?? e.message);
      return ev(
        'node',
        say(E.component_error, { name: out(e.name), error: why }),
        f([tr('目标', 'Destination', 'Цель'), e.target]),
      );
    }
    case 'component_rebuilt': {
      const r = event.data;
      const why = f([tr('原因', 'Reason', 'Причина'), reason(r.code, r.params, r.reason)]);
      if (r.kind === 'outbound') return ev('node', say(E.component_rebuilt, { name: out(r.name) }), why);
      if (r.kind === 'rule_set')
        return ev('ruleSet', say(E.component_rebuilt, { name: ruleSet(r.name) }), why);
      if (r.kind.startsWith('dns')) return ev('dns', say(E.component_rebuilt, { name: r.name }), why);
      return ev('system', say(E.component_rebuilt, { name: r.name }), why);
    }
    case 'selector_changed': {
      const s = event.data;
      return ev('node', [
        ...say(E.selector_changed, { group: out(s.group), member: out(s.member) }),
        ...(s.replaced ? [tr(' · $1 已不在', ' · $1 no longer exists', ' · $1 больше нет', s.replaced)] : []),
      ]);
    }
    case 'group_switched': {
      const s = event.data;
      if (s.network === 'udp' && !s.member && s.code) return ev('node', [reason(s.code, s.params, s.group)]);
      const args = {
        group: out(s.group),
        previous: s.previous ? out(s.previous) : null,
        member: s.member ? out(s.member) : tr('无', 'None', 'Нет'),
        reason: word(`group_switch_reason.${s.reason}`),
      };
      const parts = say(s.previous ? E['group_switched/from'] : E.group_switched, args);
      if (s.network === 'udp') parts.push(' · UDP');
      return ev('node', parts);
    }
    case 'latency_tested': {
      const r = event.data;
      if (r.error)
        return ev(
          'node',
          say(E['latency_tested/failed'], { outbound: out(r.outbound) }),
          f(
            [tr('原因', 'Reason', 'Причина'), reason(r.error.code, r.error.params, r.error.message)],
            [tr('网址', 'URL', 'URL'), r.url],
          ),
        );
      const ms = r.unified_ms ?? r.cold_ms;
      return ev(
        'node',
        ms !== null && ms !== undefined
          ? say(E.latency_tested, { outbound: out(r.outbound), latency: `${ms} ${tr('ms', 'ms', 'мс')}` })
          : [out(r.outbound), tr(' 测速完成', ' latency test complete', ': проверка задержки завершена')],
        f(
          [
            tr('新连接', 'New connection', 'Новое подключение'),
            r.cold_ms !== null && r.cold_ms !== undefined ? `${r.cold_ms} ${tr('ms', 'ms', 'мс')}` : null,
          ],
          [tr('网址', 'URL', 'URL'), r.url],
        ),
      );
    }
    case 'rule_set_updated':
      return ev('ruleSet', say(E.rule_set_updated, { tag: ruleSet(event.data) }));
    case 'rule_set_failed': {
      const r = event.data;
      const key = r.fallback === 'cached' ? 'rule_set_failed' : `rule_set_failed/${r.fallback}`;
      return ev(
        'ruleSet',
        say(E[key] ?? E.rule_set_failed, { tag: ruleSet(r.name) }),
        f([tr('原因', 'Reason', 'Причина'), reason(r.code, r.params, r.error)]),
      );
    }
    case 'subscription_updated': {
      const c = event.data;
      const count = (n: number) => (n > 0 ? String(n) : null);
      return ev(
        'node',
        say(E.subscription_updated, {
          name: c.name,
          added: count(c.added),
          removed: count(c.removed),
          renamed: count(c.renamed),
        }),
      );
    }
    case 'subscription_failed': {
      const r = event.data;
      return ev(
        'node',
        say(E.subscription_failed, { name: r.name }),
        f([tr('原因', 'Reason', 'Причина'), reason(r.code, r.params, r.error)]),
      );
    }
    case 'managed_failed': {
      const r = event.data;
      return ev(
        'config',
        say(E.managed_failed, {}),
        f([tr('原因', 'Reason', 'Причина'), reason(r.code, r.params, r.error)]),
      );
    }
    case 'managed_pending': {
      const p = event.data;
      return ev(
        'config',
        say(E.managed_pending, {}),
        f([tr('原因', 'Reason', 'Причина'), reason(p.code, p.params, p.reason)]),
      );
    }
    case 'mode_changed': {
      const m = event.data;
      return ev(
        'config',
        [
          ...say(E.mode_changed, { previous: word(`mode.${m.previous}`), mode: word(`mode.${m.mode}`) }),
          ...by(m.actor, m.account),
        ],
        f([tr('账户', 'Account', 'Учётная запись'), m.account]),
      );
    }
    case 'capture_changed': {
      const s = event.data.status;
      const read =
        s.actual.system_proxy !== null &&
        s.actual.system_proxy !== undefined &&
        s.actual.tun !== null &&
        s.actual.tun !== undefined;
      const have = read ? captureLabel(!!s.actual.system_proxy, !!s.actual.tun) : null;
      // Standing by, nothing is wanted.
      const want =
        s.standby && have !== null
          ? have
          : captureLabel(s.desired.system_proxy ?? false, s.desired.tun ?? false);
      const parts =
        have === null || have === want
          ? say(E.capture_changed, { desired: want })
          : say(E['capture_changed/differs'], { desired: want, actual: have });
      return ev(
        'system',
        parts,
        f([tr('原因', 'Reason', 'Причина'), s.reason ? reason(s.code, s.params, s.reason) : null]),
      );
    }
    case 'overlay_added': {
      const o = event.data;
      return ev(
        'config',
        [...temporary('overlay_added', o), ...by(o.actor, o.account)],
        f([tr('账户', 'Account', 'Учётная запись'), o.account]),
      );
    }
    case 'overlay_removed': {
      const o = event.data;
      return ev(
        'config',
        [...temporary('overlay_removed', o), ...by(o.actor, o.account)],
        f([tr('账户', 'Account', 'Учётная запись'), o.account]),
      );
    }
    case 'overlay_expired':
      return ev('config', temporary('overlay_expired', event.data));
    case 'overlay_invalidated': {
      const i = event.data;
      return ev(
        'config',
        temporary('overlay_invalidated', i.overlay),
        f([tr('原因', 'Reason', 'Причина'), reason(i.code, i.params, i.reason)]),
      );
    }
    case 'state_problem':
      return stateProblem(event.data);
    case 'config_problem':
      return configProblem(event.data);
    case 'resource_problem':
      return resourceProblem(event.data);
    case 'routing_problem':
      return routingProblem(event.data);
    case 'system_problem':
      return systemProblem(event.data);
    case 'control_problem':
      return controlProblem(event.data);
    case 'routes_changed':
      return routesChanged(event.data);
    case 'socket_failed':
      return ev('system', [reason(event.data.code, event.data.params, E.socket_failed ?? '')]);
    case 'system_resumed':
      return ev(
        'system',
        say(E.system_resumed, { slept: duration(event.data.slept_ms) }),
        f([
          tr('此前短睡', 'Previous short sleep', 'Предыдущий короткий сон'),
          event.data.short_sleeps ? tr('$1 次', '×$1', '×$1', event.data.short_sleeps) : null,
        ]),
      );
    case 'network_changed': {
      const n = event.data.network;
      if (!n) return ev('system', say(E['network_changed/offline'], {}));
      return ev('system', say(E.network_changed, { network: net(n.id, networkName(n)) }));
    }
    case 'observation_added':
      return observation(event.data, true);
    case 'observation_cleared':
      return observation(event.data, false);
    case 'memory_reclaimed':
      return ev('system', say(E.memory_reclaimed, { freed: size(event.data.freed_bytes) }));
    case 'insight_finding_started':
      return insight(event.data, false);
    case 'insight_finding_ended':
      return insight(event.data, true);
    case 'attention_raised':
      return attention(event.data, E.attention_raised);
    case 'attention_updated':
      return attention(event.data, E.attention_updated);
    case 'attention_resolved':
      return attentionEnded(event.data);
    case 'lifecycle':
      return lifecycle(event.data);
    case 'tailscale_status': {
      const s = event.data;
      return ev(
        'tailscale',
        say(E.tailscale_status, {
          name: s.name,
          state: word(`tailscale_state.${s.state}`),
          peers: String(s.peers?.length ?? 0),
        }),
        f([tr('错误', 'Error', 'Ошибка'), s.error ? reason(s.code, s.params, s.error) : null]),
      );
    }
    case 'taildrop_received': {
      const r = event.data;
      return ev(
        'tailscale',
        say(E.taildrop_received, { from: peer(r.from), filename: r.filename }),
        f([tr('大小', 'Size', 'Размер'), size(r.size)]),
      );
    }
    case 'taildrop_sending': {
      const s = event.data;
      const key = s.state === 'sending' ? 'taildrop_sending' : `taildrop_sending/${s.state}`;
      return ev(
        'tailscale',
        say(E[key] ?? E.taildrop_sending, { target: peer(s.target), filename: s.filename }),
        f(
          [tr('大小', 'Size', 'Размер'), size(s.size)],
          [tr('原因', 'Reason', 'Причина'), s.error ? reason(s.code, s.params, s.error) : null],
        ),
      );
    }
    case 'conclusion_started':
      return conclusion(E.conclusion_started, event.data);
    case 'conclusion_updated':
      return conclusion(E.conclusion_updated, event.data);
    case 'conclusion_ended':
      return conclusion(E.conclusion_ended, event.data, event.data.ended);
    case 'traffic':
    case 'update_changed':
    case 'traffic_total':
    case 'log':
    case 'network_named':
      return null;
    default:
      return unknown(event);
  }
}

/** A kind the type check says cannot happen: a newer kernel's, shown as the kernel wrote it. */
function unknown(event: never): null {
  void event;
  return null;
}

/** Where a line about an object goes in the log. */
function objectKind(kind: Conclusion['object']['kind']): LogKind {
  switch (kind) {
    case 'node':
    case 'group':
    case 'subscription':
      return 'node';
    case 'rule_set':
      return 'ruleSet';
    case 'endpoint':
      return 'tailscale';
    default:
      return 'system';
  }
}

/** A conclusion's line: the event's phrase around its headline. */
function conclusion(phrase: string | undefined, c: Conclusion, ended?: ConclusionEnd): LogEvent {
  return ev(
    objectKind(c.object.kind),
    say(phrase, { headline: headline(c), ended: ended ? (text.conclusionEnd[ended] ?? ended) : null }),
  );
}

/** A path observation, said as its conclusion; the path it holds on is a field. */
function observation(o: PathObservation, started: boolean): LogEvent {
  const kind: LogKind = o.fact.kind === 'suspect_dns' ? 'dns' : o.path.kind === 'node' ? 'node' : 'system';
  const fact = conclusionWord(o.fact.kind).replace(/ · .*$/, '');
  return ev(
    kind,
    say(started ? E.observation_added : E.observation_cleared, { fact }),
    o.fact.kind === 'captive_portal'
      ? []
      : f([tr('路径', 'Path', 'Путь'), o.path.kind === 'node' ? o.path.tag : word('mode.direct')]),
  );
}

type Attention = AttentionItem | AttentionResolution;

/** An attention item as a conclusion of its kind: its data as the args. */
function asConclusion(item: Attention): Sentence {
  const args: Record<string, string> = {};
  for (const [k, v] of Object.entries(item.data as Record<string, unknown>)) {
    if (typeof v === 'string' || typeof v === 'number' || typeof v === 'boolean') args[k] = String(v);
    else if (Array.isArray(v)) args[k] = v.map(String).join(', ');
  }
  return { kind: item.kind, args, object: { kind: 'device', name: '' }, text: item.text };
}

/** The headline of an item and the line under it, with the object a link where it has one. */
function attentionHeadline(item: Attention): Part[] {
  const c = asConclusion(item);
  const a = conclusionArgs(c);
  const links: Record<string, Arg> = { ...a };
  const d = item.data as Record<string, unknown>;
  if (typeof d.outbound === 'string') links.outbound = out(d.outbound);
  if (typeof d.group === 'string') links.group = out(d.group);
  if (typeof d.network === 'string') links.network = net(d.network);
  if (typeof d.service === 'string') links.service = service(d.service, a.site_name);
  if (typeof d.rule_set === 'string') links.rule_set = ruleSet(d.rule_set);
  if (typeof d.endpoint === 'string') links.endpoint = peer(d.endpoint);
  const head = say(pick(text.conclusion, c) ?? item.kind, links);
  if (!('level' in item)) return head;
  const more = text.fill(pick(text.attention, c) ?? '', a);
  return more ? [...head, ` · ${more}`] : head;
}

/** Where an item's line goes in the log. */
function attentionKind(item: Attention): LogKind {
  switch (item.kind) {
    case 'node_down':
    case 'group_down':
    case 'node_slow':
    case 'subscription_expiring':
    case 'subscription_expired':
    case 'subscription_quota_low':
    case 'subscription_used_up':
      return 'node';
    case 'rule_set_empty':
      return 'ruleSet';
    case 'tailscale_needs_login':
    case 'tailscale_needs_approval':
      return 'tailscale';
    case 'managed_failed':
      return 'config';
    default:
      return 'system';
  }
}

function attention(item: AttentionItem, phrase: string | undefined): LogEvent {
  return ev(attentionKind(item), say(phrase, { headline: attentionHeadline(item).map(partText).join('') }), [
    ...f([tr('级别', 'Level', 'Уровень'), text.level[item.conclusion_level]]),
  ]);
}

function attentionEnded(r: AttentionResolution): LogEvent {
  return ev(
    attentionKind(r),
    say(E.attention_resolved, {
      headline: attentionHeadline(r).map(partText).join(''),
      ended: text.conclusionEnd[r.ended] ?? r.ended,
    }),
  );
}

/** An inference, said in the table's words: `推测 蜂窝 变慢`. */
function insight(finding: InsightFinding, ended: boolean): LogEvent {
  let subject: Part = net(finding.network);
  let kind: LogKind = 'system';
  const cause = finding.cause;
  if (cause?.kind === 'outbound' && cause.outbound) {
    subject = out(cause.outbound);
    kind = 'node';
  } else if (cause?.kind === 'service' && cause.service) {
    subject = service(cause.service, cause.site_name);
  }
  // More than the name when that alone says too much: `hk 或本地网络`.
  const called = cause?.text?.startsWith('word.') ? text.word[cause.text.slice('word.'.length)] : undefined;
  const line = (phrase: string | undefined, args: Record<string, Arg>) =>
    say(called ? phrase?.replace('{subject}', called) : phrase, { subject, outbound: subject, ...args });
  const about = cause?.kind === 'dns' ? 'DNS ' : '';
  const slower = (finding.slower_stages ?? []).map(stageWord);
  const failing = (finding.failure_stages ?? []).map(stageWord);
  const fields = f(
    [conclusionWord('slower'), slower.join(tr('、', ', ', ', '))],
    [tr('失败', 'Failed', 'Сбой'), failing.join(tr('、', ', ', ', '))],
    [
      tr('依据', 'Evidence', 'Основание'),
      plural(finding.evidence.length, '组', ['group', 'groups'], ['группа', 'группы', 'групп']),
    ],
  );
  if (ended) {
    const end =
      finding.ended === 'recovered'
        ? (text.conclusionEnd.recovered ?? '')
        : finding.ended === 'no_samples'
          ? tr(
              '样本不足，停止判断',
              'Insufficient samples. Assessment stopped',
              'Недостаточно данных. Оценка остановлена',
            )
          : finding.ended === 'superseded'
            ? (text.conclusionEnd.superseded ?? '')
            : tr(
                '判断结束，原因未知',
                'Assessment ended for an unknown reason',
                'Оценка завершена по неизвестной причине',
              );
    return ev(kind, line(E.insight_finding_ended, { end: about + end }), fields);
  }
  const states = finding.states.map((s) => word(`insight_state.${s}`)).join(tr('、', ', ', ', '));
  return ev(kind, line(E.insight_finding_started, { states: about + states }), fields);
}

// --- problems: the kernel's warnings, each from its fields

/** A file in the state directory, in the table's words. */
export const storeWord = (store: StateStore): string => word(`state_store.${store}`);

/** `FakeIP 映射`, `订阅 机场 的重试时间`; a store this panel does not know reads as itself. */
export function storeName(p: StateProblem): string {
  if (p.store === 'subscription_retry' && p.name)
    return tr(
      '订阅 $1 的重试时间',
      'Retry time for subscription $1',
      'Время повтора для подписки $1',
      p.name,
    );
  if (p.store === 'rule_set_retry' && p.name)
    return tr(
      '规则集 $1 的重试时间',
      'Retry time for rule set $1',
      'Время повтора для набора правил $1',
      p.name,
    );
  return storeWord(p.store);
}

/** A space between a name ending in a Latin letter, digit or `_` and the Chinese after it. */
const spaced = (name: string) => (/[A-Za-z0-9_]$/.test(name) ? `${name} ` : name);

const reasonOf = (
  r: { code: string; params?: Record<string, unknown> | null } | null | undefined,
  message: string,
) => (r ? reasonText(r.code, r.params, message) : message);

function stateProblem(p: StateProblem): LogEvent {
  const store = spaced(storeName(p));
  const error = f([tr('错误', 'Error', 'Ошибка'), p.error]);
  switch (p.problem) {
    case 'unreadable':
      return p.entry !== null && p.entry !== undefined
        ? ev(
            'system',
            [
              tr(
                '临时修改 $1 读不了，已忽略',
                'Cannot read temporary change $1. Ignored',
                'Временное изменение $1 не прочитано и пропущено',
                p.entry,
              ),
            ],
            error,
          )
        : ev(
            'system',
            [tr('$1读不了，已忽略', 'Cannot read $1. Ignored', 'Не удалось прочитать $1. Пропущено', store)],
            error,
          );
    case 'unsupported_version':
      return p.version !== null && p.version !== undefined
        ? ev('system', [
            tr(
              '$1是第 $2 版格式，已忽略',
              'Ignored $1 with format version $2',
              'Пропущено: $1, версия формата $2',
              store,
              p.version,
            ),
          ])
        : ev('system', [
            tr('$1读不了，已忽略', 'Cannot read $1. Ignored', 'Не удалось прочитать $1. Пропущено', store),
          ]);
    case 'save_failed':
      return ev('system', [tr('$1没能保存', 'Could not save $1', 'Не удалось сохранить $1', store)], error);
    default:
      // A problem a newer kernel added: the store and the raw value, without fields.
      return ev('system', [tr('$1：$2', '$1: $2', '$1: $2', storeName(p), raw(p.problem))]);
  }
}

function configProblem(p: ConfigProblem): LogEvent {
  const config = (text: string, fields: Field[] = []) => ev('config', [text], fields);
  switch (p.kind) {
    case 'files_not_reloaded':
      return config(
        tr(
          '本地文件没能重新读取，沿用上一版',
          'Could not reload local file. Keeping previous version',
          'Не удалось перечитать файл. Сохранена прежняя версия',
        ),
        f([tr('错误', 'Error', 'Ошибка'), p.error]),
      );
    case 'expiry_failed':
      return config(
        tr(
          '到期的临时修改没能移除，稍后重试',
          'Could not remove expired changes. Will retry',
          'Не удалось удалить просроченные изменения. Попробуем позже',
        ),
        f([tr('错误', 'Error', 'Ошибка'), p.error]),
      );
    case 'profile_fallback': {
      const fields = f(
        [tr('错误', 'Error', 'Ошибка'), p.error],
        [tr('删除失败', 'Deletion failed', 'Ошибка удаления'), p.remove_error],
      );
      switch (p.cause) {
        case 'unreadable':
          return config(
            tr(
              '保存的配置选择读不了，改用默认配置',
              'Cannot read saved configuration choice. Using default',
              'Выбор конфигурации не прочитан. Используется стандартная',
            ),
            fields,
          );
        case 'invalid_name':
          return config(
            tr(
              '保存的配置名无效，改用默认配置',
              'Invalid saved configuration name. Using default',
              'Неверное имя сохранённой конфигурации. Используется стандартная',
            ),
            fields,
          );
        case 'missing':
          return config(
            tr(
              '配置$1已不在，改用默认配置',
              'Configuration $1 no longer exists. Using default',
              'Конфигурация $1 отсутствует. Используется стандартная',
              p.profile ? ` ${p.profile} ` : '',
            ),
            fields,
          );
        default:
          return config(
            tr(
              '$1，改用默认配置',
              '$1. Using default configuration',
              '$1. Используется стандартная конфигурация',
              raw(p.cause),
            ),
            fields,
          );
      }
    }
    case 'conversion_skipped':
      return config(
        tr(
          '配置 $1 不是有效的 JSONC，转换时跳过',
          'Skipped invalid JSONC configuration $1 during conversion',
          'При преобразовании пропущена конфигурация $1 с неверным JSONC',
          p.profile,
        ),
      );
    case 'device_differs':
      return config(
        tr(
          '配置 $1 的本机设置和 $2 不同，没有保留',
          'Device settings in $1 differ from $2 and were discarded',
          'Настройки устройства в $1 отличаются от $2 и не сохранены',
          p.profile,
          p.selected,
        ),
      );
    case 'service_device_kept':
      return config(
        tr(
          '沿用服务的本机设置，配置 $1 里的没有保留',
          'Kept service device settings and discarded those in $1',
          'Сохранены настройки устройства из службы, настройки из $1 отброшены',
          p.profile,
        ),
      );
    default:
      return unknownKind('config', p);
  }
}

function resourceProblem(p: ResourceProblem): LogEvent {
  switch (p.kind) {
    case 'rules_skipped': {
      // By key, as the kernel orders them.
      const skipped = Object.entries(p.skipped).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
      const total = skipped.reduce((n, [, count]) => n + count, 0);
      return ev(
        'ruleSet',
        [`${WORDS.ruleSet} `, ruleSet(p.name), tr(' 跳过 $1 条', ' skipped: $1', ' пропущено: $1', total)],
        f(
          [tr('识别', 'Detection', 'Распознавание'), tr('$1 条', '$1', '$1', p.recognized)],
          [
            tr('跳过', 'Skipped', 'Пропущено'),
            skipped.map(([what, count]) => `${what} ${count}`).join(tr('、', ', ', ', ')),
          ],
          [
            tr('忽略 no-resolve', 'Ignore no-resolve', 'Игнорировать no-resolve'),
            p.no_resolve ? `${p.no_resolve}` : null,
          ],
        ),
      );
    }
    case 'nodes_skipped':
      return ev(
        'node',
        [
          tr(
            '订阅 $1 跳过 $2 个节点 · $3',
            'Subscription $1 skipped nodes: $2 · $3',
            'Подписка $1, пропущено узлов: $2 · $3',
            p.name,
            p.count,
            skipReason(p.cause),
          ),
        ],
        f([tr('例子', 'Example', 'Пример'), p.example]),
      );
    case 'cache_unusable': {
      const fields = f(
        [tr('原因', 'Reason', 'Причина'), reasonOf(p.reason, p.reason?.code ?? '')],
        [tr('错误', 'Error', 'Ошибка'), p.error],
      );
      switch (p.resource) {
        case 'rule_set':
          return ev(
            'ruleSet',
            [
              `${WORDS.ruleSet} `,
              ruleSet(p.name ?? ''),
              tr(
                ' 缓存不能用，重新完整下载',
                ' cache unusable. Downloading in full',
                ': кеш недоступен. Полная загрузка',
              ),
            ],
            fields,
          );
        case 'service_catalog':
          return ev(
            'system',
            [
              tr(
                '服务目录缓存不能用，重新下载',
                'Service directory cache unusable. Downloading again',
                'Кеш каталога служб недоступен. Повторная загрузка',
              ),
            ],
            fields,
          );
        default:
          return ev(
            'system',
            [
              tr(
                '$1缓存不能用，重新下载',
                '$1 cache unusable. Downloading again',
                'Кеш $1 недоступен. Повторная загрузка',
                spaced(raw(p.resource)),
              ),
            ],
            fields,
          );
      }
    }
    case 'cache_restored':
      return ev(
        'ruleSet',
        [
          `${WORDS.ruleSet} `,
          ruleSet(p.name),
          tr(' 已重新完整下载', ' downloaded again in full', ': полная повторная загрузка завершена'),
        ],
        f([tr('原因', 'Reason', 'Причина'), reasonOf(p.reason, p.reason?.code ?? '')]),
      );
    case 'service_catalog_failed':
      return ev(
        'system',
        [
          tr(
            '服务目录更新失败，稍后重试',
            'Service directory update failed. Will retry',
            'Не удалось обновить каталог служб. Повторим позже',
          ),
        ],
        f([tr('原因', 'Reason', 'Причина'), reasonOf(p.reason, p.error)]),
      );
    case 'service_catalog_url':
      return ev(
        'system',
        [tr('服务目录地址无效', 'Invalid service directory address', 'Неверный адрес каталога служб')],
        f([tr('地址', 'Address', 'Адрес'), p.url], [tr('错误', 'Error', 'Ошибка'), p.error]),
      );
    default:
      return unknownKind('system', p);
  }
}

function routingProblem(p: RoutingProblem): LogEvent {
  switch (p.kind) {
    case 'flow_limit':
      return ev('system', [
        tr(
          '连接数到了上限 $1，拒绝新连接',
          'Connection limit of $1 reached. Rejecting new connections',
          'Достигнут предел подключений ($1). Новые отклоняются',
          p.limit,
        ),
      ]);
    case 'resolve_failed':
      return ev(
        'dns',
        [
          tr(
            '分流时解析 $1 失败',
            'Could not resolve $1 during routing',
            'Не удалось разрешить $1 при маршрутизации',
            p.name,
          ),
        ],
        f([tr('原因', 'Reason', 'Причина'), reasonOf(p.reason, errorWord(p.category))]),
      );
    case 'udp_unsupported':
      return ev('node', [
        out(p.outbound),
        tr(
          ' 不支持 UDP，丢弃发往 $1 的数据包',
          ' does not support UDP. Dropped packet to $1',
          ' не поддерживает UDP. Пакет на $1 отброшен',
          p.destination,
        ),
      ]);
    case 'udp_failed':
      return ev(
        'node',
        [
          tr(
            'UDP 发不出去，丢弃发往 $1 的数据包',
            'UDP send failed. Dropped packet to $1',
            'Сбой отправки UDP. Пакет на $1 отброшен',
            p.destination,
          ),
        ],
        f([tr('原因', 'Reason', 'Причина'), errorWord(p.category)]),
      );
    case 'direct_retry':
      return ev(
        'system',
        [tr('$1 失败，直连再试一次', '$1 failed. Retrying directly', 'Сбой $1. Повтор напрямую', p.request)],
        f([tr('原因', 'Reason', 'Причина'), reasonText(p.cause, null, p.cause)]),
      );
    case 'dns_self_answer':
      return ev('dns', [
        tr(
          '当前网络 DNS 答了隧道地址 $1，已拒绝',
          'Rejected tunnel address $1 returned by network DNS',
          'Отклонён адрес туннеля $1 от DNS текущей сети',
          p.address,
        ),
      ]);
    default:
      return unknownKind('system', p);
  }
}

function systemProblem(p: SystemProblem): LogEvent {
  const system = (text: string, fields: Field[] = []) => ev('system', [text], fields);
  switch (p.kind) {
    case 'leftover_reverted':
      return system(
        tr(
          '已撤销上次遗留的系统改动',
          'Undid system changes left over from last run',
          'Отменены системные изменения от прошлого запуска',
        ),
        f([tr('改动', 'Changes', 'Изменения'), p.change]),
      );
    case 'leftover_failed':
      return system(
        tr(
          '上次遗留的系统改动没能撤销',
          'Could not undo system changes left over from last run',
          'Не удалось отменить системные изменения от прошлого запуска',
        ),
        f([tr('改动', 'Changes', 'Изменения'), p.change], [tr('错误', 'Error', 'Ошибка'), p.error]),
      );
    case 'pf_reference_kept':
      return system(
        tr(
          'pf 的启用引用可能留到重启',
          'A pf enable reference may remain until restart',
          'Ссылка на включение pf может остаться до перезапуска',
        ),
      );
    case 'system_proxy_failed':
      return system(
        tr('没能设置系统代理', 'Could not set system proxy', 'Не удалось настроить системный прокси'),
        f([tr('错误', 'Error', 'Ошибка'), p.error]),
      );
    case 'system_proxy_restore_failed':
      return system(
        tr('没能恢复系统代理', 'Could not restore system proxy', 'Не удалось восстановить системный прокси'),
        f([tr('错误', 'Error', 'Ошибка'), p.error]),
      );
    case 'bypass_routes_failed':
      return system(
        tr(
          '没能设置绕开 TUN 的路由',
          'Could not set routes bypassing TUN',
          'Не удалось настроить маршруты в обход TUN',
        ),
        f([tr('错误', 'Error', 'Ошибка'), p.error]),
      );
    case 'block_when_down_failed':
      return system(
        tr(
          '没能设置崩溃时断网',
          'Could not enable network blocking on crash',
          'Не удалось настроить блокировку сети при сбое',
        ),
        f([tr('错误', 'Error', 'Ошибка'), p.error]),
      );
    case 'redemption_routes_failed':
      return system(
        tr(
          'FakeIP 退场路由没能更新',
          'Could not update FakeIP withdrawal routes',
          'Не удалось обновить маршруты при отключении FakeIP',
        ),
        f([tr('错误', 'Error', 'Ошибка'), p.error]),
      );
    case 'batch_io_disabled': {
      const what = p.socket === 'tun' ? p.interface || 'TUN' : p.socket === 'quic' ? 'QUIC' : raw(p.socket);
      return system(
        tr(
          '$1 改为逐包收发',
          '$1 switched to per-packet I/O',
          '$1: переход на обработку отдельных пакетов',
          what,
        ),
        f([tr('调用', 'Call', 'Вызов'), p.operation], [tr('错误', 'Error', 'Ошибка'), p.error]),
      );
    }
    case 'routing_loop':
      return system(
        tr(
          '自己的连接绕回 TUN 入站 $1，已丢弃',
          'Dropped own connection looping back to TUN inbound $1',
          'Собственное подключение вернулось на вход TUN $1 и отброшено',
          p.inbound,
        ),
        f(
          [tr('协议', 'Protocol', 'Протокол'), p.network.toUpperCase()],
          [tr('来源', 'Source', 'Источник'), p.source],
          [tr('目标', 'Destination', 'Цель'), p.destination],
        ),
      );
    default:
      return unknownKind('system', p);
  }
}

function controlProblem(p: ControlProblem): LogEvent {
  const system = (text: string, fields: Field[] = []) => ev('system', [text], fields);
  switch (p.kind) {
    case 'http_failed':
      return system(
        p.kept
          ? tr(
              '控制接口的 HTTP 端口没能更改，沿用原端口',
              'Could not change control HTTP port. Keeping previous port',
              'Не удалось сменить HTTP-порт управления. Сохранён прежний порт',
            )
          : tr(
              '控制接口的 HTTP 端口没能启动',
              'Could not open control HTTP port',
              'Не удалось открыть HTTP-порт управления',
            ),
        f([tr('错误', 'Error', 'Ошибка'), p.error]),
      );
    case 'unix_user_unknown':
      return system(
        tr(
          '本机用户 $1 不存在，不能用控制接口',
          'Local user $1 does not exist and cannot use the control interface',
          'Локальный пользователь $1 не существует. Доступ к управлению невозможен',
          p.user,
        ),
        f([tr('错误', 'Error', 'Ошибка'), p.error]),
      );
    case 'certificate_kept':
      return system(
        tr(
          'HTTP 端口 $1 的证书读不了，沿用当前证书',
          'Cannot read certificate for HTTP port $1. Keeping current certificate',
          'Сертификат HTTP-порта $1 не прочитан. Сохранён текущий',
          p.listen,
        ),
        f([tr('错误', 'Error', 'Ошибка'), p.error]),
      );
    case 'plaintext':
      return system(
        tr(
          'HTTP 端口 $1 对外开放，没有 TLS',
          'HTTP port $1 exposed externally without TLS',
          'HTTP-порт $1 доступен извне без TLS',
          p.listen,
        ),
      );
    default:
      return unknownKind('system', p);
  }
}

/** `192.168.1.2、全局 IPv6`, or `无`. */
function addresses(list: string[] | undefined, globalIpv6: boolean | undefined): string {
  const items = [...(list ?? []), ...(globalIpv6 ? [tr('全局 IPv6', 'Global IPv6', 'Глобальный IPv6')] : [])];
  return items.length ? items.join(tr('、', ', ', ', ')) : tr('无', 'None', 'Нет');
}

function routesChanged(r: RoutesChange): LogEvent {
  const closed: [string, string | null] = [
    tr('关闭连接', 'Close connection', 'Закрыть подключение'),
    r.closed ? tr('$1 条', '$1', '$1', r.closed) : null,
  ];
  switch (r.change) {
    case 'interface': {
      const previous = r.previous?.name;
      const current = r.current?.name;
      const said = !current
        ? tr(
            '默认网卡$1断开',
            'Default interface$1 disconnected',
            'Основной интерфейс$1 отключён',
            previous ? ` ${previous} ` : '',
          )
        : previous === current
          ? text.fill(E['routes_changed/gateway'] ?? '', { interface: current })
          : previous
            ? tr(
                '默认网卡从 $1 换成 $2',
                'Default interface changed from $1 to $2',
                'Основной интерфейс изменён с $1 на $2',
                previous,
                current,
              )
            : tr(
                '默认网卡换成 $1',
                'Default interface changed to $1',
                'Основной интерфейс изменён на $1',
                current,
              );
      return ev('system', [said], f([tr('网关', 'Gateway', 'Шлюз'), r.current?.gateway], closed));
    }
    case 'address':
      return ev(
        'system',
        [
          r.current
            ? tr('$1 的地址变了', 'Address changed for $1', 'Изменился адрес $1', r.current.name)
            : tr(
                '默认网卡的地址变了',
                'Default interface address changed',
                'Изменился адрес основного интерфейса',
              ),
        ],
        f(
          [tr('之前', 'Before', 'До'), addresses(r.previous_addresses, r.previous_global_ipv6)],
          [tr('现在', 'Now', 'Сейчас'), addresses(r.addresses, r.global_ipv6)],
          closed,
        ),
      );
    case 'reported':
      return ev('system', [
        tr('系统报告网络变化', 'System reported a network change', 'Система сообщила об изменении сети'),
      ]);
    default:
      return ev('system', [tr('Rivulet：$1', 'Rivulet: $1', 'Rivulet: $1', raw(r.change))]);
  }
}

/** A value a newer kernel added, which the type check says cannot happen: as it is. */
const raw = (value: never): string => String(value as unknown);

/** A kind a newer kernel added: its name, as the macOS App shows it. */
function unknownKind(kind: LogKind, value: never): LogEvent {
  return ev(kind, [tr('Rivulet：$1', 'Rivulet: $1', 'Rivulet: $1', (value as { kind?: string }).kind ?? '')]);
}

function lifecycle(step: Lifecycle): LogEvent {
  const system = (text: string, fields: Field[] = []) => ev('system', [text], fields);
  switch (step.kind) {
    case 'started':
      return system(
        tr('Rivulet $1 启动', 'Rivulet $1 started', 'Запущен Rivulet $1', step.build),
        f(
          [tr('配置文件', 'Configuration file', 'Файл конфигурации'), step.config],
          [tr('控制接口', 'Control interface', 'Интерфейс управления'), step.control_socket],
        ),
      );
    case 'stopping':
      return system(tr('收到 $1，正在停止', 'Received $1. Stopping', 'Получен $1. Остановка', step.signal));
    case 'stopped':
      return system(tr('已停止', 'Stopped', 'Остановлено'));
    case 'draining':
      return system(
        tr(
          '等 $1 条连接结束',
          'Waiting for connections to end: $1',
          'Ожидание завершения подключений: $1',
          step.open,
        ),
        f([tr('最多等', 'Wait limit', 'Предел ожидания'), tr('$1 秒', '$1 s', '$1 с', step.timeout_s)]),
      );
    case 'closing_flows': {
      const why =
        step.cause === 'timeout'
          ? tr('等待超时', 'Timed out', 'Время истекло')
          : step.cause === 'handover_timeout'
            ? tr('交接等待超时', 'Handover timed out', 'Время передачи управления истекло')
            : step.signal
              ? tr('收到 $1', 'Received $1', 'Получен $1', step.signal)
              : tr('收到信号', 'Signal received', 'Получен сигнал');
      return system(
        tr(
          '$1，关掉剩下的 $2 条连接',
          '$1. Closing remaining connections: $2',
          '$1. Закрытие оставшихся подключений: $2',
          why,
          step.open,
        ),
      );
    }
    case 'took_over':
      return system(
        tr(
          '接手完成，开始接受连接',
          'Takeover complete. Accepting connections',
          'Управление принято. Приём подключений',
        ),
      );
    case 'handed_over':
      return system(
        tr(
          '交接完成，连接都已结束',
          'Handover complete. All connections ended',
          'Управление передано. Все подключения завершены',
        ),
      );
    case 'reload_ignored':
      return system(
        tr(
          '已交接给新进程，忽略重新读取',
          'New process took over. Ignoring reload',
          'Управление передано новому процессу. Перечитывание пропущено',
        ),
      );
    case 'reloading':
      return ev(
        'config',
        [tr('重新读取配置', 'Reload configuration', 'Перечитать конфигурацию')],
        f([tr('配置文件', 'Configuration file', 'Файл конфигурации'), step.config]),
      );
    case 'reloaded':
      return ev('config', [tr('重新读取配置', 'Reload configuration', 'Перечитать конфигурацию')]);
    case 'reload_failed': {
      const why =
        step.cause === 'read'
          ? bare('resource.read')
          : step.cause === 'invalid'
            ? tr('配置有错', 'Configuration error', 'Ошибка конфигурации')
            : tr('应用失败', 'Could not apply', 'Не удалось применить');
      const keep =
        step.keeping != null
          ? tr('，沿用原配置', '. Keeping previous configuration', '. Сохранена прежняя конфигурация')
          : '';
      return ev(
        'config',
        [
          tr(
            '重新读取配置失败：$1$2',
            'Could not reload configuration: $1$2',
            'Не удалось перечитать конфигурацию: $1$2',
            why,
            keep,
          ),
        ],
        f(
          [tr('配置文件', 'Configuration file', 'Файл конфигурации'), step.config],
          [tr('错误', 'Error', 'Ошибка'), step.error],
        ),
      );
    }
    case 'upgrade_starting':
      return system(
        tr('开始升级', 'Upgrade started', 'Обновление начато'),
        f([tr('新程序', 'New executable', 'Новая программа'), step.binary]),
      );
    case 'upgrade_spawned':
      return system(
        tr('新进程已启动', 'New process started', 'Запущен новый процесс'),
        f([tr('进程', 'Process', 'Процесс'), `${step.pid}`]),
      );
    case 'upgrade_took_over':
      return system(
        tr('升级完成 · $1', 'Upgrade complete · $1', 'Обновление завершено · $1', step.build),
        f(
          [tr('用时', 'Elapsed', 'Время'), `${step.elapsed_ms} ${tr('ms', 'ms', 'мс')}`],
          [tr('待结束连接', 'Pending connections', 'Осталось подключений'), `${step.draining}`],
          [tr('其中 TUN', 'Of which TUN', 'Из них TUN'), `${step.tun}`],
          [tr('最多等', 'Wait limit', 'Предел ожидания'), tr('$1 秒', '$1 s', '$1 с', step.drain_timeout_s)],
        ),
      );
    case 'upgrade_failed':
      return system(
        tr(
          '升级失败，本进程继续运行',
          'Upgrade failed. Continuing with this process',
          'Ошибка обновления. Текущий процесс продолжает работу',
        ),
        f([tr('错误', 'Error', 'Ошибка'), step.error]),
      );
    case 'control_stopped':
      return system(
        step.error
          ? tr(
              '控制接口出错，停止运行',
              'Control interface error. Stopping',
              'Сбой интерфейса управления. Остановка',
            )
          : tr('控制接口已停止', 'Control interface stopped', 'Интерфейс управления остановлен'),
        f([tr('错误', 'Error', 'Ошибка'), step.error]),
      );
    case 'log_level_changed':
      return system(
        tr(
          '日志级别从$1换成$2',
          'Log level changed from $1 to $2',
          'Уровень журнала изменён с «$1» на «$2»',
          LEVELS[step.from],
          LEVELS[step.to],
        ),
      );
    case 'no_sleep_notification':
      return system(
        tr(
          '收不到睡眠通知，改看时钟',
          'No sleep notifications. Using the clock',
          'Нет уведомлений о сне. Используются часы',
        ),
        f([tr('原因', 'Reason', 'Причина'), step.reason]),
      );
    case 'network_watch_limited':
      return system(
        tr(
          '没有 TUN 入站时察觉不到网络变化',
          'Cannot detect network changes without a TUN inbound',
          'Без входа TUN невозможно обнаружить изменения сети',
        ),
        f([tr('原因', 'Reason', 'Причина'), step.error]),
      );
    case 'handover_tun_missing':
      return system(
        tr(
          '交接来的 TUN 入站 $1 已不在配置里',
          'Inherited TUN inbound $1 no longer configured',
          'Переданного входа TUN $1 больше нет в конфигурации',
          step.inbound,
        ),
      );
    case 'handover_unconfirmed':
      return system(
        tr(
          '没能通知旧进程接手完成',
          'Could not notify old process of takeover',
          'Не удалось уведомить прежний процесс о передаче управления',
        ),
        f([tr('错误', 'Error', 'Ошибка'), step.error]),
      );
    case 'upgrade_resumed':
      return system(
        tr(
          '升级没有完成，本进程继续运行',
          'Upgrade incomplete. Continuing with this process',
          'Обновление не завершено. Текущий процесс продолжает работу',
        ),
      );
    case 'update_restarting':
      return system(
        tr(
          '新内核不能原地交接，改为重启',
          'New core cannot take over in place. Restarting',
          'Новое ядро не может принять управление на месте. Перезапуск',
        ),
        f([tr('原因', 'Reason', 'Причина'), step.error]),
      );
    default:
      return unknownStep(step);
  }
}

/** A step a newer kernel added: its name, as the macOS App shows it. */
function unknownStep(step: never): LogEvent {
  return ev('system', [
    tr('Rivulet：$1', 'Rivulet: $1', 'Rivulet: $1', (step as { kind?: string }).kind ?? ''),
  ]);
}

/** The line as the page shows it: from its event, else as the kernel wrote it. */
export function logEvent(entry: LogEntry): LogEvent {
  const shown = entry.event ? render(entry.event) : null;
  return shown ?? ev('other', [entry.message]);
}

/** A log line in Chinese where it carries an event, otherwise the kernel's text. */
export function logText(entry: LogEntry): string {
  return eventText(logEvent(entry));
}

// --- the page's rows

/** One row: a run of entries with the same level, kind and sentence in a row, oldest first. */
export interface LogLine {
  entries: LogEntry[];
  event: LogEvent;
}

export const lineLast = (l: LogLine): LogEntry => l.entries[l.entries.length - 1] as LogEntry;

export function fold(items: readonly [LogEntry, LogEvent][]): LogLine[] {
  const lines: LogLine[] = [];
  let text = '';
  for (const [entry, event] of items) {
    const last = lines.at(-1);
    const t = eventText(event);
    if (last && lineLast(last).level === entry.level && last.event.kind === event.kind && text === t) {
      last.entries.push(entry);
      last.event = event;
    } else {
      lines.push({ entries: [entry], event });
      text = t;
    }
  }
  return lines;
}

const pad = (n: number) => String(n).padStart(2, '0');

/** `2026-12-11 15:30:02`, local time. */
export function stamp(ms: number): string {
  const d = new Date(ms);
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
}

/** The kernel's line, as a reader pastes it: `2026-12-11 15:30:02 WARN …`. */
export const rawLine = (e: LogEntry) => `${stamp(e.time_ms)} ${e.level.toUpperCase()} ${e.message}`;

export type LogRow = { kind: 'day'; day: number } | { kind: 'line'; line: LogLine };

const startOfDay = (ms: number) => {
  const d = new Date(ms);
  return new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();
};

/** Lines, with a date before the first line of each day other than today's first. */
export function dayRows(lines: readonly LogLine[], now: number): LogRow[] {
  const rows: LogRow[] = [];
  const today = startOfDay(now);
  let current: number | null = null;
  for (const line of lines) {
    const day = startOfDay(lineLast(line).time_ms);
    if (day !== current) {
      // Today needs no heading unless an earlier day came before it.
      if (current !== null || day !== today) rows.push({ kind: 'day', day });
      current = day;
    }
    rows.push({ kind: 'line', line });
  }
  return rows;
}

/** `今天`, `12月10日 星期三`, `2025年12月10日 星期三`. */
export function dayTitle(day: number, now: number): string {
  const d = new Date(day);
  const n = new Date(now);
  if (startOfDay(day) === startOfDay(now)) return tr('今天', 'Today', 'Сегодня');
  if (locale === 'zh-CN') {
    const date = d.toLocaleDateString(locale, {
      month: 'long',
      day: 'numeric',
      year: d.getFullYear() !== n.getFullYear() ? 'numeric' : undefined,
    });
    return date + ' ' + d.toLocaleDateString(locale, { weekday: 'long' });
  }
  return d.toLocaleDateString(locale, {
    weekday: 'long',
    month: 'short',
    day: 'numeric',
    year: d.getFullYear() !== n.getFullYear() ? 'numeric' : undefined,
  });
}

/** What 拷贝 puts on the clipboard: the kernel's lines, then the fields. */
export function copyText(line: LogLine): string {
  return [
    line.entries.map(rawLine).join('\n'),
    ...detailFields(line).map((x) => tr('$1：$2', '$1: $2', '$1: $2', x.label, x.value)),
  ].join('\n');
}

/** An opened line's fields: the event's, then its kind. */
export const detailFields = (line: LogLine): Field[] => [
  ...line.event.fields,
  { label: tr('类别', 'Category', 'Категория'), value: KINDS[line.event.kind].title },
];
