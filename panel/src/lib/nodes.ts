import { tr } from './locale';
// Presentation helpers for outbounds: flows through selectors, and latency.
import type { Flow, LatencyErrorKind, LatencyResult } from './api/schema.gen';
import type { DotTone } from './components/Dot.svelte';
import { ago, timeOfDay } from './format';
import * as text from './text';
import { bare, latencyStage } from './words';

/** Flows per selector group they went through (`RouteSummary.selectors`), nested groups included. */
export function flowsPerGroup(flows: Iterable<Flow>): Record<string, number> {
  const out: Record<string, number> = {};
  for (const f of flows) for (const s of f.route.selectors ?? []) out[s.group] = (out[s.group] ?? 0) + 1;
  return out;
}

/**
 * Latency colours, kept quiet: only the dot is coloured, the number stays grey. The
 * thresholds apply to the unified latency (one round trip), the same in every app: most
 * nodes sit across a border or an ocean, so below 300 ms is fast, below 800 ms usable,
 * and from 800 ms on browsing feels it.
 */
export const LATENCY_FAST_MS = 300;
export const LATENCY_SLOW_MS = 800;

/**
 * The figure to show: the unified latency (a second request on the same connection),
 * or the new connection's when the second request did not succeed.
 */
export function latencyMs(r: LatencyResult | undefined): number | null {
  if (!r || r.error) return null;
  return r.unified_ms ?? r.cold_ms ?? null;
}

export function latencyTone(r: LatencyResult | undefined): DotTone {
  if (!r) return 'muted';
  const ms = latencyMs(r);
  if (ms == null) return 'danger';
  if (ms < LATENCY_FAST_MS) return 'ok';
  return ms < LATENCY_SLOW_MS ? 'reject' : 'danger';
}

const ERROR_LABELS: Record<LatencyErrorKind, string> = {
  timeout: text.word['io_kind.timed out'] ?? 'timeout',
  connect: bare('latency.connect'),
  tls: bare('latency.tls'),
  http: bare('latency.http'),
  status: bare('latency.status/unknown'),
  blocked: bare('latency.blocked'),
};

const ms = (n: number) => `${n < 1 ? '<1' : n} ${tr('ms', 'ms', 'мс')}`;

/** `42 ms`, `<1 ms` (milliseconds are rounded down, so 0 is a real result), or the failure. */
export function latencyText(r: LatencyResult | undefined): string {
  if (!r) return '—';
  if (r.error)
    return r.error.kind === 'status' && r.status
      ? text.fill(text.reason['latency.status'] ?? '', { status: String(r.status) })
      : ERROR_LABELS[r.error.kind];
  const shown = latencyMs(r);
  return shown == null ? '—' : ms(shown);
}

const STAGES = [
  ['resolve_ms', latencyStage('resolve')],
  ['connect_ms', latencyStage('connect')],
  ['handshake_ms', latencyStage('tls')],
  ['request_ms', latencyStage('http')],
] as const;

/** `解析 0 · 建连 202 · 握手 61 · 请求 61 ms`: the stages that completed, or nothing. */
export function latencyStages(r: LatencyResult | undefined): string {
  const s = r?.segments;
  if (!s) return '';
  const parts = STAGES.flatMap(([key, label]) => (s[key] == null ? [] : [`${label} ${s[key]}`]));
  return parts.length ? `${parts.join(' · ')} ${tr('ms', 'ms', 'мс')}` : '';
}

/**
 * Tooltip: when, how long ago, the unified and the new connection's latency, the new
 * connection's stages, against what, and the error detail.
 */
export function latencyTitle(r: LatencyResult | undefined, now: number): string {
  if (!r) return tr('还没有测过', 'Not tested yet', 'Ещё не проверено');
  const lines = [
    tr(
      '测于 $1（$2）',
      'Tested $1 ($2)',
      'Проверено $1 ($2)',
      timeOfDay(r.tested_at_ms),
      ago(r.tested_at_ms, now),
    ),
  ];
  if (!r.error && r.cold_ms != null) {
    lines.push(
      r.unified_ms != null
        ? tr(
            '统一延迟 $1 · 新建连接 $2',
            'Unified latency $1 · new connection $2',
            'Общая задержка $1 · новое подключение $2',
            ms(r.unified_ms),
            ms(r.cold_ms),
          )
        : tr(
            '新建连接 $1（第二个请求没有成功，没有统一延迟）',
            'New connection $1 (second request failed, no unified latency)',
            'Новое подключение $1 (второй запрос не удался, общей задержки нет)',
            ms(r.cold_ms),
          ),
    );
  }
  const stages = latencyStages(r);
  if (stages)
    lines.push(tr('新建连接各段：$1', 'New connection stages: $1', 'Этапы нового подключения: $1', stages));
  const detail = r.error
    ? `\n${r.error.message}`
    : r.status
      ? tr('，状态码 $1', ', status code $1', ', код состояния $1', r.status)
      : '';
  lines.push(`${r.url}${detail}`);
  return lines.join('\n');
}
