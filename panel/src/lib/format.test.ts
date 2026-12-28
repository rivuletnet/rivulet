import { describe, expect, it } from 'vitest';
import {
  ago,
  clock,
  digits,
  ms,
  planSize,
  size,
  span,
  speed,
  speedParts,
  splitHostPort,
  unitFor,
} from './format';

describe('sizes and speeds', () => {
  it('uses decimal units with three significant digits', () => {
    expect(size(0)).toBe('0 B');
    expect(size(999)).toBe('999 B');
    expect(size(1000)).toBe('1.00 KB');
    expect(size(27_400_000_000)).toBe('27.4 GB');
    expect(size(464_000_000)).toBe('464 MB');
    expect(speed(18_600_000)).toBe('18.6 MB/s');
    expect(speed(1_240_000)).toBe('1.24 MB/s');
  });

  it('goes to the next unit before rounding needs a fourth digit', () => {
    expect(unitFor(999_499)).toBe('KB');
    expect(digits(999_499, 'KB')).toBe('999');
    expect(size(999_999)).toBe('1.00 MB');
  });

  it('says of a plan what the panel of its provider does', () => {
    const GB = 1024 ** 3;
    expect([100, 200, 1000, 1024].map((n) => planSize(n * GB))).toEqual([
      '100 GB',
      '200 GB',
      '1000 GB',
      '1.00 TB',
    ]);
    expect([0, 1023, 1.5 * GB].map(planSize)).toEqual(['0 B', '1023 B', '1.50 GB']);
  });

  it('shows a decimal of short times only', () => {
    expect([0.02, 8.44, 9.96, 41.5].map(ms)).toEqual(['<0.1 ms', '8.4 ms', '10 ms', '42 ms']);
    expect(ms(null)).toBe('—');
    expect(ms(-1)).toBe('—');
  });

  it('can share a unit across values', () => {
    expect(speedParts(420_000, 'MB')).toEqual({ value: '0.42', unit: 'MB/s' });
  });
});

describe('time', () => {
  it('formats durations as a clock', () => {
    expect(clock(134_000)).toBe('2:14');
    expect(clock(48 * 60_000 + 10_000)).toBe('48:10');
    expect(clock(3_723_000)).toBe('1:02:03');
  });
  it('formats countdowns without reaching zero early', () => {
    expect(span(52_000)).toBe('52 秒');
    expect(span(7 * 60_000 + 1)).toBe('8 分钟');
    expect(span(65 * 60_000)).toBe('1 小时 5 分');
  });
  it('formats past times relative to now', () => {
    const now = new Date(2026, 10, 27, 14, 0, 0).getTime();
    expect(ago(now - 3000, now)).toBe('刚刚');
    expect(ago(now - 120_000, now)).toBe('2 分钟前');
    expect(ago(new Date(2026, 10, 26, 21, 40).getTime(), now)).toBe('昨天 21:40');
    expect(ago(new Date(2026, 10, 25, 9, 0).getTime(), now)).toBe('11 月 25 日');
  });
});

describe('addresses', () => {
  it('splits host and port', () => {
    expect(splitHostPort('api.example.com:443')).toEqual({ host: 'api.example.com', port: '443' });
    expect(splitHostPort('[2001:db8::1]:53')).toEqual({ host: '2001:db8::1', port: '53' });
    expect(splitHostPort('2001:db8::1')).toEqual({ host: '2001:db8::1', port: null });
    expect(splitHostPort('example.com')).toEqual({ host: 'example.com', port: null });
  });
});
