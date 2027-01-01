<script lang="ts">
  import { tr } from '../locale';

  // A list of short values typed one after another: Enter, a comma or a space adds what
  // was typed as a chip, Backspace in an empty field takes the last one back.
  interface Props {
    values: string[];
    label: string;
    placeholder?: string;
    /** Values offered while typing, such as rule-set tags. */
    suggestions?: string[];
    mono?: boolean;
    literal?: boolean;
    onpending?: (pending: boolean) => void;
    onchange?: (values: string[]) => void;
  }
  let {
    values = $bindable(),
    label,
    placeholder = '',
    suggestions = [],
    mono = false,
    literal = false,
    onpending,
    onchange,
  }: Props = $props();

  let text = $state('');
  let input: HTMLInputElement | undefined = $state();
  const id = `chips-${Math.random().toString(36).slice(2, 8)}`;

  function set(next: string[]) {
    values = next;
    onchange?.(next);
  }

  function commit() {
    const parts = (literal ? [text] : text.split(/[\s,，、]+/))
      .filter(Boolean)
      .filter((s) => !values.includes(s));
    if (input) input.value = '';
    text = '';
    onpending?.(false);
    if (parts.length) set([...values, ...parts]);
  }

  function onkeydown(e: KeyboardEvent) {
    if (e.isComposing) return;
    if (e.key === 'Enter' || (!literal && (e.key === ',' || (e.key === ' ' && text.trim())))) {
      e.preventDefault();
      commit();
    } else if (e.key === 'Backspace' && !text && values.length) {
      e.preventDefault();
      text = values.at(-1) ?? '';
      onpending?.(!!text);
      set(values.slice(0, -1));
    }
  }

  let offered = $derived(suggestions.filter((s) => !values.includes(s)));
</script>

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
<div class="chips" class:mono onclick={() => input?.focus()}>
  {#each values as v, i (v)}
    <span class="chip">
      <span class="ellipsis">{v}</span>
      <button
        type="button"
        aria-label={tr('去掉 $1', 'Remove $1', 'Убрать $1', v)}
        onclick={(e) => {
          e.stopPropagation();
          set(values.filter((_, j) => j !== i));
        }}
      >
        ×
      </button>
    </span>
  {/each}
  <input
    bind:this={input}
    value={text}
    aria-label={label}
    placeholder={values.length ? '' : placeholder}
    list={offered.length ? id : undefined}
    autocapitalize="off"
    autocomplete="off"
    spellcheck="false"
    {onkeydown}
    onblur={commit}
    oninput={(e) => {
      text = e.currentTarget.value;
      onpending?.(!!text);
      // A suggestion picked from the list arrives whole.
      if (e instanceof InputEvent && e.inputType === 'insertReplacementText' && offered.includes(text))
        commit();
    }}
  />
  {#if offered.length}
    <datalist {id}>
      {#each offered as s (s)}<option value={s}></option>{/each}
    </datalist>
  {/if}
</div>

<style>
  .chips {
    min-height: 30px;
    min-width: 0;
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px;
    padding: 3px 6px;
    border-radius: var(--r-control);
    background: var(--panel-raised);
    border: 1px solid var(--line);
    cursor: text;
  }
  .chips:focus-within {
    border-color: var(--accent);
  }
  .chip {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    max-width: 100%;
    height: 22px;
    padding: 0 2px 0 7px;
    border-radius: var(--r-small);
    background: var(--panel-raised2);
    color: var(--t2);
    font-size: var(--fs-12);
  }
  .mono .chip,
  .mono input {
    font-family: var(--mono);
  }
  .chip button {
    width: 18px;
    height: 18px;
    border: 0;
    border-radius: 4px;
    background: none;
    color: var(--t4);
    font: inherit;
    cursor: pointer;
    line-height: 1;
  }
  .chip button:hover {
    color: var(--t1);
    background: var(--panel-selected);
  }
  input {
    flex: 1;
    min-width: 48px;
    height: 22px;
    border: 0;
    outline: 0;
    background: none;
    color: var(--t1);
    font: inherit;
    font-size: var(--fs-12);
  }
  input::placeholder {
    color: var(--t4);
  }
</style>
