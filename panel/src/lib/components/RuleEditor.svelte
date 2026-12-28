<script lang="ts">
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
    if (draft.either && i > 0) return row.negate ? '或不' : '或';
    if (row.negate) return i === 0 ? '当不' : '且不';
    return draft.rows.slice(0, i).some((r) => !r.negate) ? '且' : '当';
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
    <span class="label">名字</span>
    <input class="field" bind:value={draft.name} placeholder="可以不填" />
  </label>

  <div>
    <div class="label">条件（{draft.either ? '任一满足' : '全部满足'}）</div>
    {#each draft.rows as row, i (i)}
      <div class="cond">
        <label class="conj">
          <span class="sr-only">第 {i + 1} 个条件成立还是不成立</span>
          <select
            value={row.negate ? 'no' : 'yes'}
            onchange={(e) => update(i, { negate: e.currentTarget.value === 'no' })}
          >
            <option value="yes">{conj(i, { ...row, negate: false })}</option>
            <option value="no">{conj(i, { ...row, negate: true })}</option>
          </select>
        </label>
        <label class="pick what">
          <span class="sr-only">第 {i + 1} 个条件看什么</span>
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
                <option value="true">是</option>
                <option value="false">不是</option>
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
              label="{label(row.field)}的值"
              placeholder={fieldOf(row.field).placeholder ?? '输入后按回车'}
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
          aria-label="去掉第 {i + 1} 个条件"
          title="去掉这个条件"
          onclick={() => (draft.rows = draft.rows.filter((_, j) => j !== i))}
        >
          <Icon name="close" size={14} />
        </button>
      </div>
      {#if row.field === 'mode' && row.values.length}
        <p class="note">模式：{row.values.map(modeLabel).join('、')}</p>
      {/if}
    {/each}
    {#if !draft.rows.length && !extra}<p class="note">没有条件：所有连接都会命中这条规则</p>{/if}
    <div class="add">
      <button type="button" class="link" onclick={() => add(false)}>+ 添加条件</button>
      <button type="button" class="link" onclick={() => add(true)}>+ 添加排除</button>
    </div>
    {#if extra}
      <div class="label extra-label">其他条件（原样保留，在配置文本里修改）</div>
      <pre class="extra mono">{extra}</pre>
    {/if}
  </div>

  {#if hasIp}
    <label class="check">
      <input type="checkbox" bind:checked={draft.resolve} />
      目标是域名时，先解析成 IP 再比较 IP 条件
    </label>
  {/if}

  <label>
    <span class="label">走向</span>
    <span class="pick">
      <select class="field" value={target} onchange={(e) => setTarget(e.currentTarget.value)}>
        {#if draft.action === 'route' && !draft.outbound}<option value="route:">选一个出口…</option>{/if}
        {#each app.outbounds as o (o.name)}
          <option value="route:{o.name}">
            {o.name}{o.role === 'direct' || o.role === 'block' ? '' : ` · ${o.label}`}
          </option>
        {/each}
        <option value="reject:default">拦截（明确拒绝）</option>
        <option value="reject:drop">丢弃（不给任何应答）</option>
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
