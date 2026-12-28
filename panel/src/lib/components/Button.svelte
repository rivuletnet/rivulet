<script lang="ts">
  import type { Snippet } from 'svelte';
  import Icon, { type IconName } from './Icon.svelte';

  interface Props {
    variant?: 'primary' | 'secondary' | 'ghost' | 'danger' | 'link';
    size?: 'sm' | 'md' | 'lg';
    icon?: IconName;
    href?: string;
    /** Opens `href` in a new window, without handing it this page. */
    external?: boolean;
    type?: 'button' | 'submit';
    disabled?: boolean;
    title?: string;
    label?: string;
    full?: boolean;
    onclick?: (e: MouseEvent) => void;
    children?: Snippet;
  }
  let {
    variant = 'secondary',
    size = 'md',
    icon,
    href,
    external = false,
    type = 'button',
    disabled = false,
    title,
    label,
    full = false,
    onclick,
    children,
  }: Props = $props();
</script>

{#if href}
  <a
    class="btn {variant} {size}"
    class:full
    class:icon-only={!children}
    {href}
    {title}
    aria-label={label}
    target={external ? '_blank' : undefined}
    rel={external ? 'noopener noreferrer' : undefined}
  >
    {#if icon}<Icon name={icon} />{/if}
    {#if children}<span>{@render children()}</span>{/if}
  </a>
{:else}
  <button
    class="btn {variant} {size}"
    class:full
    class:icon-only={!children}
    {type}
    {disabled}
    {title}
    aria-label={label}
    {onclick}
  >
    {#if icon}<Icon name={icon} />{/if}
    {#if children}<span>{@render children()}</span>{/if}
  </button>
{/if}

<style>
  .btn {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 6px;
    flex: none;
    height: var(--h-button);
    padding: 0 12px;
    border: 0;
    border-radius: var(--r-control);
    font-size: var(--fs-13);
    line-height: 16px;
    white-space: nowrap;
    text-decoration: none;
    transition:
      background-color 0.12s,
      color 0.12s;
  }
  .btn:hover {
    text-decoration: none;
  }
  .sm {
    height: var(--h-small);
    padding: 0 8px;
    border-radius: var(--r-small);
    font-size: var(--fs-12);
    gap: 4px;
  }
  .lg {
    height: var(--h-button-lg);
    padding: 0 14px;
  }
  .icon-only {
    padding: 0;
    width: var(--h-button);
  }
  .icon-only.sm {
    width: var(--h-small);
  }
  .icon-only.lg {
    width: var(--h-button-lg);
  }
  .full {
    width: 100%;
  }
  .primary {
    background: var(--accent);
    color: var(--on-accent);
    font-weight: 500;
  }
  .primary:hover:not(:disabled) {
    background: color-mix(in srgb, var(--accent) 88%, var(--on-accent));
  }
  .secondary {
    background: var(--panel-raised2);
    color: var(--t1);
  }
  .secondary:hover:not(:disabled) {
    background: var(--panel-selected);
  }
  .ghost {
    background: transparent;
    color: var(--t3);
  }
  .ghost:hover:not(:disabled) {
    background: var(--panel-raised2);
    color: var(--t1);
  }
  .danger {
    background: var(--danger-tint);
    color: var(--danger);
  }
  .danger:hover:not(:disabled) {
    background: var(--danger-tint-strong);
  }
  .link {
    background: transparent;
    color: var(--accent-text);
    padding: 0 6px;
  }
  .link:hover:not(:disabled) {
    background: var(--accent-tint-weak);
  }
  .btn:disabled {
    opacity: 0.45;
  }
  @media (max-width: 760px) {
    .lg {
      height: 44px;
      border-radius: var(--r-card);
      font-size: var(--fs-14);
    }
  }
</style>
