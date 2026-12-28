import { describe, expect, it } from 'vitest';
import { phrase, reasonText } from './reasons';
import * as text from './text.gen';

describe('reason codes in Chinese', () => {
  it('reads a code without its params as the parts that need none', () => {
    for (const code of Object.keys(text.reason).filter((k) => !k.includes('/'))) {
      const shown = phrase(code, null);
      expect(shown ?? '', code).not.toMatch(/undefined|\{/);
    }
    expect(phrase('dns.timeout', null)).toBe('DNS 超时');
    expect(phrase('flow.relay_failed', null)).toBe('转发出错');
    expect(phrase('download.status', null)).toBe('状态码异常');
  });

  it('fills in params as the table says the client works them out', () => {
    expect(phrase('rpc.generation_conflict', { current_generation: 45 })).toBe('配置已更新');
    expect(phrase('latency.timeout', { stage: 'tls', timeout_ms: 1500 })).toBe('握手超时 · 1.5 s');
    expect(phrase('latency.timeout', { stage: 'tls', timeout_ms: 'soon' })).toBe('握手超时');
    expect(phrase('route.rule_rejected', { rule: 3, rule_name: 'ads' })).toBe('规则拦截 · #4 ads');
    expect(phrase('route.rule_rejected', {})).toBe('规则拦截 · 默认');
    expect(phrase('download.too_large', { limit_bytes: 5_000_000 })).toBe('文件太大 · 上限 5.00 MB');
    expect(phrase('flow.relay_failed', { peer: 'app', side: 'upload', io_kind: 'broken pipe' })).toBe(
      'App 端 · 上传 · 连接已断',
    );
    expect(phrase('route.family_unavailable', { action: 'ipv4_only' })).toBe(
      '这条路径的 IPv6 不通 · 只拨 IPv4',
    );
    expect(phrase('dns.rejected', { method: 'drop' })).toBe('DNS 规则拦截（丢弃）');
    expect(phrase('config.tun_address', { route_table_visible: false })).toBe(
      '设备不提供路由表，使用首个候选段',
    );
    expect(phrase('route.mtu_clamped', { observation: 7 })).toBe('缩小了分段（这条路径大包不通）');
    expect(
      phrase('service.handover_incompatible', { running_handover_version: 1, new_handover_version: 2 }),
    ).toBe('交接版本不同 · 1 → 2');
    expect(phrase('config.device_identity_missing', { fields: ['a', 'b'] })).toBe(
      '这台设备上不生效 · 缺 a、b',
    );
  });

  it('says when an offline device was last seen, if anyone knows', () => {
    const at = new Date(2026, 11, 21, 8, 14).getTime();
    expect(phrase('tailscale.peer_offline', { device: 'nas', last_seen_ms: at })).toBe(
      'nas 离线 · 上次在线 12月21日 08:14',
    );
    expect(phrase('tailscale.peer_offline', { device: 'nas', last_seen_ms: null })).toBe('nas 离线');
  });

  it("shows the kernel's English for a code it does not know or no code", () => {
    expect(phrase('future.code', {})).toBeUndefined();
    expect(reasonText('future.code', {}, 'kernel words')).toBe('kernel words');
    expect(reasonText(null, null, 'kernel words')).toBe('kernel words');
    expect(reasonText('outbound.timeout', null, 'kernel words')).toBe('出站超时');
  });
});
