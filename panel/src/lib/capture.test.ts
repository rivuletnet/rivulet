import { describe, expect, it } from 'vitest';
import type { CaptureStatus } from './api/schema.gen';
import { captureActivity, captureLabel, captureLook } from './capture';

function status(over: Partial<CaptureStatus> = {}): CaptureStatus {
  return {
    desired: { system_proxy: true, tun: false },
    actual: { system_proxy: true, tun: false },
    platform_controlled: false,
    ...over,
  };
}

describe('capture', () => {
  it('has no tag when the system agrees', () => {
    const look = captureLook(status());
    expect(look.system_proxy).toEqual({ on: true, matches: true });
    expect(look.tun).toEqual({ on: false, matches: true });
    expect(look.mismatched).toBeNull();
    expect(look.tag).toBeNull();
  });

  it('names a system proxy someone else changed', () => {
    const s = status({
      actual: { system_proxy: false, tun: false },
      system_proxy: { owned: false } as CaptureStatus['system_proxy'],
      reason: 'proxy settings point elsewhere',
    });
    const look = captureLook(s);
    expect(look.mismatched).toBe('system_proxy');
    expect(look.tag).toBe('外部修改');
    expect(look.help).toBe('proxy settings point elsewhere');
    expect(captureLook({ ...s, system_proxy: null }).tag).toBe('未生效');
    expect(captureLook({ ...s, actual: { tun: false } }).tag).toBe('无法读取');
  });

  it('puts TUN first and reads its observations', () => {
    const tun = { interface: 'utun9', interface_present: true, routes_missing: ['0.0.0.0/1'] };
    const s = status({
      desired: { system_proxy: true, tun: true },
      actual: { system_proxy: false, tun: false },
      tun: tun as CaptureStatus['tun'],
    });
    expect(captureLook(s).mismatched).toBe('tun');
    expect(captureLook(s).tag).toBe('路由缺失');
    expect(captureLook(s).help).toContain('缺少路由 0.0.0.0/1');
    expect(captureLook({ ...s, tun: { ...tun, interface_present: false } as CaptureStatus['tun'] }).tag).toBe(
      '网卡缺失',
    );
    expect(captureLook({ ...s, tun: null }).tag).toBe('TUN 未开');
    expect(captureLook({ ...s, desired: { tun: false }, actual: { tun: true } }).tag).toBe('TUN 未撤下');
  });

  it('labels the switches and external changes', () => {
    expect(captureLabel(true, true)).toBe('系统代理和 TUN');
    expect(captureLabel(false, false)).toBe('关');
    const drift = status({ actual: { system_proxy: false, tun: false } });
    expect(captureActivity(drift, false)).toBeNull();
    expect(captureActivity(drift, true)).toBe('系统代理被外部修改');
    expect(captureActivity(status(), true)).toBe('接管恢复一致：系统代理');
  });

  it('locks the switches when the App controls capture', () => {
    expect(captureLook(status({ platform_controlled: true })).locked).toBe(true);
  });
});
