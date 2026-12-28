import type { Page } from '../stores/router.svelte';
import type { IconName } from './Icon.svelte';

export const NAV_ICONS: Record<Page, IconName> = {
  overview: 'overview',
  nodes: 'nodes',
  tailscale: 'tailnet',
  insight: 'pulse',
  rules: 'rules',
  config: 'config',
  logs: 'logs',
  device: 'device',
};
