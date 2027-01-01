import { tr } from '../locale';
// One connection as the insight shows it: what the kernel said of it, and the names of who
// opened it, where it went and how it left. A row is replaced when something of it changes,
// never written to, so that a list only touches the rows that differ.
import type { Role } from '../catalog';
import { ruleFromSummary } from '../explain';
import { splitHostPort } from '../format';
import { reasonText } from '../reasons';
import * as text from '../text.gen';
import { bare, WORDS } from '../words';
import type {
  Flow,
  FlowEnd,
  FlowEndInfo,
  FlowOrigin,
  FlowRefusal,
  FlowRejection,
  FlowTarget,
  FlowTraffic,
  SiteKey,
} from '../api/schema.gen';

export type Axis = 'source' | 'site' | 'exit' | 'host' | 'rule' | 'group' | 'inlet';

/** An app, a site, an outbound… by its identity, with the name it shows. */
export interface Point {
  readonly axis: Axis;
  /** An app's is its kind and its key, `app/com.example.app`: two can share a key. */
  readonly key: string;
  readonly title: string;
}

/** The way out of what was refused. No outbound can be called this. */
export const REFUSED = '\0';

export const pointId = (p: Pick<Point, 'axis' | 'key'>): string => `${p.axis}\0${p.key}`;
export const samePoint = (a: Point, b: Point): boolean => a.axis === b.axis && a.key === b.key;

/** How a connection stands; `ended` for one that ended well. */
export type Status = 'active' | 'ended' | 'failed' | 'rejected';

/** One of the tries of a row that stands for several. */
export interface Try {
  readonly id: number;
  readonly at: number;
  /** The app's own; the same again is the same packet sent again. */
  readonly port: string;
}

export interface Row {
  /** Tells rows apart; a refused session can come several times under one number. */
  readonly key: string;
  readonly id: number;
  readonly kind: 'active' | 'ended' | 'rejected';
  readonly status: Status;
  readonly flow: Flow;
  readonly started: number;
  readonly ended: number | null;
  /** Bytes per second now. */
  readonly down: number;
  readonly up: number;
  readonly downloaded: number;
  readonly uploaded: number;
  readonly host: string;
  readonly port: string | null;
  readonly source: Point;
  readonly site: Point;
  readonly exit: Point;
  readonly rule: Point;
  readonly inlet: Point;
  readonly to: Point;
  readonly groups: readonly Point[];
  /** Goes out without a node. */
  readonly direct: boolean;
  /**
   * Refused at once for the app to go on over TCP, as QUIC does not get through that way. The
   * app loses nothing, so it is no refusal to the reader.
   */
  readonly fellBack: boolean;
  /** Its tries, when it stands for several of them (`joined`). */
  readonly tries?: readonly Try[];
  /** What went wrong, in a word or two; null when nothing did, or only its own app gave up. */
  readonly failure: string | null;
  /** Everything a search looks in, in lower case. */
  readonly search: string;
}

/** What the names depend on besides the connection itself. */
export interface Naming {
  role(outbound: string): Role | undefined;
  /** An outbound by the name the user knows it by. */
  outbound(name: string): string;
}

const word = (key: string): string => text.word[key] ?? key;
const kindWord = (key: string): string => text.objectKind[key] ?? key;

const PURPOSES: Record<string, string> = {
  endpoints: tr('网络端点', 'Network endpoint', 'Сетевая точка'),
  icons: tr('网站图标', 'Site icon', 'Значок сайта'),
  subscriptions: WORDS.subscription,
  rule_sets: WORDS.ruleSet,
  diagnostics: tr('测速和诊断', 'Latency tests and diagnostics', 'Проверки и диагностика'),
  dns: 'DNS',
  nodes: tr('节点连接', 'Node connection', 'Подключение к узлу'),
  other: tr('其他', 'Other', 'Другое'),
};

/** An origin in words: an app, a process, a device's address, what the kernel was doing. */
export function originName(o: Pick<FlowOrigin, 'kind' | 'key' | 'name'>): string {
  switch (o.kind) {
    case 'app':
      return o.name || o.key;
    case 'system':
      return o.key === 'unknown' ? tr('未知进程', 'Unknown process', 'Неизвестный процесс') : o.key;
    case 'local':
      return kindWord('device');
    case 'rivulet':
      return `Rivulet · ${PURPOSES[o.key] ?? o.key}`;
    default:
      return o.key;
  }
}

/** What the kernel calls the source of connections whose app it could not tell. */
export const UNKNOWN_PROCESS = 'system/unknown';

export const sourcePoint = (o: Pick<FlowOrigin, 'kind' | 'key' | 'name'>): Point => ({
  axis: 'source',
  key: `${o.kind}/${o.key}`,
  title: originName(o),
});

export const sitePoint = (site: SiteKey): Point => ({
  axis: 'site',
  key: site.key,
  title: site.name || site.key,
});

function targetPoint(t: FlowTarget): Point {
  const title =
    t.kind === 'domain'
      ? t.site?.name || t.site?.key || t.key
      : t.kind === 'peer'
        ? t.name || t.key
        : t.kind === 'lan'
          ? word('link_path.lan')
          : t.key;
  return {
    axis: 'site',
    key: t.site?.key ?? t.key,
    title: title || tr('目标未知', 'Unknown destination', 'Неизвестная цель'),
  };
}

const originOf = (f: Flow): FlowOrigin =>
  f.origin ?? (f.process ? { kind: 'system', key: f.process } : { kind: 'system', key: 'unknown' });

const targetOf = (f: Flow, host: string): FlowTarget =>
  f.target ?? {
    kind: f.domain ? 'domain' : 'address',
    key: f.registrable_domain ?? host,
    site: f.registrable_domain ? { key: f.registrable_domain } : null,
  };

const str = (v: unknown): string | undefined => (typeof v === 'string' ? v : undefined);

/** An I/O error's kind, or an error naming it, in a word. */
function ioFailure(kind: string | undefined): string | null {
  const k = kind?.toLowerCase();
  if (!k) return null;
  if (k.includes('timed out') || k.includes('timeout')) return word('io_kind.timed out');
  if (k.includes('reset')) return tr('被重置', 'Reset', 'Сброс');
  if (k.includes('refused')) return tr('被拒', 'Refused', 'Отказ');
  if (k.includes('unreachable')) return word('io_kind.host unreachable');
  if (k.includes('broken pipe') || k.includes('aborted') || k.includes('end of file'))
    return tr('中断', 'Interrupted', 'Обрыв');
  return null;
}

/**
 * A failed connection's failure in a word or two; null when it did not fail. Only the far
 * side's failures count: an app resetting its own connection is the app's business.
 */
export function failureOf(end: Pick<FlowEndInfo, 'reason' | 'error' | 'code' | 'params'>): string | null {
  const p = end.params ?? {};
  switch (end.code) {
    case 'outbound.timeout':
      return word('io_kind.timed out');
    case 'tailscale.peer_offline':
      return tr('对方离线', 'Peer offline', 'Пир не в сети');
    case 'outbound.connect_refused':
    case 'outbound.rejected':
    case 'outbound.dropped':
      return tr('被拒', 'Refused', 'Отказ');
    case 'outbound.dns_failed':
      return bare('latency.resolve');
    case 'outbound.certificate':
    case 'outbound.auth':
    case 'outbound.protocol':
      return bare(end.code);
    case 'outbound.unsupported':
      return bare('import.unsupported');
    case 'outbound.io':
    case 'outbound.failed':
    case 'flow.failed':
      return ioFailure(str(p.io_kind)) ?? tr('失败', 'Failed', 'Сбой');
    case 'flow.relay_failed':
      return p.peer === 'app' ? null : (ioFailure(str(p.io_kind)) ?? tr('中断', 'Interrupted', 'Обрыв'));
    case undefined: {
      if (end.reason !== 'error') return null;
      const e = (end.error ?? '').toLowerCase();
      return e.startsWith('app ') ? null : (ioFailure(e) ?? tr('失败', 'Failed', 'Сбой'));
    }
    default:
      return null;
  }
}

/** The rule that refused a connection, as the others are named; `—` when no rule did. */
function refusingRule(r: FlowRefusal): string {
  const p = r.params ?? {};
  if (r.code === 'route.rule_rejected') {
    if (typeof p.rule_name === 'string') return p.rule_name;
    return typeof p.rule === 'number'
      ? tr('规则 $1', 'Rule $1', 'Правило $1', p.rule + 1)
      : tr('默认', 'Default', 'По умолчанию');
  }
  if (r.code === 'route.flow_limit' || r.code === 'route.no_route' || r.code === 'route.quic_unreachable')
    return '—';
  return ruleFromSummary(r.reason);
}

function build(
  key: string,
  flow: Flow,
  kind: Row['kind'],
  naming: Naming,
): Omit<Row, 'down' | 'up' | 'downloaded' | 'uploaded'> {
  const address = splitHostPort(flow.destination);
  const host = flow.domain || address.host;
  const failure = kind === 'ended' && flow.end ? failureOf(flow.end) : null;
  // A name the DNS server blocks was refused: nothing failed.
  const blocked = kind === 'ended' && flow.end?.code === 'dns.blocked';
  const fellBack = kind === 'rejected' && flow.rejection?.code === 'route.quic_unreachable';
  const status: Status = blocked
    ? 'rejected'
    : fellBack
      ? 'ended'
      : kind === 'ended'
        ? flow.timing?.failed_stage || failure
          ? 'failed'
          : 'ended'
        : kind;
  const outbound = flow.route.outbound;
  const role = naming.role(outbound);
  const refused = (kind === 'rejected' && !(fellBack && outbound)) || role === 'block';
  const rule =
    kind === 'rejected' && flow.rejection ? refusingRule(flow.rejection) : ruleFromSummary(flow.route.reason);
  const source = sourcePoint(originOf(flow));
  const site = targetPoint(targetOf(flow, host));
  const exit: Point = refused
    ? {
        axis: 'exit',
        key: kind === 'rejected' ? REFUSED : outbound,
        title: tr('拦截', 'Block', 'Блокировать'),
      }
    : {
        axis: 'exit',
        key: outbound,
        title: outbound ? naming.outbound(outbound) : tr('未路由', 'No route', 'Нет маршрута'),
      };
  const groups = (flow.route.selectors ?? []).map((s): Point => ({
    axis: 'group',
    key: s.group,
    title: s.group,
  }));
  const inlet: Point = {
    axis: 'inlet',
    key: flow.inbound,
    title: flow.inbound || tr('入口未知', 'Unknown inbound', 'Вход неизвестен'),
  };
  return {
    key,
    id: flow.id,
    kind,
    status,
    flow,
    started: flow.started_ms ?? flow.ended_ms ?? 0,
    ended: kind === 'active' ? null : (flow.ended_ms ?? null),
    host,
    port: address.port,
    source,
    site,
    exit,
    // A rule's number is of one configuration: the same number in another is another rule.
    rule: {
      axis: 'rule',
      key: `${flow.generation}/${rule}`,
      title: rule || tr('规则未知', 'Unknown rule', 'Правило неизвестно'),
    },
    inlet,
    to: {
      axis: 'host',
      key: host.toLowerCase(),
      title: host || tr('目标未知', 'Unknown destination', 'Неизвестная цель'),
    },
    groups,
    direct: role === 'direct',
    fellBack,
    failure,
    search: [source, site, exit, inlet, ...groups]
      .map((p) => p.title)
      .concat(rule, host, flow.destination, flow.process ?? '', flow.source, String(flow.id))
      .join('\n')
      .toLowerCase(),
  };
}

export function rowOf(flow: Flow, key: string, naming: Naming): Row {
  // By the state: `ended_ms` alone says nothing, since refused ones carry it too.
  const kind = flow.state === 'rejected' ? 'rejected' : flow.state === 'closed' ? 'ended' : 'active';
  return {
    ...build(key, flow, kind, naming),
    down: kind === 'active' ? (flow.download_rate ?? 0) : 0,
    up: kind === 'active' ? (flow.upload_rate ?? 0) : 0,
    downloaded: flow.downloaded_bytes ?? 0,
    uploaded: flow.uploaded_bytes ?? 0,
  };
}

/** The same row under other names, after the configuration changed. */
export const renamed = (row: Row, naming: Naming): Row => ({
  ...row,
  ...build(row.key, row.flow, row.kind, naming),
});

/** A row after a second: what it moved, and what its first data told of it. */
export function moved(row: Row, t: FlowTraffic, naming: Naming): Row {
  const f = row.flow;
  const next = {
    ...row,
    down: t.download_rate,
    up: t.upload_rate,
    downloaded: t.downloaded_bytes,
    uploaded: t.uploaded_bytes,
  };
  const told =
    (t.domain && t.domain !== f.domain) ||
    (t.process && t.process !== f.process) ||
    (t.sniff && t.sniff.protocol !== f.sniff?.protocol) ||
    (t.target && (t.target.key !== f.target?.key || t.target.site?.name !== f.target?.site?.name)) ||
    (t.origin && (t.origin.key !== f.origin?.key || t.origin.name !== f.origin?.name)) ||
    (t.timing && t.timing.first_download_ms !== f.timing?.first_download_ms) ||
    f.state === 'connecting';
  if (!told) return next;
  const flow: Flow = {
    ...f,
    state: f.state === 'connecting' ? 'established' : f.state,
    domain: t.domain ?? f.domain,
    domain_source: t.domain_source ?? f.domain_source,
    registrable_domain: t.registrable_domain ?? f.registrable_domain,
    service: t.service ?? f.service,
    process: t.process ?? f.process,
    sniff: t.sniff ?? f.sniff,
    origin: t.origin ?? f.origin,
    target: t.target ?? f.target,
    timing: t.timing ?? f.timing,
  };
  return { ...next, ...build(row.key, flow, 'active', naming) };
}

export const still = (row: Row): Row => ({ ...row, down: 0, up: 0 });

/** The row an open connection becomes when it ends. */
export function endedRow(row: Row, end: FlowEnd, at: number, naming: Naming): Row {
  const f = row.flow;
  return rowOf(
    {
      ...f,
      state: 'closed',
      ended_ms: at,
      end: { reason: end.reason, error: end.error, code: end.code, params: end.params },
      route: end.route.outbound ? end.route : f.route,
      downloaded_bytes: end.downloaded_bytes,
      uploaded_bytes: end.uploaded_bytes,
      app: end.app ?? f.app,
      domain: end.domain ?? f.domain,
      domain_source: end.domain_source ?? f.domain_source,
      registrable_domain: end.registrable_domain ?? f.registrable_domain,
      service: end.service ?? f.service,
      sniff: end.sniff ?? f.sniff,
      process: end.process ?? f.process,
      network_id: end.network_id ?? f.network_id,
      origin: end.origin ?? f.origin,
      target: end.target ?? f.target,
      timing: end.timing ?? f.timing,
      transfer: end.transfer ?? f.transfer,
      detail: end.detail ?? f.detail,
    },
    row.key,
    naming,
  );
}

/** A refusal as the kernel lists it afterwards. */
export function refusedFlow(r: FlowRejection, at: number, generation: number, network: string | null): Flow {
  return {
    ...r,
    generation,
    // The event does not say which network it was; it was the one in use.
    network_id: network,
    state: 'rejected',
    started_ms: at,
    ended_ms: at,
    route: { outbound: '', reason: r.reason },
    rejection: { cause: r.cause, code: r.code, method: r.method, params: r.params, reason: r.reason },
  };
}

// --- in words

/** The transport, or what was read from the first data. A port alone tells nothing. */
export const protocolOf = (row: Row): string => (row.flow.sniff?.protocol ?? row.flow.network).toUpperCase();

/** `TCP · TLS`. */
export const transportOf = (row: Row): string =>
  [row.flow.network.toUpperCase(), row.flow.sniff?.protocol?.toUpperCase()].filter(Boolean).join(' · ');

/** `example.com:443`: the name when one is known, the port as it was asked for. */
export function addressOf(row: Row): string {
  if (!row.port) return row.host;
  return row.host.includes(':') ? `[${row.host}]:${row.port}` : `${row.host}:${row.port}`;
}

const REFUSALS: Record<FlowRefusal['cause'], string> = {
  rule: bare('route.rule_rejected'),
  flow_limit: bare('route.flow_limit'),
  block: bare('latency.blocked'),
  unsupported: tr('出站带不了', 'Unsupported outbound', 'Не поддерживается выходом'),
  observation: tr('路径不通', 'Path unreachable', 'Путь недоступен'),
};

const ENDINGS: Record<FlowEndInfo['reason'], string> = {
  completed: bare('flow.completed'),
  error: tr('出错', 'Error', 'Ошибка'),
  idle_timeout: bare('flow.idle_timeout'),
  closed: bare('flow.closed'),
  reload: bare('flow.reload'),
  selector_changed: bare('flow.selector_changed'),
  shutdown: bare('flow.shutdown'),
};

/** Where it failed: `节点连网站时断开`; the failure's own word when the kernel gave no stage. */
export function failureWords(row: Row): string {
  switch (row.flow.timing?.failed_stage) {
    case 'resolve':
      return tr('解析时失败', 'DNS resolution failed', 'Сбой разрешения имени');
    case 'connect':
      return row.direct
        ? tr('连网站时失败', 'Failed to connect to site', 'Нет связи с сайтом')
        : tr('连节点时失败', 'Failed to connect to node', 'Нет связи с узлом');
    case 'tls':
      return tr('和节点握手时失败', 'Node handshake failed', 'Сбой рукопожатия с узлом');
    case 'confirm':
      return tr(
        '节点连网站时断开',
        'Disconnected while node connected to site',
        'Обрыв при подключении узла к сайту',
      );
    case 'transfer':
      return tr('传输中断开', 'Disconnected during transfer', 'Обрыв при передаче');
  }
  const end = row.flow.end;
  const error = end?.error?.toLowerCase() ?? '';
  const peer = str(end?.params?.peer);
  const io = str(end?.params?.io_kind);
  const app = peer ? peer === 'app' : error.startsWith('app ');
  const remote = peer ? peer === 'remote' : error.startsWith('remote ');
  const reset = io ? io === 'connection reset' : error.includes('connection reset');
  if (app)
    return reset
      ? tr('应用侧重置', 'Reset by app', 'Сброс приложением')
      : tr('应用侧中断', 'Interrupted by app', 'Обрыв со стороны приложения');
  if (remote && reset) return tr('远端重置', 'Remote reset', 'Удалённый сброс');
  if (row.failure && row.failure !== tr('失败', 'Failed', 'Сбой')) return row.failure;
  return remote ? tr('远端中断', 'Remote disconnect', 'Удалённый обрыв') : tr('失败', 'Failed', 'Сбой');
}

/** What the app was made to do instead of QUIC. */
export const FELL_BACK = text.action.refuse_quic ?? 'TCP';

/** `×7`; nothing for one that stands for itself. */
export const timesOf = (row: Row): string => (row.tries ? `×${row.tries.length}` : '');

/** The kernel can report a reset after a successful answer separately from an error. */
export function disconnect(row: Row): string | undefined {
  const { end, detail } = row.flow;
  if (end?.error) return reasonText(end.code, end.params, end.error);
  const why = detail?.dropped_reason;
  return why ? reasonText(why.code, why.params, detail?.dropped ?? '') : (detail?.dropped ?? undefined);
}

/** How it stands or how it ended. */
export function statusWords(row: Row): string {
  switch (row.status) {
    case 'active':
      return row.flow.state === 'connecting'
        ? tr('建连中', 'Connecting', 'Подключение')
        : row.flow.state === 'dropped'
          ? tr('已丢弃', 'Dropped', 'Отброшено')
          : tr('活动中', 'Active', 'Активно');
    case 'failed':
      return failureWords(row);
    case 'rejected':
      return row.flow.end ? refusalWords(row) : tr('已拦截', 'Blocked', 'Заблокировано');
    case 'ended': {
      if (row.fellBack) return `${FELL_BACK}${row.tries ? ` ${timesOf(row)}` : ''}`;
      const end = row.flow.end;
      return end
        ? reasonText(end.code, end.params, ENDINGS[end.reason] ?? end.reason)
        : tr('已结束', 'Ended', 'Завершено');
    }
  }
}

/** Where it lost most of its time, when it was slow: `慢在解析域名`. */
export function slowWords(row: Row): string | null {
  const leg = row.status === 'failed' ? null : row.flow.timing?.slow_in;
  const words = leg && text.leg[`${leg}/slow`];
  return words ? text.fill(words, { outbound: row.exit.title, subject: row.to.title }) : null;
}

/** Why it was refused, for its details. */
export function refusalWords(row: Row): string {
  const r = row.flow.rejection;
  if (!r)
    return row.flow.end
      ? reasonText(row.flow.end.code, row.flow.end.params, tr('已拦截', 'Blocked', 'Заблокировано'))
      : tr('已拦截', 'Blocked', 'Заблокировано');
  const why =
    r.code === 'route.rule_rejected'
      ? REFUSALS.rule
      : reasonText(r.code, r.params, REFUSALS[r.cause] ?? r.cause);
  return r.method === 'drop' ? tr('$1（丢弃）', '$1 (drop)', '$1 (отброшено)', why) : why;
}

/** Whether it is of an app, a site or an outbound. A site can be asked for by one of its domains. */
export function belongs(row: Row, p: Pick<Point, 'axis' | 'key'>): boolean {
  switch (p.axis) {
    case 'source':
      return row.source.key === p.key;
    case 'site':
      return row.site.key === p.key || row.flow.target?.key === p.key;
    case 'exit':
      return row.exit.key === p.key;
    case 'host':
      return row.to.key === p.key;
    case 'rule':
      return row.rule.key === p.key;
    case 'inlet':
      return row.inlet.key === p.key;
    case 'group':
      return row.groups.some((g) => g.key === p.key);
  }
}
