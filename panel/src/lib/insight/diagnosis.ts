import { tr } from '../locale';
// What a test of a destination found, step by step: the kernel runs the steps, this puts each
// one's result into a few words.
import type {
  DiagnoseDnsQuery,
  DiagnoseFailure,
  DiagnoseFailureClass,
  Diagnosis,
  InsightSegment,
  InsightSiteOutbound,
} from '../api/schema.gen';
import { captureLabel, captureLook } from '../capture';
import { ms } from '../format';
import { reasonText } from '../reasons';
import * as text from '../text.gen';
import { bare } from '../words';
import { legName } from './problems';

export type StepState = 'ok' | 'warning' | 'failed' | 'skipped';

export interface Step {
  readonly name: string;
  readonly state: StepState;
  readonly value: string;
  readonly ms: number;
}

const FAILURES: Record<DiagnoseFailureClass, string> = {
  capture_unknown: bare('capture.read_failed'),
  capture_mismatch: tr('接管不一致', 'Capture mismatch', 'Несоответствие перехвата'),
  dns: bare('latency.resolve'),
  no_addresses: bare('dns.no_addresses'),
  timeout: text.word['io_kind.timed out'] ?? 'timed out',
  rejected: tr('被拦截', 'Blocked', 'Заблокировано'),
  no_route: bare('route.no_route'),
  outbound_unavailable: bare('route.outbound_unavailable'),
  unsupported: bare('import.unsupported'),
  connect_node: bare('diagnose.connect_node'),
  handshake: bare('diagnose.handshake'),
  connect_target: bare('diagnose.connect_target'),
};

export interface Verdict {
  readonly state: 'ok' | 'failed';
  readonly text: string;
  /** The way it went, with the time of each part. */
  readonly way: InsightSiteOutbound | null;
}

/** Whether the destination opens, how long that took and which part of the way took the most. */
export function verdict(d: Diagnosis): Verdict {
  const probe = d.probe.result;
  const way = probe?.way ?? null;
  if (d.route.result?.reject) return { state: 'failed', text: tr('被拦截', 'Blocked', 'Заблокировано'), way };
  const failure = d.probe.failure ?? d.route.failure ?? (d.probe.skipped ? d.dns.failure : null);
  if (failure) {
    const why = reasonText(failure.code, failure.params, FAILURES[failure.class]);
    return { state: 'failed', text: `${text.word['probe.fails'] ?? ''} · ${why}`, way };
  }
  if (d.network === 'udp')
    return probe?.udp_supported
      ? { state: 'ok', text: tr('支持 UDP', 'UDP supported', 'UDP поддерживается'), way }
      : { state: 'failed', text: tr('不支持 UDP', 'UDP unsupported', 'UDP не поддерживается'), way };
  const opens = text.word[probe?.tls_handshake ? 'probe.opens' : 'probe.connects'] ?? '';
  const took = way?.response.now_ms;
  const parts = way?.segments ?? [];
  const longest = parts.reduce<InsightSegment | null>(
    (a, p) => (a && (a.now_ms ?? 0) >= (p.now_ms ?? 0) ? a : p),
    null,
  );
  return {
    state: 'ok',
    text: [
      took == null ? opens : `${opens} ${ms(took)}`,
      longest && parts.length > 1
        ? text.fill(text.word['probe.slowest'] ?? '', { leg: legName(longest.leg) })
        : null,
    ]
      .filter(Boolean)
      .join(tr('，', ', ', ', ')),
    way,
  };
}

/** Where an answer came from: a hosts file, the server, or the member of a group that answered. */
function answerSource(q: DiagnoseDnsQuery): string {
  if (q.hosts != null) {
    const { lines, source } = q.hosts as { lines?: unknown; source?: unknown };
    if (Array.isArray(lines) && lines.length > 0) return `hosts:${lines.join(',')}`;
    return typeof source === 'string' ? source : 'hosts';
  }
  const server = q.server ?? '—';
  return q.answer_server && q.answer_server !== server ? `${server} › ${q.answer_server}` : server;
}

export function steps(d: Diagnosis, outbound: (name: string) => string): Step[] {
  const step = (
    name: string,
    s: {
      elapsed_ms: number;
      elapsed_us?: number | null;
      failure?: DiagnoseFailure | null;
      skipped?: string | null;
    },
    /** Null when there is nothing to show: then why it failed leads. */
    value: string | null,
    warning = false,
  ): Step => ({
    name,
    state: s.failure ? 'failed' : s.skipped ? 'skipped' : warning ? 'warning' : 'ok',
    value:
      value ??
      (s.failure
        ? reasonText(s.failure.code, s.failure.params, FAILURES[s.failure.class])
        : s.skipped
          ? tr('跳过', 'Skipped', 'Пропущено')
          : '—'),
    ms: s.elapsed_us != null ? s.elapsed_us / 1000 : s.elapsed_ms,
  });

  const capture = d.capture.result;
  const look = capture && captureLook(capture);
  const tag = capture?.standby ? null : (look?.tag ?? null);
  const wanted = capture && captureLabel(capture.desired.system_proxy ?? false, capture.desired.tun ?? false);

  const dns = d.dns.result;
  const answered = dns?.queries.find((q) => q.addresses.length > 0);
  const addresses =
    dns && dns.addresses.length > 0
      ? dns.addresses.slice(0, 2).join(tr('、', ', ', ', ')) +
        (dns.addresses.length > 2
          ? tr(' 等 $1 个', ' ($1 total)', ' (всего $1)', dns.addresses.length)
          : '') +
        (answered ? ` · ${answerSource(answered)}` : '')
      : null;

  const route = d.route.result;
  const chain = route?.chain.length ? route.chain : [route?.outbound ?? '—'];

  const probe = d.probe.result;
  const reached = !probe
    ? null
    : d.network === 'udp'
      ? probe.udp_supported == null
        ? null
        : probe.udp_supported
          ? tr('支持 UDP', 'UDP supported', 'UDP поддерживается')
          : tr('不支持 UDP', 'UDP unsupported', 'UDP не поддерживается')
      : // Reaching the address is not much when the handshake then failed.
        probe.tcp_connected && !d.probe.failure
        ? probe.tls_handshake
          ? tr('已连接 · TLS', 'Connected · TLS', 'Подключено · TLS')
          : tr('已连接', 'Connected', 'Подключено')
        : d.probe.failure
          ? null
          : tr('未连上', 'Could not connect', 'Нет связи');

  const events = d.events.result ?? [];
  const wrong = events.filter((e) => e.kind === 'component_error' || e.kind === 'dns_failed').length;

  return [
    step(
      tr('接管', 'Traffic capture', 'Перехват трафика'),
      d.capture,
      capture
        ? capture.standby
          ? tr('待机', 'Standby', 'Ожидание')
          : [wanted, tag].filter(Boolean).join(' · ')
        : null,
      tag !== null,
    ),
    step('DNS', d.dns, addresses ?? (d.dns.failure || d.dns.skipped ? null : bare('dns.no_addresses'))),
    step(
      tr('路由', 'Routing', 'Маршрутизация'),
      d.route,
      route
        ? `${route.rule == null ? tr('默认', 'Default', 'По умолчанию') : `#${route.rule + 1}${route.rule_name ? ` ${route.rule_name}` : ''}`} → ${
            route.reject ? tr('拦截', 'Block', 'Блокировать') : chain.map(outbound).join(' → ')
          }`
        : null,
    ),
    step(tr('试连', 'Test connection', 'Проверка связи'), d.probe, reached),
    step(
      tr('事件', 'Events', 'События'),
      d.events,
      events.length === 0
        ? tr('无', 'None', 'Нет')
        : tr(
            '$1 条$2',
            '$1$2',
            '$1$2',
            events.length,
            wrong > 0 ? tr(' · $1 条出错', ' · errors: $1', ' · ошибок: $1', wrong) : '',
          ),
      wrong > 0,
    ),
  ];
}
