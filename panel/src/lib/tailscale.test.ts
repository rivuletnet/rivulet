import { describe, expect, it } from 'vitest';
import type { TailscalePeer, TailscaleStatus } from './api/schema.gen';
import {
  applyUpdate,
  errorLabel,
  matchesPeer,
  pathLabel,
  shortName,
  sortPeers,
  stateTone,
  summarize,
  taildropLine,
} from './tailscale';

const peer = (over: Partial<TailscalePeer>): TailscalePeer => ({
  id: over.name ?? 'nas',
  hostname: 'nas',
  name: 'nas.example.ts.net',
  addresses: ['100.64.0.2'],
  exit_node: false,
  path: 'idle',
  subnets_accepted: true,
  ...over,
});

const status = (over: Partial<TailscaleStatus>): TailscaleStatus => ({
  name: 'ts',
  state: 'running',
  ...over,
});

describe('tailscale', () => {
  it('labels how packets travel', () => {
    expect(pathLabel(peer({ path: 'relay', relay: 'tyo' }))).toBe('中继 · tyo');
    expect(pathLabel(peer({ path: 'relay' }))).toBe('中继');
    expect(pathLabel(peer({ path: 'direct' }))).toBe('直连');
    expect(pathLabel(peer({}))).toBe('空闲');
  });

  it('puts online peers first, then by name', () => {
    const list = sortPeers([
      peer({ name: 'b', online: false }),
      peer({ name: 'c', online: true }),
      peer({ name: 'a', online: true }),
    ]);
    expect(list.map((p) => p.name)).toEqual(['a', 'c', 'b']);
  });

  it('searches names, addresses, subnets and tags', () => {
    const p = peer({ subnets: ['192.168.50.0/24'], tags: ['tag:server'] });
    expect(matchesPeer(p, '192.168.50')).toBe(true);
    expect(matchesPeer(p, 'SERVER')).toBe(true);
    expect(matchesPeer(p, '100.64.0.2')).toBe(true);
    expect(matchesPeer(p, 'router')).toBe(false);
  });

  it('names errors by category, detail or not', () => {
    expect(errorLabel('control: connection refused')).toBe('连不上控制服务器');
    expect(errorLabel('relay')).toBe('DERP 中继出错');
    expect(errorLabel('something')).toBe('something');
  });

  it('shortens MagicDNS names by the tailnet suffix', () => {
    expect(shortName('nas.example.ts.net', 'example.ts.net')).toBe('nas');
    expect(shortName('nas.other.net', 'example.ts.net')).toBe('nas.other.net');
  });

  it('applies events that list only the changed peers', () => {
    const before = status({ peers: [peer({ name: 'a' }), peer({ name: 'b' })] });
    const merged = applyUpdate(before, {
      name: 'ts',
      state: 'running',
      peers: [peer({ name: 'c' }), peer({ name: 'a', online: true })],
      removed: ['b'],
    });
    expect(merged.peers?.map((p) => [p.name, p.online ?? null])).toEqual([
      ['a', true],
      ['c', null],
    ]);
    const replaced = applyUpdate(before, { name: 'ts', state: 'starting', complete: true, peers: [] });
    expect(replaced).toEqual({ name: 'ts', state: 'starting', peers: [] });
  });

  it('summarizes endpoints by the one that needs attention most', () => {
    expect(summarize([])).toBeNull();
    const running = status({ peers: [peer({ online: true }), peer({ name: 'x', online: false })] });
    expect(summarize([running])).toMatchObject({ tone: 'ok', label: '运行中', online: 1, peers: 2 });
    const waiting = status({ name: 'lab', state: 'needs_login' });
    expect(summarize([running, waiting])).toMatchObject({ tone: 'overlay', label: '需要登录', endpoints: 2 });
    const broken = status({ name: 'x', error: 'control' });
    expect(stateTone(broken)).toBe('danger');
    expect(summarize([running, waiting, broken])?.label).toBe('连不上控制服务器');
  });
});

describe('taildropLine', () => {
  it('says where files are and how to take them', () => {
    expect(taildropLine({ enabled: false, waiting: 0, to_directory: false })).toContain('没有');
    expect(taildropLine({ enabled: true, waiting: 2, to_directory: false })).toContain('2 个文件');
    expect(taildropLine({ enabled: true, waiting: 0, to_directory: true })).toContain('taildrop_directory');
    expect(taildropLine({ enabled: true, waiting: 0, to_directory: false })).toBe('收件箱是空的');
  });
});
