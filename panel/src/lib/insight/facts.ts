// What a connection's details list, in a fixed order so that two records stay aligned.
import { ms, size, timeOfDay } from '../format';
import * as text from '../text.gen';
import { WORDS } from '../words';
import { legName } from './problems';
import { FELL_BACK, refusalWords, statusWords, timesOf, transportOf, type Point, type Row } from './rows';

export interface Field {
  readonly title: string;
  readonly value: Point | string | null;
  /** The other record's, when two are compared. */
  readonly other: Point | string | null;
  readonly changed: boolean;
}

export interface Section {
  readonly title: string;
  readonly fields: readonly Field[];
}

/** `17 分 17 秒`, `3.4 秒`, `42 ms`. */
export function lasting(value: number): string {
  if (value < 1000) return ms(value);
  const s = value / 1000;
  if (s < 9.95) return `${s.toFixed(1)} 秒`;
  const whole = Math.round(s);
  if (whole < 60) return `${whole} 秒`;
  if (whole < 3600) return `${Math.floor(whole / 60)} 分 ${whole % 60} 秒`;
  return `${Math.floor(whole / 3600)} 小时 ${Math.floor((whole % 3600) / 60)} 分`;
}

const time = (v: number | null | undefined): string | null => (v == null ? null : ms(v));

function queued(row: Row): string | null {
  const path = row.flow.transfer?.path;
  if (!path) return null;
  if (path.queue_ms != null) return ms(path.queue_ms);
  if (path.rtt_ms == null || path.base_rtt_ms == null) return null;
  return `≈ ${ms(Math.max(0, path.rtt_ms - path.base_rtt_ms))}`;
}

const timed = (row: Row | null): boolean => !!row?.flow.transfer?.path || !!row?.flow.timing?.wait;

/** Each of its tries, or from when to when where they are many. */
function tried(row: Row): string | null {
  const [first, last] = [row.tries?.[0], row.tries?.at(-1)];
  if (!row.tries || !first || !last) return null;
  return row.tries.length <= 8
    ? row.tries.map((t) => `${timeOfDay(t.at, true)}  :${t.port}`).join('\n')
    : `${timeOfDay(first.at, true)} – ${timeOfDay(last.at, true)}  ${timesOf(row)}`;
}

/** Never tells of requests a connection does not show. */
export function facts(row: Row, other: Row | null, network: (id: string) => string): Section[] {
  const field = (
    title: string,
    get: (r: Row) => Point | string | null | undefined,
    keep = false,
  ): Field | null => {
    const value = get(row) || null;
    const second = (other && get(other)) || null;
    if (!keep && value === null && second === null) return null;
    const key = (v: Point | string | null) => (v && typeof v === 'object' ? v.key : v);
    return { title, value, other: second, changed: !!other && key(value) !== key(second) };
  };
  const both = <T>(f: T): T | null => (other ? f : null);
  const groups = Math.max(row.groups.length, other?.groups.length ?? 0);
  const route = [
    both(field('来源', (r) => r.source)),
    field('入口', (r) => r.inlet),
    field('命中规则', (r) => r.rule),
    ...Array.from({ length: groups }, (_, i) =>
      field(i === 0 ? '策略组' : i === 1 ? '下级组' : `下级组 ${i}`, (r) => r.groups[i], true),
    ),
    field('出口', (r) => r.exit),
    both(field('目标', (r) => r.to)),
    field('协议', transportOf),
  ];
  const metrics = [
    both(field('结果', (r) => (r.kind === 'rejected' ? refusalWords(r) : statusWords(r)))),
    field('开始', (r) => (r.started ? timeOfDay(r.started, true) : null)),
    field('耗时', (r) =>
      r.ended !== null && r.kind === 'ended' && !r.tries ? lasting(Math.max(0, r.ended - r.started)) : null,
    ),
    field(FELL_BACK, (r) => (r.fellBack ? tried(r) : null)),
    field('失败', (r) => (r.fellBack ? null : tried(r))),
    field('首字节', (r) => time(r.flow.timing?.first_download_ms), row.kind !== 'rejected'),
    field(WORDS.download, (r) => (r.kind === 'rejected' ? null : size(r.downloaded))),
    field(WORDS.upload, (r) => (r.kind === 'rejected' ? null : size(r.uploaded))),
  ];
  const stages = [
    // They follow one another and add up to the first byte.
    field('匹配规则', (r) => time(r.flow.timing?.wait?.routing_ms)),
    field(legName('dns'), (r) => time(r.flow.timing?.wait?.dns_ms)),
    field(legName('node'), (r) => time(r.flow.timing?.wait?.node_ms)),
    field(legName('site'), (r) => {
      const t = r.flow.timing;
      return t?.wait?.site_ms == null
        ? null
        : `${t.site_estimated && !r.direct ? '≈ ' : ''}${ms(t.wait.site_ms)}`;
    }),
    field(legName('processing'), (r) => time(r.flow.timing?.wait?.processing_ms)),
    field('等待 App', (r) => time(r.flow.timing?.wait?.app_ms)),
    field('往返', (r) => time(r.flow.transfer?.path?.rtt_ms)),
    field('排队', queued),
    field('重传段', (r) => r.flow.transfer?.path?.out_retransmitted?.toString()),
    field('乱序段', (r) => r.flow.transfer?.path?.in_out_of_order?.toString()),
  ];
  const addresses = [
    field(text.objectKind.network ?? 'network', (r) => r.flow.network_id && network(r.flow.network_id)),
    field('复用', (r) => {
      const t = r.flow.timing;
      if (t?.reused === undefined) return null;
      const session = r.flow.detail?.session;
      return !t.reused ? '新建' : session ? `会话 #${session.id}` : '已复用';
    }),
    field('源地址', (r) => r.flow.source),
    field('目的地址', (r) => r.flow.destination),
    field('实际对端', (r) => r.flow.detail?.remote),
    field('DNS', (r) =>
      r.flow.detail?.dns?.lookups
        ?.map((l) =>
          [l.query_type, l.server, l.addresses?.join(', '), ms(l.elapsed_ms), l.cached ? '缓存' : null]
            .filter(Boolean)
            .join('  '),
        )
        .join('\n'),
    ),
  ];
  return [
    { title: '实际路径', fields: route },
    { title: '本次连接', fields: metrics },
    { title: '分段与传输', fields: timed(row) || timed(other) ? stages : [] },
    { title: '网络与地址', fields: addresses },
  ]
    .map((s) => ({ title: s.title, fields: s.fields.filter((f): f is Field => f !== null) }))
    .filter((s) => s.fields.length > 0);
}
