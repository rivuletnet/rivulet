<script lang="ts">
  // A choice that shows what is chosen: `家里 ⌄`.
  import Icon from '../Icon.svelte';
  import Menu, { type MenuItem } from '../Menu.svelte';

  interface Props {
    label: string;
    items: MenuItem[];
    onselect: (value: string) => void;
  }
  let { label, items, onselect }: Props = $props();
</script>

<Menu {items} {label} {onselect}>
  {#snippet trigger({ toggle, open, id })}
    <button type="button" onclick={toggle} aria-label={label} aria-expanded={open} aria-controls={id}>
      <span class="ellipsis num">{items.find((i) => i.selected)?.label ?? label}</span>
      <Icon name="chevron-down" size={12} />
    </button>
  {/snippet}
</Menu>

<style>
  button {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    max-width: 180px;
    height: 26px;
    padding: 0 6px;
    border: 0;
    border-radius: var(--r-small);
    background: none;
    color: var(--t2);
    font-size: var(--fs-12);
  }
  button:hover {
    background: var(--fill);
    color: var(--t1);
  }
</style>
