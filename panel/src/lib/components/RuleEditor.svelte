<script lang="ts">
  import { tr } from '../locale';

  // A route rule built one condition at a time: `当 域名后缀 example.com`, `且不 模式 全局`,
  // then where matching flows go. Conditions the rows cannot show stay as JSON.
  import { KINDS } from '../networks';
  import { modeLabel } from '../config-model';
  import { CONDITION_FIELDS, fieldOf, type ConditionRow, type RuleDraft } from '../rule-edit';
  import { useApp } from '../stores/context';
  import ChipsInput from './ChipsInput.svelte';
  import Icon from './Icon.svelte';

  interface Props {
    draft: RuleDraft;
    disabled?: boolean;
    pending?: boolean;
  }
  let { draft = $bindable(), disabled = false, pending = $bindable(false) }: Props = $props();
  const app = useApp();

  let suggestions = $derived<Record<string, string[]>>({
    rule_set: app.ruleSets.map((r) => r.name),
    inbound: (app.info?.listeners ?? []).map((l) => l.name),
    mode: app.runtime?.modes ?? ['rule'],
    preferred_by: app.outbounds.map((o) => o.name),
    wifi_ssid: app.info?.network?.wifi_name ? [app.info.network.wifi_name] : [],
    network: ['tcp', 'udp', 'icmp'],
    protocol: ['tls', 'http', 'quic', 'bittorrent', 'dns', 'stun'],
  });

  function update(i: number, row: Partial<ConditionRow>) {
    draft.rows = draft.rows.map((r, j) => (j === i ? { ...r, ...row } : r));
  }

  function changeField(i: number, field: string) {
    const kind = fieldOf(field).kind;
    update(i, { field, values: kind === 'bool' ? ['true'] : [] });
  }

  function add(negate: boolean) {
    const used = new Set(draft.rows.filter((r) => r.negate === negate).map((r) => r.field));
    const field = CONDITION_FIELDS.find((f) => !used.has(f.key))?.key ?? 'domain_suffix';
    draft.rows = [...draft.rows, { negate, field, values: fieldOf(field).kind === 'bool' ? ['true'] : [] }];
  }

  function conj(i: number, row: ConditionRow): string {
    if (draft.either && i > 0) return row.negate ? tr('或不', 'or not', 'или не') : tr('或', 'or', 'или');
    if (row.negate) return i === 0 ? tr('当不', 'if not', 'если не') : tr('且不', 'and not', 'и не');
    return draft.rows.slice(0, i).some((r) => !r.negate) ? tr('且', 'and', 'и') : tr('当', 'if', 'если');
  }

  let target = $derived(draft.action === 'reject' ? `reject:${draft.method}` : `route:${draft.outbound}`);
  function setTarget(v: string) {
    if (v.startsWith('reject:')) {
      draft.action = 'reject';
      draft.method = v === 'reject:drop' ? 'drop' : 'default';
    } else {
      draft.action = 'route';
      draft.outbound = v.slice(6);
    }
  }
  let hasIp = $derived(draft.rows.some((r) => r.field === 'ip_cidr' || r.field === 'ip_is_private'));
  let extra = $derived(Object.keys(draft.extra).length ? JSON.stringify(draft.extra, null, 2) : '');
  const label = (f: string) => fieldOf(f).label;
</script>

<fieldset class="editor" {disabled}>
  <label class="name">
    <span class="label">{tr('名字', 'Name', 'Имя')}</span>
    <input class="field" bind:value={draft.name} placeholder={tr('可以不填', 'Optional', 'Необязательно')} />
  </label>

  <div>
    <div class="label">
      {tr(
        '条件（$1）',
        'Conditions ($1)',
        'Условия ($1)',
        draft.either ? tr('任一满足', 'Match any', 'Любое') : tr('全部满足', 'Match all', 'Все'),
      )}
    </div>
    {#each draft.rows as row, i (i)}
      <div class="cond">
        <label class="conj">
          <span class="sr-only">
            {tr(
              '第 $1 个条件成立还是不成立',
              'Whether condition $1 must match',
              'Должно ли выполняться условие $1',
              i + 1,
            )}
          </span>
          <select
            value={row.negate ? 'no' : 'yes'}
            onchange={(e) => update(i, { negate: e.currentTarget.value === 'no' })}
          >
            <option value="yes">{conj(i, { ...row, negate: false })}</option>
            <option value="no">{conj(i, { ...row, negate: true })}</option>
          </select>
        </label>
        <label class="pick what">
          <span class="sr-only">
            {tr('第 $1 个条件看什么', 'Field for condition $1', 'Поле условия $1', i + 1)}
          </span>
          <select class="field" value={row.field} onchange={(e) => changeField(i, e.currentTarget.value)}>
            {#each CONDITION_FIELDS as f (f.key)}<option value={f.key}>{f.label}</option>{/each}
            {#if !CONDITION_FIELDS.some((f) => f.key === row.field)}<option value={row.field}>
                {row.field}
              </option>{/if}
          </select>
          <Icon name="chevron-down" size={14} class="chev" />
        </label>
        <div class="value">
          {#if fieldOf(row.field).kind === 'bool'}
            <label class="pick">
              <span class="sr-only">{label(row.field)}</span>
              <select
                class="field"
                value={row.values[0] ?? 'true'}
                onchange={(e) => update(i, { values: [e.currentTarget.value] })}
              >
                <option value="true">{tr('是', 'is', 'равно')}</option>
                <option value="false">{tr('不是', 'is not', 'не равно')}</option>
              </select>
              <Icon name="chevron-down" size={14} class="chev" />
            </label>
          {:else if row.field === 'network_type'}
            <div class="kinds">
              {#each Object.entries(KINDS) as [value, title] (value)}
                <label class="check">
                  <input
                    type="checkbox"
                    checked={row.values.includes(value)}
                    onchange={(e) =>
                      update(i, {
                        values: e.currentTarget.checked
                          ? [...row.values, value]
                          : row.values.filter((v) => v !== value),
                      })}
                  />{title}
                </label>
              {/each}
            </div>
          {:else}
            <ChipsInput
              onpending={(value) => (pending = value)}
              values={row.values}
              label={tr('$1的值', 'Value of $1', 'Значение «$1»', label(row.field))}
              placeholder={fieldOf(row.field).placeholder ??
                tr('输入后按回车', 'Press Enter after typing', 'После ввода нажмите Enter')}
              suggestions={suggestions[row.field] ?? []}
              literal={['process_name', 'process_path', 'wifi_ssid'].includes(row.field)}
              mono={[
                'domain',
                'domain_suffix',
                'ip_cidr',
                'source_ip_cidr',
                'domain_regex',
                'domain_wildcard',
              ].includes(row.field)}
              onchange={(values) => update(i, { values })}
            />
          {/if}
        </div>
        <button
          type="button"
          class="remove"
          aria-label={tr('去掉第 $1 个条件', 'Remove condition $1', 'Удалить условие $1', i + 1)}
          title={tr('去掉这个条件', 'Remove condition', 'Удалить условие')}
          onclick={() => (draft.rows = draft.rows.filter((_, j) => j !== i))}
        >
          <Icon name="close" size={14} />
        </button>
      </div>
      {#if row.field === 'mode' && row.values.length}
        <p class="note">
          {tr('模式：$1', 'Mode: $1', 'Режим: $1', row.values.map(modeLabel).join(tr('、', ', ', ', ')))}
        </p>
      {/if}
    {/each}
    {#if !draft.rows.length && !extra}<p class="note">
        {tr(
          '没有条件：所有连接都会命中这条规则',
          'No conditions. Matches all connections.',
          'Нет условий. Правило применяется ко всем подключениям.',
        )}
      </p>{/if}
    <div class="add">
      <button type="button" class="link" onclick={() => add(false)}>
        {tr('+ 添加条件', '+ Add condition', '+ Условие')}
      </button>
      <button type="button" class="link" onclick={() => add(true)}>
        {tr('+ 添加排除', '+ Add exclusion', '+ Исключение')}
      </button>
    </div>
    {#if extra}
      <div class="label extra-label">
        {tr(
          '其他条件（原样保留，在配置文本里修改）',
          'Other conditions (preserved as is, edit in text view)',
          'Другие условия (сохраняются без изменений, правятся в тексте)',
        )}
      </div>
      <pre class="extra mono">{extra}</pre>
    {/if}
  </div>

  {#if hasIp}
    <label class="check">
      <input type="checkbox" bind:checked={draft.resolve} />
      {tr(
        '目标是域名时，先解析成 IP 再比较 IP 条件',
        'Resolve domain names before checking IP conditions',
        'Разрешать доменные имена перед проверкой условий по IP',
      )}
    </label>
  {/if}

  <label>
    <span class="label">{tr('走向', 'Action', 'Действие')}</span>
    <span class="pick">
      <select class="field" value={target} onchange={(e) => setTarget(e.currentTarget.value)}>
        {#if draft.action === 'route' && !draft.outbound}<option value="route:">
            {tr('选一个出口…', 'Choose an outbound…', 'Выберите выход…')}
          </option>{/if}
        {#each app.outbounds as o (o.name)}
          <option value="route:{o.name}">
            {o.name}{o.role === 'direct' || o.role === 'block' ? '' : ` · ${o.label}`}
          </option>
        {/each}
        <option value="reject:default">
          {tr('拦截（明确拒绝）', 'Block (explicit rejection)', 'Блокировать (явный отказ)')}
        </option>
        <option value="reject:drop">
          {tr('丢弃（不给任何应答）', 'Drop (no response)', 'Отбросить (без ответа)')}
        </option>
      </select>
      <Icon name="chevron-down" size={14} class="chev" />
    </span>
  </label>
</fieldset>

<style>
  .editor {
    border: 0;
    margin: 0;
    padding: 0;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 14px;
  }
  .label {
    display: block;
    color: var(--t3);
    font-size: var(--fs-11);
    margin-bottom: 6px;
  }
  .field {
    width: 100%;
    height: 30px;
    border-radius: var(--r-control);
    background: var(--panel-raised);
    border: 1px solid var(--line);
    color: var(--t1);
    padding: 0 10px;
    font: inherit;
    font-size: var(--fs-13);
    min-width: 0;
  }
  input.field::placeholder {
    color: var(--t4);
  }
  select.field {
    appearance: none;
    padding-right: 26px;
  }
  .pick {
    position: relative;
    display: block;
    min-width: 0;
  }
  .pick :global(.chev) {
    position: absolute;
    right: 8px;
    top: 8px;
    color: var(--t4);
    pointer-events: none;
  }
  .cond {
    display: grid;
    grid-template-columns: 52px minmax(0, 116px) minmax(0, 1fr) 24px;
    gap: 8px;
    align-items: start;
  }
  .value {
    min-width: 0;
  }
  .cond + .cond,
  .note + .cond {
    margin-top: 6px;
  }
  .conj select {
    appearance: none;
    width: 100%;
    height: 30px;
    border: 0;
    background: none;
    color: var(--t4);
    font: inherit;
    font-size: var(--fs-12);
    text-align: right;
    text-align-last: right;
    cursor: pointer;
  }
  .conj select:hover {
    color: var(--t2);
  }
  .remove {
    width: 24px;
    height: 30px;
    display: grid;
    place-items: center;
    border: 0;
    background: none;
    color: var(--t4);
    border-radius: var(--r-small);
    cursor: pointer;
  }
  .remove:hover {
    color: var(--t1);
  }
  .note {
    margin: 4px 0 0 60px;
    font-size: var(--fs-11);
    color: var(--t4);
  }
  .add {
    display: flex;
    gap: 14px;
    margin: 8px 0 0 60px;
  }
  .link {
    border: 0;
    background: none;
    padding: 0;
    color: var(--accent-text);
    font: inherit;
    font-size: var(--fs-12);
    cursor: pointer;
  }
  .link:disabled {
    color: var(--t4);
    cursor: default;
  }
  .extra-label {
    margin-top: 12px;
  }
  .extra {
    margin: 0;
    padding: 8px 10px;
    border-radius: var(--r-control);
    background: var(--panel-raised);
    font-size: var(--fs-12);
    line-height: 18px;
    color: var(--t2);
    overflow-x: auto;
  }
  .check {
    display: flex;
    gap: 8px;
    align-items: center;
    font-size: var(--fs-12);
    color: var(--t2);
  }
  .editor {
    container-type: inline-size;
  }
  .kinds {
    display: flex;
    flex-wrap: wrap;
    gap: 6px 12px;
    padding: 4px 0;
  }
  @container (max-width: 405px) {
    .cond {
      grid-template-columns: 44px minmax(0, 1fr) 24px;
      grid-template-areas: 'conj what remove' '. value .';
    }
    .conj {
      grid-area: conj;
    }
    .what {
      grid-area: what;
    }
    .value {
      grid-area: value;
    }
    .remove {
      grid-area: remove;
    }
    .note,
    .add {
      margin-left: 52px;
    }
  }
</style>
