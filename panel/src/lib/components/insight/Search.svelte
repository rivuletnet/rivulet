<script lang="ts">
  import { tr } from '../../locale';

  import Icon from '../Icon.svelte';

  interface Props {
    value: string;
    label: string;
    phone?: boolean;
    autofocus?: boolean;
    onclose?: () => void;
  }
  let { value = $bindable(), label, phone = false, autofocus = false, onclose }: Props = $props();
  let input: HTMLInputElement | undefined = $state();
  $effect(() => {
    if (autofocus) input?.focus();
  });
</script>

<label class="search" class:phone>
  <Icon name="search" size={phone ? 18 : 15} />
  <span class="sr-only">{label}</span>
  <input
    bind:this={input}
    type="search"
    bind:value
    placeholder={label}
    autocapitalize="off"
    autocomplete="off"
    spellcheck="false"
    onkeydown={(e) => {
      if (e.key !== 'Escape') return;
      value = '';
      onclose?.();
    }}
  />
  {#if onclose}
    <button
      type="button"
      aria-label={tr('关闭搜索', 'Close search', 'Закрыть поиск')}
      onclick={() => {
        value = '';
        onclose();
      }}
    >
      <Icon name="close" size={16} />
    </button>
  {/if}
</label>

<style>
  .search {
    display: flex;
    flex: none;
    align-items: center;
    gap: 7px;
    width: 172px;
    height: var(--h-button);
    padding: 0 9px;
    border-radius: var(--r-control);
    background: var(--fill);
    color: var(--t3);
  }
  .search:focus-within {
    box-shadow: 0 0 0 1px var(--accent);
  }
  input {
    flex: 1;
    min-width: 0;
    border: 0;
    outline: 0;
    padding: 0;
    background: none;
    color: var(--t1);
    font-size: var(--fs-12);
  }
  /* The way out beside it empties it too. */
  input:has(~ button)::-webkit-search-cancel-button {
    display: none;
  }
  input::placeholder {
    color: var(--t3);
  }
  button {
    display: flex;
    padding: 6px;
    margin-right: -6px;
    border: 0;
    background: none;
    color: var(--t3);
  }
  .phone {
    width: 100%;
    height: 40px;
    border-radius: 10px;
  }
  .phone input {
    /* Smaller text makes a phone's browser zoom in. */
    font-size: 16px;
  }
</style>
