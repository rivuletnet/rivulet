// Number, size, speed and time formatting. Sizes are decimal (1 MB = 1,000,000 bytes),
// shown with three significant digits so that a changing value keeps its width.

import { language, locale, tr } from './locale';

const unitsRU = { B: 'Б', KB: 'КБ', MB: 'МБ', GB: 'ГБ', TB: 'ТБ' };
export function byteUnit(unit: SizeUnit): string {
  return language === 'ru' ? unitsRU[unit] : unit;
}

export function decimal(value: string): string {
  return language === 'ru' ? value.replace('.', ',') : value;
}

export const SIZE_UNITS = ['B', 'KB', 'MB', 'GB', 'TB'] as const;
export type SizeUnit = (typeof SIZE_UNITS)[number];

/** Largest unit that keeps `bytes` at or above 1, at most TB. What would round to a whole step is
 * one of the next unit. */
export function unitFor(bytes: number, step = 1000): SizeUnit {
  let i = 0;
  let v = Math.abs(bytes);
  while (v >= step - 0.5 && i < SIZE_UNITS.length - 1) {
    v /= step;
    i++;
  }
  return SIZE_UNITS[i] as SizeUnit;
}

function scale(unit: SizeUnit, step: number): number {
  return step ** SIZE_UNITS.indexOf(unit);
}

/** Three significant digits, without a trailing `.0` for whole bytes. */
export function digits(value: number, unit: SizeUnit, step = 1000): string {
  if (!Number.isFinite(value)) return '—';
  const v = value / scale(unit, step);
  if (unit === 'B') return String(Math.round(v));
  if (v === 0) return '0';
  const a = Math.abs(v);
  if (a >= 99.95) return v.toFixed(0);
  if (a >= 9.995) return decimal(v.toFixed(1));
  return decimal(v.toFixed(2));
}

export interface Parts {
  value: string;
  unit: string;
}

/** A byte count split into number and unit, such as `{ value: '27.4', unit: 'GB' }`. */
export function sizeParts(bytes: number, unit: SizeUnit = unitFor(bytes)): Parts {
  return { value: digits(bytes, unit), unit: byteUnit(unit) };
}

/** A rate in bytes per second split into number and unit, such as `{ value: '18.6', unit: 'MB/s' }`. */
export function speedParts(bytesPerSecond: number, unit: SizeUnit = unitFor(bytesPerSecond)): Parts {
  return { value: digits(bytesPerSecond, unit), unit: `${byteUnit(unit)}/${tr('s', 's', 'с')}` };
}

export function size(bytes: number): string {
  const p = sizeParts(bytes);
  return `${p.value} ${p.unit}`;
}

/** Traffic of a provider's plan, `200 GB`: the panels it is compared with count in steps of 1024
 * and write GB all the same. */
export function planSize(bytes: number): string {
  const unit = unitFor(bytes, 1024);
  return `${digits(bytes, unit, 1024)} ${byteUnit(unit)}`;
}

export function speed(bytesPerSecond: number): string {
  const p = speedParts(bytesPerSecond);
  return `${p.value} ${p.unit}`;
}

/** `8.4 ms`, `42 ms`, `<0.1 ms`: one decimal below 10, whole above. */
export function ms(value: number | null | undefined): string {
  const p = msParts(value);
  return p.unit ? `${p.value} ${p.unit}` : p.value;
}

/** The same with its unit apart; `—` for none. */
export function msParts(value: number | null | undefined): Parts {
  if (value == null || !Number.isFinite(value) || value < 0) return { value: '—', unit: '' };
  const unit = tr('ms', 'ms', 'мс');
  if (value < 0.05) return { value: decimal('<0.1'), unit };
  return { value: value < 9.95 ? decimal(value.toFixed(1)) : String(Math.round(value)), unit };
}

/** Integer with thin grouping, such as `12,480`. */
export function count(n: number): string {
  return Math.round(n).toLocaleString(locale);
}

const relative = new Intl.RelativeTimeFormat(locale);
export function calendarDate(d: Date, year = false): string {
  return d.toLocaleDateString(locale, { month: 'short', day: 'numeric', year: year ? 'numeric' : undefined });
}
const pad = (n: number) => String(n).padStart(2, '0');

/** `2:14`, `48:10`, `1:02:03`. */
export function clock(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  return h > 0 ? `${h}:${pad(m)}:${pad(s % 60)}` : `${m}:${pad(s % 60)}`;
}

/** `52 秒`, `8 分钟`, `1 小时 5 分`, `2 天`. Rounds up so a countdown never shows 0 early. */
export function span(ms: number): string {
  const s = Math.max(0, Math.ceil(ms / 1000));
  if (s < 60) return `${s} ${tr('秒', 's', 'с')}`;
  const m = Math.ceil(s / 60);
  if (m < 60) return `${m} ${tr('分钟', 'min', 'мин')}`;
  const h = Math.floor(m / 60);
  if (h < 48)
    return m % 60
      ? `${h} ${tr('小时', 'h', 'ч')} ${m % 60} ${tr('分', 'min', 'мин')}`
      : `${h} ${tr('小时', 'h', 'ч')}`;
  return `${Math.floor(h / 24)} ${tr('天', 'd', 'дн.')}`;
}

/** `2 分 14 秒`, `48 秒`, `1 小时 3 分`. */
export function elapsed(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  if (s < 60) return `${s} ${tr('秒', 's', 'с')}`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m} ${tr('分', 'min', 'мин')} ${s % 60} ${tr('秒', 's', 'с')}`;
  return `${Math.floor(m / 60)} ${tr('小时', 'h', 'ч')} ${m % 60} ${tr('分', 'min', 'мин')}`;
}

/** `14:32:05`. */
export function timeOfDay(t: number, withMs = false): string {
  const d = new Date(t);
  const base = `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`;
  return withMs ? `${base}.${String(d.getMilliseconds()).padStart(3, '0')}` : base;
}

function sameDay(a: Date, b: Date): boolean {
  return a.getFullYear() === b.getFullYear() && a.getMonth() === b.getMonth() && a.getDate() === b.getDate();
}

/** `刚刚`, `2 分钟前`, `3 小时前`, `昨天 21:40`, `11 月 25 日`, `2025 年 11 月 25 日`. */
export function ago(t: number, now: number = Date.now()): string {
  const s = Math.floor((now - t) / 1000);
  if (s < 10) return tr('刚刚', 'just now', 'только что');
  if (s < 60) return language === 'zh' ? `${s} 秒前` : relative.format(-s, 'second');
  if (s < 3600)
    return language === 'zh'
      ? `${Math.floor(s / 60)} 分钟前`
      : relative.format(-Math.floor(s / 60), 'minute');
  const d = new Date(t);
  const n = new Date(now);
  if (sameDay(d, n))
    return language === 'zh'
      ? `${Math.floor(s / 3600)} 小时前`
      : relative.format(-Math.floor(s / 3600), 'hour');
  const y = new Date(now);
  y.setDate(y.getDate() - 1);
  if (sameDay(d, y)) return `${tr('昨天', 'yesterday', 'вчера')} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
  if (language !== 'zh') return calendarDate(d, d.getFullYear() !== n.getFullYear());
  if (d.getFullYear() === n.getFullYear()) return `${d.getMonth() + 1} 月 ${d.getDate()} 日`;
  return `${d.getFullYear()} 年 ${d.getMonth() + 1} 月 ${d.getDate()} 日`;
}

/** Splits `host:port`, `[v6]:port` or a bare host. */
export function splitHostPort(address: string): { host: string; port: string | null } {
  const v6 = /^\[(.+)\]:(\d+)$/.exec(address);
  if (v6) return { host: v6[1] as string, port: v6[2] as string };
  const i = address.lastIndexOf(':');
  if (i > 0 && address.indexOf(':') === i && /^\d+$/.test(address.slice(i + 1))) {
    return { host: address.slice(0, i), port: address.slice(i + 1) };
  }
  return { host: address, port: null };
}
