import { tr } from '../locale';
// What a connection's details list, in a fixed order so that two records stay aligned.
import { decimal, ms, size, timeOfDay } from '../format';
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
  if (s < 9.95) return tr('$1 秒', '$1 s', '$1 с', decimal(s.toFixed(1)));
  const whole = Math.round(s);
  if (whole < 60) return tr('$1 秒', '$1 s', '$1 с', whole);
  if (whole < 3600)
    return tr('$1 分 $2 秒', '$1 min $2 s', '$1 мин $2 с', Math.floor(whole / 60), whole % 60);
  return tr(
    '$1 小时 $2 分',
    '$1 h $2 min',
    '$1 ч $2 мин',
    Math.floor(whole / 3600),
    Math.floor((whole % 3600) / 60),
  );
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
    both(field(tr('来源', 'Source', 'Источник'), (r) => r.source)),
    field(tr('入口', 'Inbound', 'Вход'), (r) => r.inlet),
    field(tr('命中规则', 'Matched rule', 'Правило'), (r) => r.rule),
    ...Array.from({ length: groups }, (_, i) =>
      field(
        i === 0
          ? tr('策略组', 'Policy group', 'Группа политик')
          : i === 1
            ? tr('下级组', 'Nested group', 'Вложенная группа')
            : tr('下级组 $1', 'Nested group $1', 'Вложенная группа $1', i),
        (r) => r.groups[i],
        true,
      ),
    ),
    field(tr('出口', 'Outbounds', 'Выходы'), (r) => r.exit),
    both(field(tr('目标', 'Destination', 'Цель'), (r) => r.to)),
    field(tr('协议', 'Protocol', 'Протокол'), transportOf),
  ];
  const metrics = [
    both(
      field(tr('结果', 'Results', 'Результаты'), (r) =>
        r.kind === 'rejected' ? refusalWords(r) : statusWords(r),
      ),
    ),
    field(tr('开始', 'Start', 'Начало'), (r) => (r.started ? timeOfDay(r.started, true) : null)),
    field(tr('耗时', 'Duration', 'Время'), (r) =>
      r.ended !== null && r.kind === 'ended' && !r.tries ? lasting(Math.max(0, r.ended - r.started)) : null,
    ),
    field(FELL_BACK, (r) => (r.fellBack ? tried(r) : null)),
    field(tr('失败', 'Failed', 'Сбой'), (r) => (r.fellBack ? null : tried(r))),
    field(
      tr('首字节', 'First byte', 'Первый байт'),
      (r) => time(r.flow.timing?.first_download_ms),
      row.kind !== 'rejected',
    ),
    field(WORDS.download, (r) => (r.kind === 'rejected' ? null : size(r.downloaded))),
    field(WORDS.upload, (r) => (r.kind === 'rejected' ? null : size(r.uploaded))),
  ];
  const stages = [
    // They follow one another and add up to the first byte.
    field(tr('匹配规则', 'Rule match', 'Совпадение правила'), (r) => time(r.flow.timing?.wait?.routing_ms)),
    field(legName('dns'), (r) => time(r.flow.timing?.wait?.dns_ms)),
    field(legName('node'), (r) => time(r.flow.timing?.wait?.node_ms)),
    field(legName('site'), (r) => {
      const t = r.flow.timing;
      return t?.wait?.site_ms == null
        ? null
        : `${t.site_estimated && !r.direct ? '≈ ' : ''}${ms(t.wait.site_ms)}`;
    }),
    field(legName('processing'), (r) => time(r.flow.timing?.wait?.processing_ms)),
    field(tr('等待 App', 'Waiting for app', 'Ожидание приложения'), (r) => time(r.flow.timing?.wait?.app_ms)),
    field(tr('往返', 'Round trip', 'Туда и обратно'), (r) => time(r.flow.transfer?.path?.rtt_ms)),
    field(tr('排队', 'Queued', 'В очереди'), queued),
    field(tr('重传段', 'Retransmitted segments', 'Повторные сегменты'), (r) =>
      r.flow.transfer?.path?.out_retransmitted?.toString(),
    ),
    field(tr('乱序段', 'Out-of-order segments', 'Сегменты вне очереди'), (r) =>
      r.flow.transfer?.path?.in_out_of_order?.toString(),
    ),
  ];
  const addresses = [
    field(text.objectKind.network ?? 'network', (r) => r.flow.network_id && network(r.flow.network_id)),
    field(tr('复用', 'Reuse', 'Повторно'), (r) => {
      const t = r.flow.timing;
      if (t?.reused === undefined) return null;
      const session = r.flow.detail?.session;
      return !t.reused
        ? tr('新建', 'New', 'Новое')
        : session
          ? tr('会话 #$1', 'Session #$1', 'Сеанс №$1', session.id)
          : tr('已复用', 'Reused', 'Повторное использование');
    }),
    field(tr('源地址', 'Source address', 'Адрес источника'), (r) => r.flow.source),
    field(tr('目的地址', 'Destination address', 'Адрес назначения'), (r) => r.flow.destination),
    field(tr('实际对端', 'Actual peer', 'Фактический пир'), (r) => r.flow.detail?.remote),
    field('DNS', (r) =>
      r.flow.detail?.dns?.lookups
        ?.map((l) =>
          [
            l.query_type,
            l.server,
            l.addresses?.join(', '),
            ms(l.elapsed_ms),
            l.cached ? tr('缓存', 'Cache', 'Кеш') : null,
          ]
            .filter(Boolean)
            .join('  '),
        )
        .join('\n'),
    ),
  ];
  return [
    { title: tr('实际路径', 'Actual path', 'Фактический путь'), fields: route },
    { title: tr('本次连接', 'This connection', 'Это подключение'), fields: metrics },
    {
      title: tr('分段与传输', 'Segments and transfer', 'Сегменты и передача'),
      fields: timed(row) || timed(other) ? stages : [],
    },
    { title: tr('网络与地址', 'Network and addresses', 'Сеть и адреса'), fields: addresses },
  ]
    .map((s) => ({ title: s.title, fields: s.fields.filter((f): f is Field => f !== null) }))
    .filter((s) => s.fields.length > 0);
}
