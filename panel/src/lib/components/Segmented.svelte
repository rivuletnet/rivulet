<script lang="ts" generics="T extends string">
  interface Option {
    value: T;
    label: string;
    accessible?: string;
    count?: number | string;
    /** Whether the count is of something wrong. */
    alarm?: boolean;
  }
  interface Props {
    options: Option[];
    value: T;
    label: string;
    size?: 'sm' | 'md' | 'lg';
    full?: boolean;
    disabled?: boolean;
    onchange?: (value: T) => void;
  }
  let {
    options,
    value = $bindable(),
    label,
    size = 'md',
    full = false,
    disabled = false,
    onchange,
  }: Props = $props();

  let buttons: HTMLButtonElement[] = $state([]);

  function pick(v: T) {
    if (disabled || v === value) return;
    value = v;
    onchange?.(v);
  }

  function onkeydown(e: KeyboardEvent, i: number) {
    const step =
      e.key === 'ArrowRight' || e.key === 'ArrowDown'
        ? 1
        : e.key === 'ArrowLeft' || e.key === 'ArrowUp'
          ? -1
          : 0;
    if (!step) return;
    e.preventDefault();
    const next = (i + step + options.length) % options.length;
    const o = options[next];
    if (o) {
      pick(o.value);
      buttons[next]?.focus();
    }
  }
</script>

<div class="seg {size}" class:full role="radiogroup" aria-label={label} aria-disabled={disabled}>
  {#each options as o, i (o.value)}
    <button
      bind:this={buttons[i]}
      type="button"
      role="radio"
      aria-label={o.accessible}
      aria-checked={o.value === value}
      tabindex={o.value === value ? 0 : -1}
      {disabled}
      onclick={() => pick(o.value)}
      onkeydown={(e) => onkeydown(e, i)}
    >
      {o.label}
      {#if o.count !== undefined}
        <span class="count num" class:alarm={o.alarm}>{o.count}</span>
      {/if}
    </button>
  {/each}
</div>

<style>
  .seg {
    display: inline-flex;
    flex: none;
    padding: 2px;
    border-radius: var(--r-control);
    background: var(--panel-raised);
    border: 1px solid var(--line);
  }
  .full {
    display: grid;
    grid-auto-columns: auto;
    grid-auto-flow: column;
    width: 100%;
  }
  .full button {
    min-width: 0;
    padding-inline: 4px;
  }
  button {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 6px;
    height: 24px;
    min-width: 52px;
    padding: 0 12px;
    border: 0;
    border-radius: var(--r-small);
    background: transparent;
    color: var(--t3);
    font-size: var(--fs-12);
    white-space: nowrap;
  }
  button:hover:not([aria-checked='true']):not(:disabled) {
    color: var(--t1);
  }
  button[aria-checked='true'] {
    background: var(--panel-selected);
    color: var(--t1);
    font-weight: 500;
    box-shadow: var(--shadow-knob);
  }
  .count {
    font-weight: 400;
    color: var(--t3);
  }
  .count.alarm {
    color: var(--danger);
  }
  .sm {
    border: 0;
    background: var(--panel-raised2);
    border-radius: 7px;
  }
  .sm button {
    height: 20px;
    min-width: 0;
    padding: 0 8px;
    border-radius: 5px;
    font-size: var(--fs-11);
  }
  .lg button {
    height: 30px;
    font-size: var(--fs-13);
    border-radius: 7px;
  }
  .lg {
    border-radius: 9px;
  }
  @media (max-width: 760px) {
    .sm button {
      height: 24px;
      padding: 0 10px;
      font-size: var(--fs-12);
    }
  }
</style>
