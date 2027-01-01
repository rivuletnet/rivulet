<script lang="ts">
  import { plural, tr } from '../locale';

  import { WORDS } from '../words';
  // The configuration as a form, over the same text as the text editor: every change is
  // an edit at that value's place in the text, so comments and formatting elsewhere stay
  // exactly as they were. Nodes and selector groups get fields; every other part of the
  // file is shown as the JSON it is, editable in place.
  import { blank, choiceLabel, inputKind, newComponent, type Catalog } from '../catalog';
  import type { Problem } from '../config-check';
  import {
    applyEdits,
    nodeAt,
    parse,
    removeEdit,
    setEdit,
    toValue,
    type Path,
    type ValueNode,
  } from '../jsonc';
  import { plain, type Schema, type SchemaIndex } from '../schema';
  import ChipsInput from './ChipsInput.svelte';
  import Icon from './Icon.svelte';

  type Obj = Record<string, unknown>;
  const isObj = (v: unknown): v is Obj => typeof v === 'object' && v !== null && !Array.isArray(v);

  interface Props {
    text: string;
    schema: SchemaIndex | null;
    /** What each component type is called and how it is treated, from the same schema. */
    catalog: Catalog;
    problems: Problem[];
  }
  let { text = $bindable(), schema, catalog, problems }: Props = $props();

  let parsed = $derived(parse(text));
  let doc = $derived(toValue(parsed.root) as Obj | undefined);
  type Item = { o: Obj; i: number; section: 'nodes' | 'groups' };
  const items = (section: Item['section']): Item[] => {
    const list = doc?.[section];
    return (Array.isArray(list) ? (list as unknown[]) : []).map((o, i) => ({
      o: isObj(o) ? o : {},
      i,
      section,
    }));
  };
  let nodes = $derived(items('nodes'));
  let groups = $derived(items('groups'));
  /** What groups and references can name: nodes, groups, endpoints and the built-ins. */
  let names = $derived([
    ...[...nodes, ...groups].map((x) => String(x.o.name ?? '')),
    ...(Array.isArray(doc?.endpoints) ? (doc.endpoints as unknown[]) : []).map((e) =>
      String(isObj(e) ? e.name : ''),
    ),
    'direct',
    'block',
  ]);
  let nodeTypes = $derived(catalog.ofRole('node'));
  let groupType = $derived(catalog.ofRole('group')[0]);
  let others = $derived(isObj(doc) ? Object.keys(doc).filter((k) => k !== 'nodes' && k !== 'groups') : []);
  let open = $state<string | null>(null);
  const keyOf = (item: Item) => `${item.section}/${item.i}`;

  function set(path: Path, value: unknown) {
    const edit =
      value === undefined ? removeEdit(text, parsed.root, path) : setEdit(text, parsed.root, path, value);
    if (edit) text = applyEdits(text, [edit]);
  }

  /** The indentation of the line a value starts on. */
  function indentOf(node: ValueNode): string {
    const start = text.lastIndexOf('\n', node.from - 1) + 1;
    return /^[ \t]*/.exec(text.slice(start))?.[0] ?? '';
  }

  /** A value's source, without the indentation it has in the file. */
  function slice(node: ValueNode | null): string {
    if (!node) return '';
    const indent = indentOf(node);
    return text
      .slice(node.from, node.to)
      .split('\n')
      .map((l, i) => (i && l.startsWith(indent) ? l.slice(indent.length) : l))
      .join('\n');
  }

  /** Replaces a value with text the user wrote, kept as written. */
  function replaceSource(path: Path, source: string): string {
    const { errors } = parse(source);
    if (errors.length) return errors[0]?.message ?? tr('格式不对', 'Invalid format', 'Неверный формат');
    const node = nodeAt(parsed.root, path);
    if (!node) return tr('找不到这一项', 'Item not found', 'Элемент не найден');
    const indent = indentOf(node);
    const insert = source
      .trim()
      .split('\n')
      .map((l, i) => (i && l ? indent + l : l))
      .join('\n');
    text = applyEdits(text, [{ from: node.from, to: node.to, insert }]);
    return '';
  }

  /** `name`, `type`, the type's primary fields in the schema's order, then the rest as written. */
  function order(value: Obj): string[] {
    const spec = catalog.spec(String(value.type ?? ''));
    return ['name', 'type', ...(spec?.primary.map((f) => f.name) ?? [])];
  }
  function fieldsOf(path: Path, value: Obj) {
    if (!schema) return [];
    const all = schema.fields(path, doc);
    const first = order(value);
    const shown = all.filter((f) => f.name in value || f.required || first.includes(f.name));
    return shown.sort((a, b) => {
      const ia = first.indexOf(a.name);
      const ib = first.indexOf(b.name);
      return (ia < 0 ? 99 : ia) - (ib < 0 ? 99 : ib);
    });
  }
  const isSecret = (s: Schema) => isObj(s) && s['x-rivulet-secret'] === true;
  /** Whether a field (or each item of a list) names a node, group or endpoint. */
  const isReference = (s: Schema) => {
    const r = schema?.resolve(s);
    const items = isObj(r) ? schema?.resolve(r.items as Schema) : undefined;
    return (
      (isObj(r) && r['x-rivulet-reference'] === 'outbound') ||
      (isObj(items) && items['x-rivulet-reference'] === 'outbound')
    );
  };
  function missing(path: Path, value: Obj): string[] {
    if (!schema) return [];
    const shown = new Set(fieldsOf(path, value).map((f) => f.name));
    return schema
      .fields(path, doc)
      .filter((f) => !shown.has(f.name))
      .map((f) => f.name);
  }
  function problemAt(path: Path): string {
    const node = nodeAt(parsed.root, path);
    if (!node) return '';
    return problems.find((p) => p.from >= node.from && p.to <= node.to)?.message ?? '';
  }

  function addNode(type: string) {
    const spec = catalog.spec(type);
    if (!spec) return;
    const n = nodes.length;
    set(['nodes', n], newComponent(spec, tr('新节点 $1', 'New node $1', 'Новый узел $1', n + 1), schema));
    open = `nodes/${n}`;
  }
  function addGroup() {
    if (!groupType) return;
    const n = groups.length;
    const first = nodes[0]?.o.name;
    // A group without a type is a selector.
    const { type: _type, ...value } = newComponent(
      groupType,
      tr('新选择组 $1', 'New group $1', 'Новая группа $1', n + 1),
      schema,
    );
    value.members = first ? [first] : [];
    set(['groups', n], value);
    open = `groups/${n}`;
  }

  const SECTION_LABELS: Record<string, string> = {
    subscriptions: WORDS.subscription,
    endpoints: WORDS.endpoint,
    rules: WORDS.rule,
    final: tr('默认出口', 'Default outbound', 'Выход по умолчанию'),
    rule_sets: WORDS.ruleSet,
    dns: 'DNS',
    managed: WORDS.subscription,
    latency_test: WORDS.latencyTest,
    $schema: tr('结构定义', 'Schema', 'Схема'),
  };
</script>

{#snippet field(path: Path, name: string, value: unknown, s: Schema, description: string, required: boolean)}
  {@const k = schema ? inputKind(schema, s, isSecret(s)) : { kind: 'json' as const, choices: [], titles: {} }}
  {@const id = `f-${path.join('-')}`}
  {@const problem = problemAt(path)}
  <div class="field" class:wide={k.kind === 'json' || k.kind === 'list'}>
    <label for={id} title={plain(description)}>
      {name}{#if required}<span class="req" aria-label={tr('必填', 'Required', 'Обязательно')}>*</span>{/if}
    </label>
    {#if k.kind === 'select'}
      <select
        {id}
        value={JSON.stringify(value)}
        onchange={(e) => set(path, JSON.parse(e.currentTarget.value))}
      >
        {#if value === undefined}<option value={JSON.stringify(undefined)}>
            {tr('（未设置）', '(unset)', '(не задано)')}
          </option>{/if}
        {#each k.choices as c (JSON.stringify(c))}<option value={JSON.stringify(c)}>
            {choiceLabel(k.titles, c)}
          </option>{/each}
      </select>
    {:else if k.kind === 'bool'}
      <input
        {id}
        type="checkbox"
        checked={value === true}
        onchange={(e) => set(path, e.currentTarget.checked)}
      />
    {:else if k.kind === 'int'}
      <input
        {id}
        class="mono"
        inputmode="numeric"
        value={value === undefined ? '' : String(value)}
        onchange={(e) => {
          const v = e.currentTarget.value.trim();
          set(path, v === '' ? undefined : Number.isFinite(Number(v)) ? Number(v) : v);
        }}
      />
    {:else if k.kind === 'string' || k.kind === 'secret'}
      <input
        {id}
        class="mono"
        type={k.kind === 'secret' ? 'password' : 'text'}
        autocomplete="off"
        value={typeof value === 'string' ? value : value === undefined ? '' : JSON.stringify(value)}
        onchange={(e) =>
          set(path, e.currentTarget.value === '' && !required ? undefined : e.currentTarget.value)}
      />
    {:else if k.kind === 'list'}
      <ChipsInput
        values={Array.isArray(value) ? value.map(String) : typeof value === 'string' ? [value] : []}
        label={name}
        mono
        suggestions={isReference(s) ? names : []}
        onchange={(v) => set(path, v.length ? v : undefined)}
      />
    {:else}
      {@render snippetEditor(path, slice(nodeAt(parsed.root, path)) || 'null', name)}
    {/if}
    {#if problem}<span class="problem">{problem}</span>{/if}
  </div>
{/snippet}

{#snippet snippetEditor(path: Path, source: string, label: string)}
  {@const lines = Math.min(16, Math.max(2, source.split('\n').length))}
  <textarea
    class="json mono"
    aria-label={tr('$1（JSON）', '$1 (JSON)', '$1 (JSON)', label)}
    rows={lines}
    spellcheck="false"
    value={source}
    onchange={(e) => {
      const why = replaceSource(path, e.currentTarget.value);
      e.currentTarget.setCustomValidity(why);
      e.currentTarget.title = why;
    }}></textarea>
{/snippet}

{#snippet component(item: Item, kind: string)}
  {@const path = [item.section, item.i]}
  {@const key = keyOf(item)}
  <li class="item" class:open={open === key}>
    <button
      type="button"
      class="head"
      aria-expanded={open === key}
      onclick={() => (open = open === key ? null : key)}
    >
      <Icon name={open === key ? 'chevron-down' : 'chevron-right'} size={14} />
      <span class="tag ellipsis">
        {String(item.o.name ?? tr('（没有名字）', '(unnamed)', '(без имени)'))}
      </span>
      <span class="type">
        {kind === 'group'
          ? plural(
              (item.o.members as unknown[] | undefined)?.length ?? 0,
              '个成员',
              ['member', 'members'],
              ['участник', 'участника', 'участников'],
            )
          : catalog.labelOf(item.o)}
      </span>
      {#if catalog.address(item.o)}<span class="server mono ellipsis">{catalog.address(item.o)}</span>{/if}
      {#if problemAt(path)}<Icon name="warning" size={14} class="warn" />{/if}
    </button>
    {#if open === key}
      <div class="fields">
        {#each fieldsOf(path, item.o) as f (f.name)}
          {@render field([...path, f.name], f.name, item.o[f.name], f.schema, f.description, f.required)}
        {/each}
        {#if missing(path, item.o).length}
          <label class="more">
            <span>{tr('添加字段', 'Add field', 'Добавить поле')}</span>
            <select
              value=""
              onchange={(e) => {
                const name = e.currentTarget.value;
                const f = schema?.fields(path, doc).find((x) => x.name === name);
                if (f) set([...path, name], blank(schema, f.schema));
                e.currentTarget.value = '';
              }}
            >
              <option value="">{tr('选择…', 'Choose…', 'Выбрать…')}</option>
              {#each missing(path, item.o) as m (m)}<option value={m}>{m}</option>{/each}
            </select>
          </label>
        {/if}
        <button type="button" class="remove" onclick={() => set(path, undefined)}>
          {tr('删除这个$1', 'Remove $1', 'Удалить: $1', kind === 'group' ? WORDS.group : WORDS.node)}
        </button>
      </div>
    {/if}
  </li>
{/snippet}

<div class="form">
  {#if !doc}
    <p class="empty">
      {tr(
        '文本里有语法错误，切回"文本"修好之后才能用表单。',
        'Fix syntax errors in Text view before using the form.',
        'Исправьте синтаксические ошибки в режиме «Текст», чтобы открыть форму.',
      )}
    </p>
  {:else}
    <section>
      <div class="section-head">
        <h3>{tr(WORDS.node, 'Nodes', 'Узлы')}</h3>
        <span class="count num">{nodes.length}</span>
        <span class="grow"></span>
        {#if nodeTypes.length}
          <label class="add">
            <span class="sr-only">{tr('添加哪种节点', 'Node type to add', 'Тип нового узла')}</span>
            <select
              value=""
              onchange={(e) => {
                addNode(e.currentTarget.value);
                e.currentTarget.value = '';
              }}
            >
              <option value="">{tr('+ 添加节点…', '+ Add node…', '+ Добавить узел…')}</option>
              {#each nodeTypes as t (t.type)}<option value={t.type}>{t.title}</option>{/each}
            </select>
          </label>
        {/if}
      </div>
      <ul>
        {#each nodes as n (n.i)}{@render component(n, 'node')}{/each}
      </ul>
    </section>
    <section>
      <div class="section-head">
        <h3>{tr(WORDS.group, 'Groups', 'Группы')}</h3>
        <span class="count num">{groups.length}</span>
        <span class="grow"></span>
        {#if groupType}<button type="button" class="link" onclick={addGroup}>
            {tr('+ 添加选择组', '+ Add group', '+ Добавить группу')}
          </button>{/if}
      </div>
      <ul>
        {#each groups as g (g.i)}{@render component(g, 'group')}{/each}
      </ul>
    </section>
    {#each others as key (key)}
      <section>
        <div class="section-head">
          <h3>{SECTION_LABELS[key] ?? key}</h3>
          <code class="mono key">{key}</code>
        </div>
        {@render snippetEditor([key], slice(nodeAt(parsed.root, [key])), key)}
        {#if problemAt([key])}<span class="problem">{problemAt([key])}</span>{/if}
      </section>
    {/each}
    <p class="hint">
      {tr(
        '表单和文本是同一份配置：这里的每个改动只改那一个值，别处的注释和格式不变。',
        'The form and text edit the same configuration. Each edit changes only that value and preserves other formatting and comments.',
        'Форма и текст меняют одну конфигурацию. Меняется только выбранное значение. Остальные комментарии и форматирование сохраняются.',
      )}
    </p>
  {/if}
</div>

<style>
  .form {
    padding: 8px 0 16px;
    display: flex;
    flex-direction: column;
    gap: 14px;
    min-width: 0;
  }
  section {
    padding: 0 14px;
    display: flex;
    flex-direction: column;
    gap: 6px;
    min-width: 0;
  }
  .section-head {
    display: flex;
    align-items: center;
    gap: 8px;
    padding-top: 6px;
  }
  h3 {
    margin: 0;
    font-size: var(--fs-13);
    font-weight: 600;
  }
  .count,
  .key {
    font-size: var(--fs-11);
    color: var(--t4);
  }
  .grow {
    flex: 1;
  }
  ul {
    list-style: none;
    margin: 0;
    padding: 0;
    border-radius: var(--r-control);
    border: 1px solid var(--line);
    overflow: hidden;
  }
  .item + .item {
    border-top: 1px solid var(--line);
  }
  .head {
    width: 100%;
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
    padding: 8px 10px;
    border: 0;
    background: none;
    color: var(--t1);
    font: inherit;
    font-size: var(--fs-13);
    text-align: left;
    cursor: pointer;
  }
  .head :global(svg) {
    color: var(--t4);
  }
  .head :global(.warn) {
    color: var(--danger);
  }
  .tag {
    font-weight: 500;
  }
  .type {
    font-size: var(--fs-11);
    color: var(--t3);
    flex: none;
  }
  .server {
    margin-left: auto;
    font-size: var(--fs-11);
    color: var(--t4);
  }
  .open {
    background: var(--panel-raised);
  }
  .fields {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 10px 12px;
    padding: 4px 12px 12px 32px;
  }
  .field {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-width: 0;
  }
  .field.wide {
    grid-column: 1 / -1;
  }
  .field label {
    font-size: var(--fs-11);
    color: var(--t3);
    font-family: var(--mono);
  }
  .req {
    color: var(--danger);
    margin-left: 2px;
  }
  input:not([type='checkbox']),
  select,
  textarea {
    min-width: 0;
    border-radius: var(--r-small);
    background: var(--panel-page);
    border: 1px solid var(--line);
    color: var(--t1);
    font: inherit;
    font-size: var(--fs-12);
  }
  input:not([type='checkbox']),
  select {
    height: 28px;
    padding: 0 8px;
  }
  input[type='checkbox'] {
    justify-self: start;
    width: 16px;
    height: 16px;
    margin: 6px 0;
  }
  .mono {
    font-family: var(--mono);
  }
  .json {
    width: 100%;
    padding: 6px 8px;
    line-height: 18px;
    resize: vertical;
  }
  .json:invalid {
    border-color: var(--danger);
  }
  .problem {
    font-size: var(--fs-11);
    color: var(--danger);
  }
  .more {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: var(--fs-12);
    color: var(--t3);
  }
  .add select {
    height: 24px;
    border-radius: var(--r-control);
    background: var(--panel-raised);
    border: 1px solid var(--line);
    color: var(--accent-text);
    font: inherit;
    font-size: var(--fs-12);
  }
  .remove,
  .link {
    justify-self: start;
    border: 0;
    background: none;
    padding: 0;
    font: inherit;
    font-size: var(--fs-12);
    cursor: pointer;
  }
  .remove {
    color: var(--danger);
    grid-column: 1 / -1;
  }
  .link {
    color: var(--accent-text);
  }
  .empty,
  .hint {
    margin: 0;
    padding: 0 14px;
    font-size: var(--fs-12);
    color: var(--t4);
  }
  .empty {
    padding: 24px 14px;
    color: var(--t3);
  }
  @media (max-width: 720px) {
    .fields {
      grid-template-columns: minmax(0, 1fr);
      padding-left: 12px;
    }
  }
</style>
