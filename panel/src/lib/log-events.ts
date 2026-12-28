// Kernel log lines in Chinese: each line is read from the event it carries (`LogEntry.event`,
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
  config: { title: '配置', icon: 'config' },
  node: { title: '节点和选择组', icon: 'nodes' },
  ruleSet: { title: text.objectKind.rule_set ?? '', icon: 'rules' },
  tailscale: { title: 'Tailscale', icon: 'tailnet' },
  dns: { title: 'DNS', icon: 'dns' },
  system: { title: '系统和服务', icon: 'device' },
  other: { title: '其他', icon: 'logs' },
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
  refused: '被拒绝',
  timeout: word('io_kind.timed out'),
  dns: bare('latency.resolve'),
  rejected: '被拦截',
  dropped: '被丢弃',
  certificate: '证书出错',
  auth: bare('outbound.auth'),
  protocol: bare('outbound.protocol'),
  unsupported: bare('import.unsupported'),
  cancelled: '被取消',
  io: '出错',
};
export const LEVELS: { readonly [L in LogLevel]: string } = {
  error: '错误',
  warn: '警告',
  info: '信息',
  debug: '调试',
  trace: '跟踪',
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
  if (actor.startsWith('rivulet ') || actor === 'SIGHUP') return '命令行';
  if (actor === 'startup') return '启动';
  if (actor === 'expiry') return '到期';
  if (actor.startsWith('rollback to ')) return '回滚';
  return actor;
}

/**
 * Who made a change: `面板` when an account logged in over HTTP made it (the account then
 * shows as its own field), else the actor as `who` reads it.
 */
export function source(actor: string | null | undefined, account: string | null | undefined): string | null {
  return account ? '面板' : who(actor);
}

/** Where a configuration generation came from: its history source, else who applied it. */
export function origin(c: ConfigChange): string | null {
  switch (c.source) {
    case 'startup':
    case 'startup_changed':
      return '启动';
    case 'managed_update':
      return text.objectKind.subscription ?? null;
    case 'conversion':
      return '导入';
    case 'device':
      return '本机设置';
    case 'write':
      return source(c.actor, c.account) ?? '写入文件';
    case 'profile_switch':
      return '切换配置';
    case 'rollback':
      return '回滚';
    case 'takeover':
      return '改成自定义';
    case 'hand_back':
      return '改回跟随机场';
    case 'follow_update':
      return '跟随更新';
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
  observation: '路径不通',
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
        f(['来源', flow.source], ['入站', flow.inbound], ['连接', `#${flow.id}`]),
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
          ['错误', end.error ? reason(end.code, end.params, end.error) : null],
        ),
      );
    }
    case 'flow_rejected': {
      const r = event.data;
      return ev(
        'node',
        say(E.flow_rejected, { destination: r.destination }),
        f(['来源', r.source], ['入站', r.inbound], ['原因', reason(r.code, r.params, rejectCause(r.cause))]),
      );
    }
    case 'config_applied': {
      const c = event.data;
      const from = origin(c);
      return ev(
        'config',
        [...say(E.config_applied, {}), ...(from ? [` · ${from}`] : [])],
        f(['发起', source(c.actor, c.account)], ['账户', c.account]),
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
      return ev('node', say(E.component_error, { name: out(e.name), error: why }), f(['目标', e.target]));
    }
    case 'component_rebuilt': {
      const r = event.data;
      const why = f(['原因', reason(r.code, r.params, r.reason)]);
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
        ...(s.replaced ? [` · ${s.replaced} 已不在`] : []),
      ]);
    }
    case 'group_switched': {
      const s = event.data;
      if (s.network === 'udp' && !s.member && s.code) return ev('node', [reason(s.code, s.params, s.group)]);
      const args = {
        group: out(s.group),
        previous: s.previous ? out(s.previous) : null,
        member: s.member ? out(s.member) : '无',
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
          f(['原因', reason(r.error.code, r.error.params, r.error.message)], ['网址', r.url]),
        );
      const ms = r.unified_ms ?? r.cold_ms;
      return ev(
        'node',
        ms !== null && ms !== undefined
          ? say(E.latency_tested, { outbound: out(r.outbound), latency: `${ms} ms` })
          : [out(r.outbound), ' 测速完成'],
        f(
          ['新连接', r.cold_ms !== null && r.cold_ms !== undefined ? `${r.cold_ms} ms` : null],
          ['网址', r.url],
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
        f(['原因', reason(r.code, r.params, r.error)]),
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
        f(['原因', reason(r.code, r.params, r.error)]),
      );
    }
    case 'managed_failed': {
      const r = event.data;
      return ev('config', say(E.managed_failed, {}), f(['原因', reason(r.code, r.params, r.error)]));
    }
    case 'managed_pending': {
      const p = event.data;
      return ev('config', say(E.managed_pending, {}), f(['原因', reason(p.code, p.params, p.reason)]));
    }
    case 'mode_changed': {
      const m = event.data;
      return ev(
        'config',
        [
          ...say(E.mode_changed, { previous: word(`mode.${m.previous}`), mode: word(`mode.${m.mode}`) }),
          ...by(m.actor, m.account),
        ],
        f(['账户', m.account]),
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
      return ev('system', parts, f(['原因', s.reason ? reason(s.code, s.params, s.reason) : null]));
    }
    case 'overlay_added': {
      const o = event.data;
      return ev(
        'config',
        [...temporary('overlay_added', o), ...by(o.actor, o.account)],
        f(['账户', o.account]),
      );
    }
    case 'overlay_removed': {
      const o = event.data;
      return ev(
        'config',
        [...temporary('overlay_removed', o), ...by(o.actor, o.account)],
        f(['账户', o.account]),
      );
    }
    case 'overlay_expired':
      return ev('config', temporary('overlay_expired', event.data));
    case 'overlay_invalidated': {
      const i = event.data;
      return ev(
        'config',
        temporary('overlay_invalidated', i.overlay),
        f(['原因', reason(i.code, i.params, i.reason)]),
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
        f(['此前短睡', event.data.short_sleeps ? `${event.data.short_sleeps} 次` : null]),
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
        f(['错误', s.error ? reason(s.code, s.params, s.error) : null]),
      );
    }
    case 'taildrop_received': {
      const r = event.data;
      return ev(
        'tailscale',
        say(E.taildrop_received, { from: peer(r.from), filename: r.filename }),
        f(['大小', size(r.size)]),
      );
    }
    case 'taildrop_sending': {
      const s = event.data;
      const key = s.state === 'sending' ? 'taildrop_sending' : `taildrop_sending/${s.state}`;
      return ev(
        'tailscale',
        say(E[key] ?? E.taildrop_sending, { target: peer(s.target), filename: s.filename }),
        f(['大小', size(s.size)], ['原因', s.error ? reason(s.code, s.params, s.error) : null]),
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
      : f(['路径', o.path.kind === 'node' ? o.path.tag : word('mode.direct')]),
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
    ...f(['级别', text.level[item.conclusion_level]]),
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
    [conclusionWord('slower'), slower.join('、')],
    ['失败', failing.join('、')],
    ['依据', `${finding.evidence.length} 组`],
  );
  if (ended) {
    const end =
      finding.ended === 'recovered'
        ? (text.conclusionEnd.recovered ?? '')
        : finding.ended === 'no_samples'
          ? '样本不足，停止判断'
          : finding.ended === 'superseded'
            ? (text.conclusionEnd.superseded ?? '')
            : '判断结束，原因未知';
    return ev(kind, line(E.insight_finding_ended, { end: about + end }), fields);
  }
  const states = finding.states.map((s) => word(`insight_state.${s}`)).join('、');
  return ev(kind, line(E.insight_finding_started, { states: about + states }), fields);
}

// --- problems: the kernel's warnings, each from its fields

/** A file in the state directory, in the table's words. */
export const storeWord = (store: StateStore): string => word(`state_store.${store}`);

/** `FakeIP 映射`, `订阅 机场 的重试时间`; a store this panel does not know reads as itself. */
export function storeName(p: StateProblem): string {
  if (p.store === 'subscription_retry' && p.name) return `订阅 ${p.name} 的重试时间`;
  if (p.store === 'rule_set_retry' && p.name) return `规则集 ${p.name} 的重试时间`;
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
  const error = f(['错误', p.error]);
  switch (p.problem) {
    case 'unreadable':
      return p.entry !== null && p.entry !== undefined
        ? ev('system', [`临时修改 ${p.entry} 读不了，已忽略`], error)
        : ev('system', [`${store}读不了，已忽略`], error);
    case 'unsupported_version':
      return p.version !== null && p.version !== undefined
        ? ev('system', [`${store}是第 ${p.version} 版格式，已忽略`])
        : ev('system', [`${store}读不了，已忽略`]);
    case 'save_failed':
      return ev('system', [`${store}没能保存`], error);
    default:
      // A problem a newer kernel added: the store and the raw value, without fields.
      return ev('system', [`${storeName(p)}：${raw(p.problem)}`]);
  }
}

function configProblem(p: ConfigProblem): LogEvent {
  const config = (text: string, fields: Field[] = []) => ev('config', [text], fields);
  switch (p.kind) {
    case 'files_not_reloaded':
      return config('本地文件没能重新读取，沿用上一版', f(['错误', p.error]));
    case 'expiry_failed':
      return config('到期的临时修改没能移除，稍后重试', f(['错误', p.error]));
    case 'profile_fallback': {
      const fields = f(['错误', p.error], ['删除失败', p.remove_error]);
      switch (p.cause) {
        case 'unreadable':
          return config('保存的配置选择读不了，改用默认配置', fields);
        case 'invalid_name':
          return config('保存的配置名无效，改用默认配置', fields);
        case 'missing':
          return config(`配置${p.profile ? ` ${p.profile} ` : ''}已不在，改用默认配置`, fields);
        default:
          return config(`${raw(p.cause)}，改用默认配置`, fields);
      }
    }
    case 'conversion_skipped':
      return config(`配置 ${p.profile} 不是有效的 JSONC，转换时跳过`);
    case 'device_differs':
      return config(`配置 ${p.profile} 的本机设置和 ${p.selected} 不同，没有保留`);
    case 'service_device_kept':
      return config(`沿用服务的本机设置，配置 ${p.profile} 里的没有保留`);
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
        [`${WORDS.ruleSet} `, ruleSet(p.name), ` 跳过 ${total} 条`],
        f(
          ['识别', `${p.recognized} 条`],
          ['跳过', skipped.map(([what, count]) => `${what} ${count}`).join('、')],
          ['忽略 no-resolve', p.no_resolve ? `${p.no_resolve}` : null],
        ),
      );
    }
    case 'nodes_skipped':
      return ev(
        'node',
        [`订阅 ${p.name} 跳过 ${p.count} 个节点 · ${skipReason(p.cause)}`],
        f(['例子', p.example]),
      );
    case 'cache_unusable': {
      const fields = f(['原因', reasonOf(p.reason, p.reason?.code ?? '')], ['错误', p.error]);
      switch (p.resource) {
        case 'rule_set':
          return ev(
            'ruleSet',
            [`${WORDS.ruleSet} `, ruleSet(p.name ?? ''), ' 缓存不能用，重新完整下载'],
            fields,
          );
        case 'service_catalog':
          return ev('system', ['服务目录缓存不能用，重新下载'], fields);
        default:
          return ev('system', [`${spaced(raw(p.resource))}缓存不能用，重新下载`], fields);
      }
    }
    case 'cache_restored':
      return ev(
        'ruleSet',
        [`${WORDS.ruleSet} `, ruleSet(p.name), ' 已重新完整下载'],
        f(['原因', reasonOf(p.reason, p.reason?.code ?? '')]),
      );
    case 'service_catalog_failed':
      return ev('system', ['服务目录更新失败，稍后重试'], f(['原因', reasonOf(p.reason, p.error)]));
    case 'service_catalog_url':
      return ev('system', ['服务目录地址无效'], f(['地址', p.url], ['错误', p.error]));
    default:
      return unknownKind('system', p);
  }
}

function routingProblem(p: RoutingProblem): LogEvent {
  switch (p.kind) {
    case 'flow_limit':
      return ev('system', [`连接数到了上限 ${p.limit}，拒绝新连接`]);
    case 'resolve_failed':
      return ev('dns', [`分流时解析 ${p.name} 失败`], f(['原因', reasonOf(p.reason, errorWord(p.category))]));
    case 'udp_unsupported':
      return ev('node', [out(p.outbound), ` 不支持 UDP，丢弃发往 ${p.destination} 的数据包`]);
    case 'udp_failed':
      return ev(
        'node',
        [`UDP 发不出去，丢弃发往 ${p.destination} 的数据包`],
        f(['原因', errorWord(p.category)]),
      );
    case 'direct_retry':
      return ev(
        'system',
        [`${p.request} 失败，直连再试一次`],
        f(['原因', reasonText(p.cause, null, p.cause)]),
      );
    case 'dns_self_answer':
      return ev('dns', [`当前网络 DNS 答了隧道地址 ${p.address}，已拒绝`]);
    default:
      return unknownKind('system', p);
  }
}

function systemProblem(p: SystemProblem): LogEvent {
  const system = (text: string, fields: Field[] = []) => ev('system', [text], fields);
  switch (p.kind) {
    case 'leftover_reverted':
      return system('已撤销上次遗留的系统改动', f(['改动', p.change]));
    case 'leftover_failed':
      return system('上次遗留的系统改动没能撤销', f(['改动', p.change], ['错误', p.error]));
    case 'pf_reference_kept':
      return system('pf 的启用引用可能留到重启');
    case 'system_proxy_failed':
      return system('没能设置系统代理', f(['错误', p.error]));
    case 'system_proxy_restore_failed':
      return system('没能恢复系统代理', f(['错误', p.error]));
    case 'bypass_routes_failed':
      return system('没能设置绕开 TUN 的路由', f(['错误', p.error]));
    case 'block_when_down_failed':
      return system('没能设置崩溃时断网', f(['错误', p.error]));
    case 'redemption_routes_failed':
      return system('FakeIP 退场路由没能更新', f(['错误', p.error]));
    case 'batch_io_disabled': {
      const what = p.socket === 'tun' ? p.interface || 'TUN' : p.socket === 'quic' ? 'QUIC' : raw(p.socket);
      return system(`${what} 改为逐包收发`, f(['调用', p.operation], ['错误', p.error]));
    }
    case 'routing_loop':
      return system(
        `自己的连接绕回 TUN 入站 ${p.inbound}，已丢弃`,
        f(['协议', p.network.toUpperCase()], ['来源', p.source], ['目标', p.destination]),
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
        p.kept ? '控制接口的 HTTP 端口没能更改，沿用原端口' : '控制接口的 HTTP 端口没能启动',
        f(['错误', p.error]),
      );
    case 'unix_user_unknown':
      return system(`本机用户 ${p.user} 不存在，不能用控制接口`, f(['错误', p.error]));
    case 'certificate_kept':
      return system(`HTTP 端口 ${p.listen} 的证书读不了，沿用当前证书`, f(['错误', p.error]));
    case 'plaintext':
      return system(`HTTP 端口 ${p.listen} 对外开放，没有 TLS`);
    default:
      return unknownKind('system', p);
  }
}

/** `192.168.1.2、全局 IPv6`, or `无`. */
function addresses(list: string[] | undefined, globalIpv6: boolean | undefined): string {
  const items = [...(list ?? []), ...(globalIpv6 ? ['全局 IPv6'] : [])];
  return items.length ? items.join('、') : '无';
}

function routesChanged(r: RoutesChange): LogEvent {
  const closed: [string, string | null] = ['关闭连接', r.closed ? `${r.closed} 条` : null];
  switch (r.change) {
    case 'interface': {
      const previous = r.previous?.name;
      const current = r.current?.name;
      const said = !current
        ? `默认网卡${previous ? ` ${previous} ` : ''}断开`
        : previous === current
          ? text.fill(E['routes_changed/gateway'] ?? '', { interface: current })
          : previous
            ? `默认网卡从 ${previous} 换成 ${current}`
            : `默认网卡换成 ${current}`;
      return ev('system', [said], f(['网关', r.current?.gateway], closed));
    }
    case 'address':
      return ev(
        'system',
        [r.current ? `${r.current.name} 的地址变了` : '默认网卡的地址变了'],
        f(
          ['之前', addresses(r.previous_addresses, r.previous_global_ipv6)],
          ['现在', addresses(r.addresses, r.global_ipv6)],
          closed,
        ),
      );
    case 'reported':
      return ev('system', ['系统报告网络变化']);
    default:
      return ev('system', [`Rivulet：${raw(r.change)}`]);
  }
}

/** A value a newer kernel added, which the type check says cannot happen: as it is. */
const raw = (value: never): string => String(value as unknown);

/** A kind a newer kernel added: its name, as the macOS App shows it. */
function unknownKind(kind: LogKind, value: never): LogEvent {
  return ev(kind, [`Rivulet：${(value as { kind?: string }).kind ?? ''}`]);
}

function lifecycle(step: Lifecycle): LogEvent {
  const system = (text: string, fields: Field[] = []) => ev('system', [text], fields);
  switch (step.kind) {
    case 'started':
      return system(
        `Rivulet ${step.build} 启动`,
        f(['配置文件', step.config], ['控制接口', step.control_socket]),
      );
    case 'stopping':
      return system(`收到 ${step.signal}，正在停止`);
    case 'stopped':
      return system('已停止');
    case 'draining':
      return system(`等 ${step.open} 条连接结束`, f(['最多等', `${step.timeout_s} 秒`]));
    case 'closing_flows': {
      const why =
        step.cause === 'timeout'
          ? '等待超时'
          : step.cause === 'handover_timeout'
            ? '交接等待超时'
            : step.signal
              ? `收到 ${step.signal}`
              : '收到信号';
      return system(`${why}，关掉剩下的 ${step.open} 条连接`);
    }
    case 'took_over':
      return system('接手完成，开始接受连接');
    case 'handed_over':
      return system('交接完成，连接都已结束');
    case 'reload_ignored':
      return system('已交接给新进程，忽略重新读取');
    case 'reloading':
      return ev('config', ['重新读取配置'], f(['配置文件', step.config]));
    case 'reloaded':
      return ev('config', ['重新读取配置']);
    case 'reload_failed': {
      const why =
        step.cause === 'read' ? bare('resource.read') : step.cause === 'invalid' ? '配置有错' : '应用失败';
      const keep = step.keeping != null ? '，沿用原配置' : '';
      return ev(
        'config',
        [`重新读取配置失败：${why}${keep}`],
        f(['配置文件', step.config], ['错误', step.error]),
      );
    }
    case 'upgrade_starting':
      return system('开始升级', f(['新程序', step.binary]));
    case 'upgrade_spawned':
      return system('新进程已启动', f(['进程', `${step.pid}`]));
    case 'upgrade_took_over':
      return system(
        `升级完成 · ${step.build}`,
        f(
          ['用时', `${step.elapsed_ms} ms`],
          ['待结束连接', `${step.draining}`],
          ['其中 TUN', `${step.tun}`],
          ['最多等', `${step.drain_timeout_s} 秒`],
        ),
      );
    case 'upgrade_failed':
      return system('升级失败，本进程继续运行', f(['错误', step.error]));
    case 'control_stopped':
      return system(step.error ? '控制接口出错，停止运行' : '控制接口已停止', f(['错误', step.error]));
    case 'log_level_changed':
      return system(`日志级别从${LEVELS[step.from]}换成${LEVELS[step.to]}`);
    case 'no_sleep_notification':
      return system('收不到睡眠通知，改看时钟', f(['原因', step.reason]));
    case 'network_watch_limited':
      return system('没有 TUN 入站时察觉不到网络变化', f(['原因', step.error]));
    case 'handover_tun_missing':
      return system(`交接来的 TUN 入站 ${step.inbound} 已不在配置里`);
    case 'handover_unconfirmed':
      return system('没能通知旧进程接手完成', f(['错误', step.error]));
    case 'upgrade_resumed':
      return system('升级没有完成，本进程继续运行');
    case 'update_restarting':
      return system('新内核不能原地交接，改为重启', f(['原因', step.error]));
    default:
      return unknownStep(step);
  }
}

/** A step a newer kernel added: its name, as the macOS App shows it. */
function unknownStep(step: never): LogEvent {
  return ev('system', [`Rivulet：${(step as { kind?: string }).kind ?? ''}`]);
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

const WEEKDAYS = ['星期日', '星期一', '星期二', '星期三', '星期四', '星期五', '星期六'];

/** `今天`, `12月10日 星期三`, `2025年12月10日 星期三`. */
export function dayTitle(day: number, now: number): string {
  const d = new Date(day);
  const n = new Date(now);
  if (startOfDay(day) === startOfDay(now)) return '今天';
  const md = `${d.getMonth() + 1}月${d.getDate()}日 ${WEEKDAYS[d.getDay()]}`;
  return d.getFullYear() === n.getFullYear() ? md : `${d.getFullYear()}年${md}`;
}

/** What 拷贝 puts on the clipboard: the kernel's lines, then the fields. */
export function copyText(line: LogLine): string {
  return [
    line.entries.map(rawLine).join('\n'),
    ...detailFields(line).map((x) => `${x.label}：${x.value}`),
  ].join('\n');
}

/** An opened line's fields: the event's, then its kind. */
export const detailFields = (line: LogLine): Field[] => [
  ...line.event.fields,
  { label: '类别', value: KINDS[line.event.kind].title },
];
