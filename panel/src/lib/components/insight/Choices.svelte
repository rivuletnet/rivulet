<script lang="ts" generics="T extends string">
  // One of a few, a line each, in a phone's sheet.
  import Icon from '../Icon.svelte';

  interface Props {
    title: string;
    items: readonly { value: T; label: string }[];
    value: T;
    onpick: (v: T) => void;
  }
  let { title, items, value, onpick }: Props = $props();
</script>

<h3>{title}</h3>
<div role="radiogroup" aria-label={title}>
  {#each items as i (i.value)}
    <button type="button" role="radio" aria-checked={i.value === value} onclick={() => onpick(i.value)}>
      {i.label}
      {#if i.value === value}<Icon name="check" size={18} />{/if}
    </button>
  {/each}
</div>

<style>
  h3 {
    margin: 14px 0 2px;
    font-size: var(--fs-13);
    line-height: 18px;
    font-weight: 500;
    color: var(--t3);
  }
  button {
    display: flex;
    align-items: center;
    justify-content: space-between;
    width: 100%;
    height: 44px;
    padding: 0;
    border: 0;
    border-bottom: 1px solid var(--line);
    background: none;
    font-size: 15px;
  }
  button :global(svg) {
    color: var(--accent-text);
  }
</style>
