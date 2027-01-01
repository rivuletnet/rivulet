<script lang="ts">
  import { tr } from '../locale';

  import { WORDS } from '../words';
  // Adding or editing a node, with fields generated from the configuration schema: the
  // type, the name, the type's primary fields, the rest under "更多", and which selector
  // groups it belongs to. A pasted share link, sing-box outbound or Surge proxy line fills
  // the fields. Saving shows the diff and impact first. An existing node keeps its type;
  // "以此为模板新建" starts a new node from its settings, where the type can be chosen.
  import { untrack } from 'svelte';
  import { blank, inputKind, type FieldSpec, type TypeSpec } from '../catalog';
  import { saveNode } from '../patch';
  import { plain } from '../schema';
  import { parsePaste } from '../share';
  import { useApp } from '../stores/context';
  import Button from './Button.svelte';
  import Icon from './Icon.svelte';
  import PatchReview from './PatchReview.svelte';
  import SchemaField from './SchemaField.svelte';

  type Obj = Record<string, unknown>;
  const isObj = (v: unknown): v is Obj => typeof v === 'object' && v !== null && !Array.isArray(v);

  interface Props {
    /** The node as the file has it; null to add one. */
    original: Obj | null;
    /** For a new node: the settings it starts from, and the node they were taken from. */
    template?: { node: Obj; from: string } | null;
    onclose: () => void;
    /** Starts a new node from an existing one's settings. */
    ontemplate?: (node: Obj) => void;
  }
  let { original, template = null, onclose, ontemplate }: Props = $props();
  const app = useApp();

  let catalog = $derived(app.catalog);
  let nodeTypes = $derived(catalog.ofRole('node'));

  /** Required fields with a fixed list of choices start at the first, so that the form starts valid. */
  function prefill(spec: TypeSpec | undefined, node: Obj): Obj {
    if (!spec) return node;
    for (const f of spec.primary)
      if (f.required && node[f.name] === undefined && f.name !== spec.server) {
        const v = blank(catalog.index, f.schema);
        if (v !== '' && !isObj(v) && !Array.isArray(v)) node[f.name] = v;
      }
    return node;
  }

  /** Whether a node sets any of the fields under "更多", which then start open. */
  function hasMore(o: Obj): boolean {
    return !!catalog.spec(String(o.type))?.more.some((f) => o[f.name] !== undefined);
  }

  // svelte-ignore state_referenced_locally
  let node = $state<Obj>(
    original
      ? ($state.snapshot(original) as Obj)
      : template
        ? prefill(catalog.spec(String(template.node.type)), $state.snapshot(template.node) as Obj)
        : prefill(nodeTypes[0], { type: nodeTypes[0]?.type ?? '', name: '' }),
  );
  let spec = $derived(catalog.spec(String(node.type ?? '')));
  // svelte-ignore state_referenced_locally
  let more = $state(hasMore(original ?? template?.node ?? {}));
  let paste = $state('');
  let pasteNote = $state('');
  let pastedOK = $state(false);
  let saving = $state<'write' | 'overlay' | null>(null);

  /** A shared name can mean different inputs, e.g. a switch or a nested password. */
  function setType(type: string) {
    const next = catalog.spec(type);
    const index = catalog.index;
    if (!next || !index || type === node.type) return;
    const kept: Obj = { type, name: node.name };
    const kind = (field: FieldSpec) => inputKind(index, field.schema, field.secret).kind;
    for (const field of [...next.primary, ...next.more]) {
      const old = spec?.fields.get(field.name);
      if (old && field.name in node && kind(old) === kind(field)) kept[field.name] = node[field.name];
    }
    node = prefill(next, kept);
  }

  function setField(name: string, v: unknown) {
    if (v !== undefined) node[name] = v;
    else if (name in node) node = Object.fromEntries(Object.entries(node).filter(([k]) => k !== name));
  }

  let fileConfig = $derived((app.config?.file.config ?? app.config?.config) as Obj | undefined);
  let groups = $derived(
    (Array.isArray(fileConfig?.groups) ? (fileConfig.groups as unknown[]) : []).filter(isObj),
  );
  /** Whether the node, or the node a template was taken from, is in a group. */
  const startsIn = (g: Obj): boolean => {
    const like = original?.name ?? template?.from;
    return like !== undefined && Array.isArray(g.members) && g.members.includes(like);
  };
  /** The groups the node is in, and for a new node the first group unless it has others. */
  function membership(): Record<string, boolean> {
    const out: Record<string, boolean> = {};
    for (const g of groups) out[String(g.name)] = startsIn(g);
    if (!original && groups[0] && Object.values(out).every((v) => !v)) out[String(groups[0].name)] = true;
    return out;
  }
  // Set before the checkboxes bind to it: a checkbox bound to a missing key writes `false`.
  let memberOf = $state<Record<string, boolean>>(untrack(membership));
  // Groups that show up later start from the same rule.
  $effect(() => {
    for (const g of groups) {
      const name = String(g.name);
      if (untrack(() => memberOf[name]) === undefined) {
        const next = membership();
        untrack(() => (memberOf = { ...next, ...memberOf }));
        break;
      }
    }
  });

  function fill(o: Obj) {
    const name = typeof o.name === 'string' && o.name ? o.name : node.name;
    node = prefill(catalog.spec(String(o.type)), { ...($state.snapshot(o) as Obj), name });
    more = hasMore(o);
  }

  $effect(() => {
    const r = parsePaste(paste, catalog);
    pastedOK = false;
    if ('error' in r) {
      pasteNote = r.error;
      return;
    }
    // An existing node keeps its type.
    if (original && String(r.outbound.type) !== String(original.type)) {
      const pasted = catalog.label(String(r.outbound.type));
      pasteNote = tr(
        '粘贴的是 $1 节点，和这个节点的类型不同；要换类型，用"以此为模板新建"',
        'The pasted $1 node has a different type. Choose “Use as template” to change types.',
        'У вставленного узла другой тип ($1). Для смены типа выберите «Использовать как шаблон».',
        pasted,
      );
      return;
    }
    pastedOK = true;
    untrack(() => fill(r.outbound));
    pasteNote = tr(
      '已从$1填好$2',
      'Filled from $1$2',
      'Заполнено из $1$2',
      r.source,
      r.dropped.length
        ? tr(
            '；Rivulet 没有这些，没有带过来：$1',
            '. Skipped unsupported fields: $1',
            '. Пропущены неподдерживаемые поля: $1',
            r.dropped.join(tr('、', ', ', ', ')),
          )
        : '',
    );
  });

  /** The node as it will be written: every field the original had and the form did not touch is kept. */
  let value = $derived.by(() => {
    const out: Obj = { ...$state.snapshot(node), name: String(node.name ?? '').trim() };
    if (spec?.server && typeof out[spec.server] === 'string')
      out[spec.server] = (out[spec.server] as string).trim();
    return out;
  });

  const titleOf = (name: string | number | undefined, fields: Map<string, FieldSpec> | undefined) =>
    (typeof name === 'string' && fields?.get(name)?.title) || String(name ?? '');

  let problem = $derived.by(() => {
    const name = String(value.name);
    if (!name) return tr('起个名字', 'Enter a name', 'Введите имя');
    if (name !== original?.name && app.outbounds.some((o) => o.name === name))
      return tr(
        '已经有一个叫「$1」的出口',
        'An outbound named “$1” already exists',
        'Выход с именем «$1» уже существует',
        name,
      );
    if (!spec) return tr('不认识的类型 $1', 'Unknown type $1', 'Неизвестный тип $1', String(node.type));
    if (spec.server && !value[spec.server])
      return tr('填上$1', 'Enter $1', 'Заполните поле «$1»', titleOf(spec.server, spec.fields));
    const index = catalog.index;
    if (!index) return '';
    const issue = index.validateAs({ $ref: '#/$defs/node' }, value)[0];
    if (!issue) return '';
    const missing = issue.missing;
    const [first, ...rest] = issue.path;
    if (missing && !issue.path.length)
      return tr('填上$1', 'Enter $1', 'Заполните поле «$1»', titleOf(missing, spec.fields));
    const field = spec.fields.get(String(first));
    const sub = rest.length && field ? new Map(catalog.subfields(field).map((f) => [f.name, f])) : undefined;
    const where = [titleOf(first, spec.fields), ...rest.map((r) => titleOf(r, sub))].join(' · ');
    return missing
      ? tr('$1：填上$2', '$1: enter $2', '$1: заполните поле «$2»', where, titleOf(missing, sub))
      : tr('$1：$2', '$1: $2', '$1: $2', where, issue.message);
  });

  let ops = $derived(saveNode(value, original, groups, memberOf));

  let others = $derived(app.outbounds.filter((o) => o.name !== original?.name).map((o) => o.name));
  let primary = $derived(spec?.primary ?? []);
  let placeholders = $derived<Record<string, string>>(
    spec?.server ? { [spec.server]: 'example.com:443' } : {},
  );
</script>

{#snippet fieldFor(f: FieldSpec)}
  <SchemaField
    field={f}
    value={node[f.name]}
    index={catalog.index}
    subfields={catalog.subfields(f)}
    references={others}
    placeholder={placeholders[f.name]}
    onchange={(v) => setField(f.name, v)}
  />
{/snippet}

<div class="form">
  <div class="head">
    <h2>
      {original
        ? tr('编辑 $1', 'Edit $1', 'Изменить $1', String(original.name))
        : template
          ? tr(
              '添加节点（以 $1 为模板）',
              'Add node based on $1',
              'Добавить узел на основе $1',
              template.from,
            )
          : tr('添加节点', 'Add node', 'Добавить узел')}
    </h2>
    <span class="grow"></span>
    {#if original && ontemplate && !saving}
      <Button
        size="sm"
        icon="copy"
        onclick={() => original && ontemplate($state.snapshot(original) as Obj)}
        title={tr(
          '用这个节点的设置新建一个节点，可以换类型',
          'Create a node with these settings and optionally change its type',
          'Создать узел с этими настройками и возможностью сменить тип',
        )}
      >
        {tr('以此为模板新建', 'Use as template', 'Использовать как шаблон')}
      </Button>
    {/if}
    <Button variant="ghost" icon="close" label={tr('关闭', 'Close', 'Закрыть')} onclick={onclose} />
  </div>

  {#if saving}
    <PatchReview
      {ops}
      mode={saving}
      note={original
        ? tr('修改节点 $1', 'Edit node $1', 'Изменить узел $1', String(value.name))
        : tr('添加节点 $1', 'Add node $1', 'Добавить узел $1', String(value.name))}
      ondone={onclose}
      oncancel={() => (saving = null)}
    />
  {:else}
    <label class="paste">
      <Icon name="paste" size={18} />
      <span class="paste-text">
        <b>
          {tr(
            '粘贴分享链接、sing-box 或 Surge 的一段配置',
            'Paste a share link or a snippet from sing-box or Surge',
            'Вставьте ссылку или фрагмент конфигурации sing-box или Surge',
          )}
        </b>
        <textarea
          bind:value={paste}
          rows="2"
          placeholder={tr(
            'vless://…、hy2://…、ss://…、Clash 节点、sing-box JSON 或 Surge 配置',
            'vless://…, hy2://…, ss://…, Clash node, sing-box JSON or Surge configuration',
            'vless://…, hy2://…, ss://…, узел Clash, JSON sing-box или конфигурация Surge',
          )}
          spellcheck="false"></textarea>
        {#if pasteNote}<span class="note" class:bad={!pastedOK}>{pasteNote}</span>{/if}
      </span>
    </label>

    <div class="two even">
      {#if original}
        <div>
          <span class="label">{tr('类型', 'Type', 'Тип')}</span>
          <span
            class="fixed"
            title={tr(
              '已有节点的类型不能改；要换类型，用「以此为模板新建」',
              'To change the type of an existing node, use “Use as template” to create a new one.',
              'Чтобы изменить тип существующего узла, выберите «Использовать как шаблон» и создайте новый.',
            )}
          >
            {catalog.label(String(node.type ?? ''))}
          </span>
        </div>
      {:else}
        <label>
          <span class="label">{tr('类型', 'Type', 'Тип')}</span>
          <select value={String(node.type ?? '')} onchange={(e) => setType(e.currentTarget.value)}>
            {#if !spec}<option value={String(node.type ?? '')}>{String(node.type ?? '')}</option>{/if}
            {#each nodeTypes as t (t.type)}<option value={t.type}>{t.title}</option>{/each}
          </select>
        </label>
      {/if}
      <label>
        <span class="label">{tr('名字', 'Name', 'Имя')}</span>
        <input
          value={String(node.name ?? '')}
          oninput={(e) => (node.name = e.currentTarget.value)}
          placeholder={tr('东京 03', 'Tokyo 03', 'Токио 03')}
        />
      </label>
    </div>
    {#if spec?.description}<p class="about">{plain(spec.description)}</p>{/if}

    {#each primary as f (f.name)}
      {@render fieldFor(f)}
    {/each}

    {#if spec?.more.length}
      <button type="button" class="adv" aria-expanded={more} onclick={() => (more = !more)}>
        <Icon name={more ? 'chevron-down' : 'chevron-right'} size={14} />
        <span class="ellipsis">
          {tr('更多：$1', 'More: $1', 'Ещё: $1', spec.more.map((f) => f.title).join(tr('、', ', ', ', ')))}
        </span>
      </button>
      {#if more}
        {#each spec.more as f (f.name)}{@render fieldFor(f)}{/each}
      {/if}
    {/if}

    {#if groups.length}
      <div>
        <div class="label">{tr('加入组', 'Join groups', 'Добавить в группы')}</div>
        <div class="checks">
          {#each groups as g (String(g.name))}
            <label class="check">
              <input type="checkbox" bind:checked={memberOf[String(g.name)]} />
              {String(g.name)}
            </label>
          {/each}
        </div>
      </div>
    {/if}

    {#if problem}<p class="note bad">{problem}</p>{/if}
    <div class="actions">
      {#if original}
        <Button
          icon="bolt"
          onclick={() =>
            void app.run(
              () => app.testLatency([String(original?.name)]),
              tr('测速失败', 'Latency test failed', 'Сбой проверки задержки'),
            )}
          disabled={!app.can('outbounds.test')}
        >
          {tr('测一下延迟', 'Test latency', 'Проверить задержку')}
        </Button>
      {/if}
      <span class="grow"></span>
      <Button onclick={() => (saving = 'overlay')} disabled={!!problem || !app.can('overlay.add')}>
        {original ? WORDS.overlays : tr('临时添加', 'Add temporarily', 'Добавить временно')}
      </Button>
      <Button
        variant="primary"
        onclick={() => (saving = 'write')}
        disabled={!!problem || !app.can('config.write')}
      >
        {tr('写进配置', 'Save to configuration', 'Записать в конфигурацию')}
      </Button>
    </div>
    <span class="hint">
      {tr(
        '保存前会显示差异和影响；写进配置文件时只改这一段，别处的注释和格式不动。',
        'Review the diff and impact before saving. Only this section will change. Other comments and formatting are preserved.',
        'Перед сохранением проверьте изменения и их последствия. Меняется только этот раздел. Остальные комментарии и форматирование сохраняются.',
      )}
    </span>
  {/if}
</div>

<style>
  .form {
    padding: 16px 0;
    display: flex;
    flex-direction: column;
    gap: 14px;
    min-width: 0;
  }
  .head {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  h2 {
    margin: 0;
    font-size: var(--fs-14);
    font-weight: 600;
  }
  .grow {
    flex: 1;
  }
  label {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
  .label {
    display: block;
    color: var(--t3);
    font-size: var(--fs-11);
    margin-bottom: 6px;
  }
  input:not([type='checkbox']),
  select,
  textarea {
    height: 30px;
    min-width: 0;
    border-radius: var(--r-control);
    background: var(--panel-raised);
    border: 1px solid var(--line);
    color: var(--t1);
    padding: 0 10px;
    font: inherit;
    font-size: var(--fs-13);
  }
  input:focus,
  select:focus,
  textarea:focus {
    outline: none;
    border-color: var(--accent);
  }
  .fixed {
    display: flex;
    align-items: center;
    height: 30px;
    padding: 0 10px;
    border-radius: var(--r-control);
    border: 1px solid var(--line);
    color: var(--t2);
    font-size: var(--fs-13);
  }
  .two {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 110px;
    gap: 10px;
    align-items: start;
  }
  .two.even {
    grid-template-columns: minmax(0, 1fr) minmax(0, 1fr);
  }
  .about {
    margin: -6px 0 0;
    font-size: var(--fs-11);
    color: var(--t4);
  }
  .paste {
    flex-direction: row;
    gap: 10px;
    align-items: flex-start;
    border: 1px dashed var(--panel-fill-strong);
    border-radius: 10px;
    padding: 12px;
    color: var(--t3);
    font-size: var(--fs-12);
  }
  .paste-text {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .paste b {
    color: var(--t1);
    font-weight: 500;
  }
  .paste textarea {
    height: auto;
    padding: 6px 8px;
    font-family: var(--mono);
    font-size: var(--fs-12);
    resize: vertical;
    background: var(--panel-page);
  }
  .note {
    margin: 0;
    font-size: var(--fs-11);
    color: var(--ok);
  }
  .note.bad {
    color: var(--reject);
  }
  .adv {
    display: flex;
    align-items: center;
    gap: 6px;
    border: 0;
    background: none;
    padding: 0;
    color: var(--t3);
    font: inherit;
    font-size: var(--fs-12);
    text-align: left;
    cursor: pointer;
    min-width: 0;
  }
  .ellipsis {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .checks {
    display: flex;
    gap: 14px;
    flex-wrap: wrap;
  }
  .check {
    flex-direction: row;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-12);
    color: var(--t2);
  }
  .actions {
    display: flex;
    gap: 8px;
    flex-wrap: wrap;
  }
  .hint {
    font-size: var(--fs-11);
    color: var(--t4);
  }
</style>
