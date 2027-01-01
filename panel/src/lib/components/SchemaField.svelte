<script lang="ts">
  import { tr } from '../locale';

  // One field of a form generated from the configuration schema: a list of choices, a
  // switch, a number, text, a masked secret with a button to show it, a list of names, a
  // choice of outbound, nested settings (`tls`) as their own fields, or JSON for anything
  // else. An empty optional field is removed rather than written as "".
  import { choiceLabel, inputKind, type FieldSpec } from '../catalog';
  import { plain, type SchemaIndex } from '../schema';
  import ChipsInput from './ChipsInput.svelte';
  import SchemaField from './SchemaField.svelte';

  type Obj = Record<string, unknown>;
  const isObj = (v: unknown): v is Obj => typeof v === 'object' && v !== null && !Array.isArray(v);

  interface Props {
    field: FieldSpec;
    value: unknown;
    index: SchemaIndex | null;
    /** The fields of nested settings, when the field is an object of them. */
    subfields?: FieldSpec[];
    /** Outbound tags a reference field can name. */
    references?: string[];
    placeholder?: string | undefined;
    onchange: (value: unknown) => void;
  }
  let { field, value, index, subfields = [], references = [], placeholder, onchange }: Props = $props();

  const id = `sf-${Math.random().toString(36).slice(2, 8)}`;
  let shown = $state(false);
  let jsonError = $state('');

  let k = $derived(
    index ? inputKind(index, field.schema, field.secret) : { kind: 'json' as const, choices: [], titles: {} },
  );
  /** A switch over a value that is not a boolean (`udp_over_tcp` as an object) is edited as JSON. */
  let kind = $derived(
    k.kind === 'bool' && value !== undefined && typeof value !== 'boolean' ? ('json' as const) : k.kind,
  );
  let hint = $derived(
    field.default !== undefined && field.default !== null && !isObj(field.default)
      ? tr('默认 $1', 'Default: $1', 'По умолчанию: $1', choiceLabel(k.titles, field.default))
      : '',
  );

  function text(v: string) {
    onchange(v === '' && !field.required ? undefined : v);
  }
  function setSub(name: string, v: unknown) {
    const next: Obj = Object.fromEntries(
      Object.entries(isObj(value) ? value : {}).filter(([k]) => k !== name),
    );
    if (v !== undefined) next[name] = v;
    onchange(Object.keys(next).length ? next : undefined);
  }
</script>

{#if subfields.length}
  <fieldset class="group">
    <legend title={plain(field.description)}>{field.title}</legend>
    {#each subfields as f (f.name)}
      <SchemaField
        field={f}
        value={isObj(value) ? value[f.name] : undefined}
        {index}
        {references}
        onchange={(v) => setSub(f.name, v)}
      />
    {/each}
  </fieldset>
{:else if kind === 'bool'}
  <label class="check" title={plain(field.description)}>
    <input
      type="checkbox"
      checked={value === undefined ? field.default === true : value === true}
      onchange={(e) => onchange(e.currentTarget.checked)}
    />
    {field.title}{#if hint}<span class="default">{tr('（$1）', ' ($1)', ' ($1)', hint)}</span>{/if}
  </label>
{:else}
  <div class="field">
    <label class="label" for={id} title={plain(field.description)}>
      {field.title}{#if field.required}<span class="req" aria-label={tr('必填', 'Required', 'Обязательно')}>
          *
        </span>{/if}
    </label>
    {#if kind === 'select'}
      <select
        {id}
        value={value === undefined ? '' : JSON.stringify(value)}
        onchange={(e) =>
          onchange(e.currentTarget.value === '' ? undefined : JSON.parse(e.currentTarget.value))}
      >
        {#if !field.required || value === undefined}
          <option value="">
            {hint ||
              (field.required ? tr('选择…', 'Choose…', 'Выбрать…') : tr('不设置', 'Unset', 'Не задавать'))}
          </option>
        {/if}
        {#each k.choices as c (JSON.stringify(c))}<option value={JSON.stringify(c)}>
            {choiceLabel(k.titles, c)}
          </option>{/each}
      </select>
    {:else if field.reference && kind === 'string'}
      <select
        {id}
        value={typeof value === 'string' ? value : ''}
        onchange={(e) => text(e.currentTarget.value)}
      >
        <option value="">
          {tr('不经过别的出站', 'No intermediate outbound', 'Без промежуточного выхода')}
        </option>
        {#each references as t (t)}<option value={t}>{t}</option>{/each}
        {#if typeof value === 'string' && value && !references.includes(value)}
          <option {value}>{value}</option>
        {/if}
      </select>
    {:else if kind === 'int'}
      <input
        {id}
        class="mono num"
        inputmode="numeric"
        placeholder={placeholder ?? (hint ? String(field.default) : undefined)}
        value={value === undefined ? '' : String(value)}
        oninput={(e) => {
          const v = e.currentTarget.value.trim();
          onchange(v === '' ? undefined : Number.isFinite(Number(v)) ? Number(v) : v);
        }}
      />
    {:else if kind === 'string' || kind === 'secret'}
      <span class="secret">
        <input
          {id}
          class="mono"
          type={kind === 'secret' && !shown ? 'password' : 'text'}
          autocomplete={kind === 'secret' ? 'new-password' : 'off'}
          autocapitalize="off"
          spellcheck="false"
          placeholder={placeholder ?? (hint ? String(field.default) : '')}
          value={typeof value === 'string' ? value : value === undefined ? '' : JSON.stringify(value)}
          oninput={(e) => text(e.currentTarget.value)}
        />
        {#if kind === 'secret'}
          <button
            type="button"
            class="show"
            aria-pressed={shown}
            aria-label={shown
              ? tr('隐藏$1', 'Hide $1', 'Скрыть $1', field.title)
              : tr('显示$1', 'Show $1', 'Показать $1', field.title)}
            onclick={() => (shown = !shown)}
          >
            {shown ? tr('隐藏', 'Hide', 'Скрыть') : tr('显示', 'Show', 'Показать')}
          </button>
        {/if}
      </span>
    {:else if kind === 'list'}
      <ChipsInput
        values={Array.isArray(value) ? value.map(String) : typeof value === 'string' ? [value] : []}
        label={field.title}
        mono
        suggestions={field.reference ? references : []}
        onchange={(v) => onchange(v.length ? v : undefined)}
      />
    {:else}
      <textarea
        {id}
        class="mono json"
        rows="3"
        spellcheck="false"
        value={value === undefined ? '' : JSON.stringify(value, null, 2)}
        onchange={(e) => {
          const t = e.currentTarget.value.trim();
          if (!t) {
            jsonError = '';
            onchange(undefined);
            return;
          }
          try {
            onchange(JSON.parse(t));
            jsonError = '';
          } catch {
            jsonError = tr('不是合法的 JSON', 'Invalid JSON', 'Неверный JSON');
          }
        }}></textarea>
      {#if jsonError}<span class="bad">{jsonError}</span>{/if}
    {/if}
  </div>
{/if}

<style>
  .field,
  .group {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
  .group {
    gap: 10px;
    margin: 0;
    padding: 10px 12px 12px;
    border: 1px solid var(--line);
    border-radius: 10px;
  }
  legend {
    padding: 0 4px;
    color: var(--t3);
    font-size: var(--fs-11);
  }
  .label {
    display: block;
    color: var(--t3);
    font-size: var(--fs-11);
    margin-bottom: 6px;
  }
  .req {
    color: var(--reject);
    margin-left: 2px;
  }
  .default {
    color: var(--t4);
  }
  input:not([type='checkbox']),
  select,
  textarea {
    height: 30px;
    min-width: 0;
    width: 100%;
    box-sizing: border-box;
    border-radius: var(--r-control);
    background: var(--panel-raised);
    border: 1px solid var(--line);
    color: var(--t1);
    padding: 0 10px;
    font: inherit;
    font-size: var(--fs-13);
  }
  textarea {
    height: auto;
    padding: 6px 8px;
    resize: vertical;
  }
  input:focus,
  select:focus,
  textarea:focus {
    outline: none;
    border-color: var(--accent);
  }
  .mono {
    font-family: var(--mono);
    font-size: var(--fs-12) !important;
  }
  .secret {
    display: flex;
    gap: 6px;
    min-width: 0;
  }
  .show {
    flex: none;
    border: 1px solid var(--line);
    border-radius: var(--r-control);
    background: none;
    color: var(--t3);
    font: inherit;
    font-size: var(--fs-11);
    padding: 0 8px;
    cursor: pointer;
  }
  .check {
    display: flex;
    flex-direction: row;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-12);
    color: var(--t2);
  }
  .bad {
    font-size: var(--fs-11);
    color: var(--reject);
  }
</style>
