import { tr } from '../locale';
import type { MenuItem } from '../components/Menu.svelte';
import type { AppState } from '../stores/app.svelte';
import { networkName } from '../networks';

export const ALL_NETWORKS = tr('全部网络', 'All networks', 'Все сети');

/** The network in use, or all of them. */
export const networkScopes = (app: AppState, everywhere: boolean): MenuItem[] =>
  app.info?.network
    ? [
        { value: 'here', label: networkName(app.info.network), selected: !everywhere },
        { value: '', label: ALL_NETWORKS, selected: everywhere },
      ]
    : [{ value: '', label: ALL_NETWORKS, selected: true }];

/** All of them, or one the kernel remembers. */
export const everyNetwork = (app: AppState, chosen: string | null): MenuItem[] => [
  { value: '', label: ALL_NETWORKS, selected: chosen === null },
  ...[...app.networks.values()].map((n) => ({
    value: n.id,
    label: networkName(n),
    selected: n.id === chosen,
  })),
];
