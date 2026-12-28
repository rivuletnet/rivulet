<script lang="ts" module>
  export interface MenuItem {
    value: string;
    label: string;
    detail?: string;
    /** Right-aligned text such as a latency. */
    aside?: string;
    asideTone?: 'ok' | 'reject' | 'danger' | 'muted';
    selected?: boolean;
    disabled?: boolean;
  }
</script>

<script lang="ts">
  import type { Snippet } from 'svelte';
  import { tick } from 'svelte';
  import Icon from './Icon.svelte';

  interface Props {
    items: MenuItem[];
    label: string;
    /** Heading shown above the items. */
    heading?: string;
    align?: 'start' | 'end';
    onselect: (value: string) => void;
    trigger: Snippet<[{ toggle: () => void; open: boolean; id: string }]>;
    footer?: Snippet;
  }
  let { items, label, heading, align = 'end', onselect, trigger, footer }: Props = $props();

  const id = `menu-${Math.random().toString(36).slice(2, 8)}`;
  let open = $state(false);
  let anchor: HTMLElement | undefined = $state();
  let list: HTMLElement | undefined = $state();
  let pos = $state({ top: 0, left: 0, width: 0, up: false });
  let active = $state(0);

  async function toggle() {
    open = !open;
    if (open) {
      place();
      active = Math.max(
        0,
        items.findIndex((i) => i.selected),
      );
      await tick();
      list?.querySelectorAll<HTMLElement>('[role="menuitemradio"]')[active]?.focus();
    }
  }

  function place() {
    const r = anchor?.getBoundingClientRect();
    if (!r) return;
    const width = Math.min(280, window.innerWidth - 32);
    let left = align === 'end' ? r.right - width : r.left;
    left = Math.max(16, Math.min(left, window.innerWidth - width - 16));
    const below = window.innerHeight - r.bottom;
    const up = below < 240 && r.top > below;
    pos = { top: up ? r.top - 6 : r.bottom + 6, left, width, up };
  }

  function close(refocus = true) {
    open = false;
    if (refocus) anchor?.querySelector<HTMLElement>('button')?.focus();
  }

  function choose(item: MenuItem) {
    if (item.disabled) return;
    close();
    onselect(item.value);
  }

  function onkeydown(e: KeyboardEvent) {
    const els = [...(list?.querySelectorAll<HTMLElement>('[role="menuitemradio"]') ?? [])];
    if (e.key === 'Escape') {
      e.preventDefault();
      close();
    } else if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      active = (active + (e.key === 'ArrowDown' ? 1 : -1) + els.length) % els.length;
      els[active]?.focus();
    } else if (e.key === 'Tab') {
      close(false);
    }
  }

  function outside(e: PointerEvent) {
    if (!open) return;
    const t = e.target as Node;
    if (list?.contains(t) || anchor?.contains(t)) return;
    close(false);
  }
</script>

<svelte:window onpointerdown={outside} onresize={() => open && place()} onscroll={() => open && place()} />

<span class="anchor" bind:this={anchor}>
  {@render trigger({ toggle, open, id })}
</span>

{#if open}
  <div
    class="menu"
    class:up={pos.up}
    style:top="{pos.top}px"
    style:left="{pos.left}px"
    style:width="{pos.width}px"
    bind:this={list}
    {id}
    role="menu"
    aria-label={label}
    tabindex="-1"
    {onkeydown}
  >
    {#if heading}<div class="heading">{heading}</div>{/if}
    {#each items as item, i (item.value)}
      <button
        type="button"
        role="menuitemradio"
        aria-checked={item.selected ?? false}
        disabled={item.disabled}
        tabindex={i === active ? 0 : -1}
        onclick={() => choose(item)}
        onfocus={() => (active = i)}
      >
        <span class="mark">
          {#if item.selected}<Icon name="check" />{/if}
        </span>
        <span class="text">
          <span class="ellipsis">{item.label}</span>
          {#if item.detail}<span class="detail ellipsis">{item.detail}</span>{/if}
        </span>
        {#if item.aside}<span class="aside num {item.asideTone ?? ''}">{item.aside}</span>{/if}
      </button>
    {/each}
    {#if footer}<div class="footer">{@render footer()}</div>{/if}
  </div>
{/if}

<style>
  .anchor {
    display: inline-flex;
  }
  .menu {
    position: fixed;
    z-index: 50;
    max-height: min(420px, 70vh);
    overflow-y: auto;
    padding: 4px;
    border-radius: 10px;
    background: var(--panel-raised2);
    border: 1px solid var(--panel-line-strong);
    box-shadow: var(--shadow-pop);
  }
  .menu.up {
    transform: translateY(-100%);
  }
  .heading {
    padding: 6px 8px 4px;
    font-size: var(--fs-11);
    line-height: 14px;
    color: var(--t4);
  }
  button {
    display: grid;
    grid-template-columns: 16px minmax(0, 1fr) auto;
    align-items: center;
    column-gap: 8px;
    width: 100%;
    min-height: 32px;
    padding: 4px 8px;
    border: 0;
    border-radius: var(--r-small);
    background: transparent;
    color: var(--t1);
    font-size: var(--fs-13);
    text-align: left;
  }
  button:hover:not(:disabled),
  button:focus-visible {
    background: var(--panel-selected);
    outline: none;
  }
  button:disabled {
    color: var(--t4);
  }
  .mark {
    color: var(--accent-text);
  }
  .text {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
  .detail {
    font-size: var(--fs-11);
    line-height: 14px;
    color: var(--t4);
  }
  .aside {
    font-size: var(--fs-12);
    color: var(--t3);
  }
  .aside.ok {
    color: var(--t2);
  }
  .aside.reject {
    color: var(--reject);
  }
  .aside.danger {
    color: var(--danger);
  }
  .aside.muted {
    color: var(--t4);
  }
  .footer {
    border-top: 1px solid var(--line);
    margin-top: 4px;
    padding: 6px 8px 4px;
    font-size: var(--fs-11);
    line-height: 14px;
    color: var(--t4);
  }
  @media (max-width: 760px) {
    button {
      min-height: 44px;
      font-size: var(--fs-14);
    }
  }
</style>
