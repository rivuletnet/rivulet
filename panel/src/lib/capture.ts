// How the device capture switches read `capture.get`: the system proxy and TUN, each on
// when asked for, and a short tag when the system does not agree. The tags are the macOS
// App's (`CaptureLook`).
import type { CaptureStatus } from './api/schema.gen';
import { reasonText } from './reasons';
import { bare, WORDS } from './words';

const EXTERNAL = bare('capture.external_change');

export type CaptureWay = 'system_proxy' | 'tun';

export interface CaptureSide {
  /** Asked for. */
  on: boolean;
  /** The system agrees: what was read back equals what was asked for. */
  matches: boolean;
}

export interface CaptureLook {
  system_proxy: CaptureSide;
  tun: CaptureSide;
  /** Which switch the tag belongs to: TUN first, as the kernel reports them. */
  mismatched: CaptureWay | null;
  /** `外部修改`, `路由缺失`… when the system disagrees. */
  tag: string | null;
  /** The kernel's reasons, a line each, for a tooltip. */
  help: string | null;
  /** The VPN service of the embedding App controls capture: no switch here. */
  locked: boolean;
}

/** The tag for a disagreement, TUN first. */
function tag(s: CaptureStatus, external: boolean): string {
  const actual = s.actual;
  const desired = s.desired;
  if ((actual.tun ?? null) !== (desired.tun ?? false)) {
    if (actual.tun === null || actual.tun === undefined) return '无法读取';
    if (!desired.tun) return 'TUN 未撤下';
    const tun = s.tun;
    if (!tun) return 'TUN 未开';
    if (tun.interface_present === false) return '网卡缺失';
    if ((tun.routes_missing ?? []).length) return '路由缺失';
    return external ? EXTERNAL : '不一致';
  }
  if ((actual.system_proxy ?? null) !== (desired.system_proxy ?? false)) {
    if (actual.system_proxy === null || actual.system_proxy === undefined) return '无法读取';
    if (!desired.system_proxy) return '代理未撤下';
    // The settings no longer point at Rivulet: someone else changed them.
    if (s.system_proxy?.owned === false || external) return EXTERNAL;
    return '未生效';
  }
  return '不一致';
}

export function captureLook(s: CaptureStatus, external = false): CaptureLook {
  const side = (way: CaptureWay): CaptureSide => {
    const on = s.desired[way] ?? false;
    return { on, matches: (s.actual[way] ?? null) === on };
  };
  const system_proxy = side('system_proxy');
  const tun = side('tun');
  const matches = system_proxy.matches && tun.matches;
  const lines = matches
    ? []
    : [
        s.reason,
        s.tun?.reason,
        (s.tun?.routes_missing ?? []).length ? `缺少路由 ${s.tun?.routes_missing?.join('、')}` : null,
      ];
  const wake = s.tun?.wake_dns;
  // What the kernel found about DNS at the last system wake.
  if (wake) lines.push(reasonText(wake.code, wake.params, wake.code));
  const help = lines.filter((l): l is string => !!l).join('\n');
  return {
    system_proxy,
    tun,
    mismatched: matches ? null : tun.matches ? 'system_proxy' : 'tun',
    tag: matches ? null : tag(s, external),
    help: help || null,
    locked: s.platform_controlled,
  };
}

/** The switches that are on: `系统代理`, `TUN`, `系统代理和 TUN`, or `关`. */
export function captureLabel(system_proxy: boolean, tun: boolean): string {
  if (system_proxy && tun) return `${WORDS.systemProxy}和 TUN`;
  if (system_proxy) return WORDS.systemProxy;
  if (tun) return 'TUN';
  return WORDS.off;
}

/** A line for 最近 when the system changed on its own: `系统代理被外部修改`. */
export function captureActivity(s: CaptureStatus, external: boolean): string | null {
  if (!external) return null;
  const look = captureLook(s, true);
  if (!look.mismatched) return `接管恢复一致：${captureLabel(look.system_proxy.on, look.tun.on)}`;
  const way = look.mismatched === 'tun' ? 'TUN' : WORDS.systemProxy;
  return `${way}${look.tag === EXTERNAL ? '被外部修改' : `：${look.tag}`}`;
}
