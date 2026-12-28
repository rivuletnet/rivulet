import { describe, expect, it } from 'vitest';
import type { GroupStatus, RuntimeState } from './api/schema.gen';
import { autoLine, expanded, groupNames, groupSwitchText, importedNodes, isAuto, membersOf } from './groups';

const auto: GroupStatus = {
  kind: 'urltest',
  manual: false,
  members: ['airport/1', '香港 02'],
  tcp: 'airport/1',
  udp: '香港 02',
  in_use: true,
  last_probe_ms: 1_000_000 - 120_000,
};

const state: RuntimeState = {
  mode: 'rule',
  components: [],
  selectors: {},
  latency: {},
  groups: {
    pick: {
      ...auto,
      members: ['a', 'b'],
      subscriptions: [
        { name: 'airport', at: 1 },
        { name: 'other', at: 2 },
      ],
    },
  },
  subscriptions: {
    airport: [
      { name: 'airport/1', label: '东京 01', protocol: 'trojan' },
      { name: 'airport/香港 01', protocol: 'vless' },
    ],
    other: [{ name: 'other/1', protocol: 'trojan' }],
  },
};
const names = importedNodes(state);
const name = (tag: string) => names.get(tag)?.shown ?? tag;

describe('groups', () => {
  it('names the nodes of whole subscriptions where they stand', () => {
    expect(expanded(state).groups?.pick?.members).toEqual([
      'a',
      'airport/1',
      'airport/香港 01',
      'b',
      'other/1',
    ]);
    expect(name('airport/香港 01')).toBe('香港 01');
  });

  it('tells automatic groups and member names apart', () => {
    expect(isAuto(auto)).toBe(true);
    expect(isAuto({ ...auto, kind: 'selector', manual: true })).toBe(false);
    expect(isAuto(undefined)).toBe(false);
    expect(name('airport/1')).toBe('东京 01');
    expect(name('香港 02')).toBe('香港 02');
  });

  it('prefers the members the kernel runs', () => {
    expect(membersOf(auto, ['a'])).toEqual(['airport/1', '香港 02']);
    expect(membersOf(undefined, ['a'])).toEqual(['a']);
    expect(groupNames(['手选', '自动'], { 自动: auto, airport: auto })).toEqual(['手选', '自动', 'airport']);
  });

  it('shows what an automatic group uses and when it probed', () => {
    expect(autoLine(auto, 1_000_000, name)).toEqual({
      tcp: '东京 01',
      udp: '香港 02',
      probe: '探测于 2 分钟前',
      inUse: true,
    });
    const same = autoLine(
      { ...auto, udp: 'airport/1', tcp: 'airport/1', last_probe_ms: null },
      1_000_000,
      name,
    );
    expect(same.udp).toBeNull();
    expect(same.probe).toBe('还没探测');
    expect(autoLine({ ...auto, tcp: null }, 1_000_000, name).tcp).toBe('—');
  });

  it('describes a switch', () => {
    const s = {
      group: '自动',
      network: 'tcp',
      member: 'airport/1',
      previous: null,
      reason: 'failure',
    } as const;
    expect(groupSwitchText(s, name)).toBe('自动 的 TCP 换到 东京 01（原节点失败）');
    expect(groupSwitchText({ ...s, network: 'udp', member: null, reason: 'probe' }, name)).toBe(
      '没有可用的 UDP 节点，未自动直连 · 自动',
    );
  });
});
