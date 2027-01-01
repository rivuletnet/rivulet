import { tr } from './locale';
import type { NetworkIdentity } from './api/schema.gen';
import type { IconName } from './components/Icon.svelte';

export const KINDS: Record<NetworkIdentity['kind'], string> = {
  wifi: 'Wi-Fi',
  wired: tr('有线', 'Wired', 'Кабель'),
  cellular: tr('蜂窝', 'Cellular', 'Мобильная сеть'),
  other: tr('其他', 'Other', 'Другое'),
};

/**
 * A network's name: the user's or its Wi-Fi name as the kernel gives it, else its kind and
 * gateway in Chinese, such as 「Wi-Fi · 192.168.1.1」; another kind of interface by the
 * kernel's name (its interface).
 */
export function networkName(n: NetworkIdentity): string {
  if ((n.name_source ?? 'derived') !== 'derived') return n.name;
  if (n.kind === 'cellular') return KINDS.cellular;
  if (n.kind === 'other') return n.name;
  return n.gateway ? `${KINDS[n.kind]} · ${n.gateway}` : KINDS[n.kind];
}

/** A network's kind as an icon. */
export function networkIcon(kind: NetworkIdentity['kind'] | undefined): IconName {
  switch (kind) {
    case 'wifi':
    case 'cellular':
    case 'wired':
      return kind;
    default:
      return 'tailnet';
  }
}
