<script lang="ts">
  import type { Snippet } from 'svelte';
  import Icon, { type IconName } from './Icon.svelte';

  interface Props {
    tone?: 'neutral' | 'accent' | 'ok' | 'overlay' | 'reject' | 'danger';
    size?: 'xs' | 'sm' | 'md';
    icon?: IconName;
    title?: string;
    children: Snippet;
  }
  let { tone = 'neutral', size = 'sm', icon, title, children }: Props = $props();
</script>

<span class="tag {tone} {size} num" {title}>
  {#if icon}<Icon name={icon} />{/if}
  {@render children()}
</span>

<style>
  .tag {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    flex: none;
    max-width: 100%;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .xs {
    height: 18px;
    padding: 0 6px;
    border-radius: 4px;
    font-size: var(--fs-11);
  }
  .sm {
    height: 20px;
    padding: 0 8px;
    border-radius: 10px;
    font-size: var(--fs-11);
  }
  .md {
    height: var(--h-small);
    padding: 0 10px;
    border-radius: 12px;
    font-size: var(--fs-12);
  }
  .neutral {
    background: var(--panel-raised2);
    color: var(--t3);
  }
  .accent {
    background: var(--accent-tint);
    color: var(--accent-text);
  }
  .ok {
    background: var(--ok-tint);
    color: var(--ok);
  }
  .overlay {
    background: var(--temporary-tint);
    color: var(--temporary);
  }
  .reject {
    background: var(--reject-tint);
    color: var(--reject);
  }
  .danger {
    background: var(--danger-tint);
    color: var(--danger);
  }
</style>
