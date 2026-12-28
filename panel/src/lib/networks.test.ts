import { describe, expect, it } from 'vitest';
import { networkIcon, networkName } from './networks';

describe('networkName', () => {
  it('takes the kernel’s name from the user or the Wi-Fi name', () => {
    expect(networkName({ id: 'a', kind: 'wifi', name: '家里', name_source: 'user' })).toBe('家里');
    expect(networkName({ id: 'a', kind: 'wifi', name: 'home-5g', name_source: 'wifi' })).toBe('home-5g');
  });

  it('builds a derived name in Chinese', () => {
    const wifi = { id: 'a', kind: 'wifi', name: 'Wi-Fi · 192.168.1.1', gateway: '192.168.1.1' } as const;
    expect(networkName(wifi)).toBe('Wi-Fi · 192.168.1.1');
    expect(networkName({ ...wifi, kind: 'wired', name_source: 'derived' })).toBe('有线 · 192.168.1.1');
    expect(networkName({ id: 'c', kind: 'cellular', name: 'Cellular' })).toBe('蜂窝');
    expect(networkName({ id: 'o', kind: 'other', name: 'utun4' })).toBe('utun4');
  });

  it('has an icon for each kind', () => {
    expect(networkIcon('cellular')).toBe('cellular');
    expect(networkIcon('wired')).toBe('wired');
    expect(networkIcon(undefined)).not.toBe('wifi');
  });
});
