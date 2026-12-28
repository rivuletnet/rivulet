<script lang="ts">
  import { WORDS } from '../words';
  // This device's settings: the local proxy, TUN and the endpoints' identities here, edited
  // as forms from the configuration schema and saved with `device.set` against the
  // generation they were read at. The panel's own section is read only over HTTP.
  import { onMount } from 'svelte';
  import { ErrorCode, RpcError } from '../api/rpc';
  import type { ConfigDiagnostic, DeviceSettings } from '../api/schema.gen';
  import type { FieldSpec } from '../catalog';
  import { said } from '../config-check';
  import Button from '../components/Button.svelte';
  import Card from '../components/Card.svelte';
  import Icon from '../components/Icon.svelte';
  import PageHeader from '../components/PageHeader.svelte';
  import SchemaField from '../components/SchemaField.svelte';
  import Tag from '../components/Tag.svelte';
  import {
    DEVICE_SCHEMA,
    activeListener,
    deviceChanges,
    endpointEntries,
    endpointFields,
    identityValue,
    panelFacts,
    shownValue,
    splitFields,
    toggleProxy,
    withField,
    withIdentity,
  } from '../device';
  import { useApp } from '../stores/context';

  type Obj = Record<string, unknown>;
  const isObj = (v: unknown): v is Obj => typeof v === 'object' && v !== null && !Array.isArray(v);

  const app = useApp();

  /** What the kernel last returned; edits are made against its generation. */
  let base = $state<DeviceSettings | null>(null);
  let draft = $state<Obj>({});
  let loadError = $state('');
  let saving = $state(false);
  let problem = $state('');
  /** Settings changed elsewhere since `base` was read. */
  let conflict = $state<DeviceSettings | null>(null);
  let open = $state<Record<string, boolean>>({});

  let changes = $derived(base ? deviceChanges(base.settings, draft) : {});
  let dirty = $derived(Object.keys(changes).length > 0);
  let canEdit = $derived(app.can('device.set'));
  let catalog = $derived(app.catalog);
  let fields = $derived({
    proxy: catalog.fieldsOf(DEVICE_SCHEMA.proxy),
    tun: catalog.fieldsOf(DEVICE_SCHEMA.tun),
    endpoint: catalog.fieldsOf(DEVICE_SCHEMA.endpoint),
    peer: catalog.fieldsOf(DEVICE_SCHEMA.peer).find((f) => f.name === 'pre_shared_key'),
  });
  let endpoints = $derived(endpointEntries(app.config?.config, draft));
  let panel = $derived(panelFacts(base?.settings));
  /** The UDP port an endpoint's sockets are bound to, from `state.get`. */
  let bound = $derived(
    new Map(
      (app.runtime?.components ?? [])
        .filter((c) => c.kind === 'endpoint' && c.listen_port)
        .map((c) => [c.name, c.listen_port as number]),
    ),
  );
  let issues = $derived.by(() => {
    const index = catalog.index;
    if (!index) return [];
    return (['proxy', 'tun'] as const).flatMap((k) =>
      draft[k] === undefined ? [] : index.validateAs(DEVICE_SCHEMA[k], draft[k]),
    );
  });

  async function load() {
    loadError = '';
    try {
      const d = await app.kernel.rpc.call('device.get', {});
      base = d;
      draft = structuredClone(isObj(d.settings) ? d.settings : {});
      conflict = null;
      problem = '';
    } catch (e) {
      loadError = e instanceof Error ? e.message : String(e);
    }
  }
  onMount(() => void app.schema().then(load, load));

  function part(key: 'proxy' | 'tun', name: string): unknown {
    const p = draft[key];
    if (key === 'proxy' && name === 'enabled') return !!activeListener(p);
    return isObj(p) ? p[name] : undefined;
  }

  function setPart(key: 'proxy' | 'tun', name: string, v: unknown) {
    if (key === 'proxy' && name === 'enabled') {
      const saved = isObj(base?.settings) ? base.settings.proxy : undefined;
      draft.proxy = toggleProxy(draft.proxy, saved, v === true);
    } else draft = withField(draft, key, withField(draft[key], name, v)) ?? {};
  }

  function setEndpoint(endpoint: string, name: string, v: unknown) {
    const ids = isObj(draft.endpoints) ? draft.endpoints : undefined;
    draft =
      withField(draft, 'endpoints', withField(ids, endpoint, withIdentity(ids?.[endpoint], name, v))) ?? {};
  }

  function explain(e: unknown): string {
    if (e instanceof RpcError && e.code === ErrorCode.InvalidConfig) {
      const d = (e.data as { diagnostics?: ConfigDiagnostic[] } | undefined)?.diagnostics?.[0];
      return d ? `${d.path ?? ''} ${said(d)}`.trim() : '内核检查没有通过';
    }
    if (e instanceof RpcError && e.code === ErrorCode.Forbidden) return '这个账号的操作级别不够';
    return e instanceof Error ? e.message : String(e);
  }

  async function send(generation: number) {
    await app.kernel.rpc.call('device.set', { base_generation: generation, changes });
    app.toast('本机设置已保存');
    await load();
  }

  async function save() {
    if (!base || !dirty) return;
    saving = true;
    problem = '';
    try {
      await send(base.generation);
    } catch (e) {
      if (e instanceof RpcError && e.code === ErrorCode.GenerationConflict) {
        // The generation also moves with the profile; only a change to these settings asks.
        const fresh = await app.kernel.rpc.call('device.get', {});
        if (JSON.stringify(fresh.settings) === JSON.stringify(base.settings)) {
          try {
            await send(fresh.generation);
          } catch (again) {
            problem = explain(again);
          }
        } else conflict = fresh;
      } else problem = explain(e);
    } finally {
      saving = false;
    }
  }

  /** Saves only the parts changed here on top of the settings as they are now. */
  async function saveOnLatest() {
    if (!conflict) return;
    const latest = conflict;
    saving = true;
    problem = '';
    try {
      base = latest;
      await send(latest.generation);
    } catch (e) {
      problem = explain(e);
    } finally {
      saving = false;
    }
  }

  function revert() {
    draft = structuredClone(isObj(base?.settings) ? base.settings : {});
    problem = '';
  }
</script>

{#snippet field(
  f: FieldSpec,
  valueOf: (name: string) => unknown,
  onchange: (name: string, v: unknown) => void,
)}
  {@const shown = shownValue(f.name, valueOf(f.name))}
  <SchemaField
    field={f}
    value={shown.value}
    placeholder={shown.placeholder}
    index={catalog.index}
    subfields={catalog.subfields(f)}
    onchange={(v) => onchange(f.name, v)}
  />
{/snippet}

{#snippet form(
  list: FieldSpec[],
  valueOf: (name: string) => unknown,
  onchange: (name: string, v: unknown) => void,
  key: string,
)}
  {@const split = splitFields(list, valueOf)}
  <div class="fields">
    {#each split.set as f (f.name)}
      {@render field(f, valueOf, onchange)}
    {/each}
    {#if split.more.length}
      <button type="button" class="more" aria-expanded={!!open[key]} onclick={() => (open[key] = !open[key])}>
        <Icon name={open[key] ? 'chevron-down' : 'chevron-right'} size={14} />
        <span class="ellipsis">更多：{split.more.map((f) => f.title).join('、')}</span>
      </button>
      {#if open[key]}
        {#each split.more as f (f.name)}
          {@render field(f, valueOf, onchange)}
        {/each}
      {/if}
    {/if}
  </div>
{/snippet}

<div class="page">
  <PageHeader title={WORDS.device}>
    {#snippet actions()}
      {#if dirty}
        <Button variant="ghost" onclick={revert} disabled={saving}>还原</Button>
        <Button
          variant="primary"
          onclick={save}
          disabled={!canEdit || saving || !!conflict || issues.length > 0}
          title={issues[0]?.message}
        >
          {saving ? '正在保存…' : '保存'}
        </Button>
      {/if}
    {/snippet}
  </PageHeader>

  {#if loadError}
    <p class="problem">{loadError}</p>
  {/if}
  {#if conflict}
    <div class="conflict" role="alert">
      <Icon name="warning" size={16} />
      <span class="grow">本机设置在别处改过</span>
      <Button size="sm" variant="ghost" onclick={load} disabled={saving}>载入最新的</Button>
      <Button size="sm" variant="primary" onclick={saveOnLatest} disabled={saving}>只保存我改的</Button>
    </div>
  {/if}
  {#if problem}
    <p class="problem" role="alert">{problem}</p>
  {/if}

  {#if base}
    <fieldset class="cards" disabled={!canEdit}>
      <Card title="本机代理">
        {@render form(
          fields.proxy,
          (n) => part('proxy', n),
          (n, v) => setPart('proxy', n, v),
          'proxy',
        )}
      </Card>

      <Card title="TUN">
        {@render form(
          fields.tun,
          (n) => part('tun', n),
          (n, v) => setPart('tun', n, v),
          'tun',
        )}
      </Card>

      {#each endpoints as e (e.name)}
        {@const id = isObj(draft.endpoints) ? draft.endpoints[e.name] : undefined}
        {@const port = bound.get(e.name)}
        <Card label="端点 {e.name}">
          {#snippet header()}
            <h2 class="card-title">
              {e.name}
              {#if e.type}<Tag size="xs">{catalog.label(e.type)}</Tag>{:else}<Tag size="xs">
                  不在当前配置里
                </Tag>{/if}
            </h2>
            {#if port && !(isObj(id) && typeof id.listen_port === 'number' && id.listen_port > 0)}
              <span class="bound num">实际端口 {port}</span>
            {/if}
          {/snippet}
          {@render form(
            endpointFields(fields.endpoint, fields.peer, e.type, app.config?.config, e.name),
            (n) => identityValue(id, n),
            (n, v) => setEndpoint(e.name, n, v),
            `ep-${e.name}`,
          )}
        </Card>
      {/each}
    </fieldset>

    <Card label="面板">
      {#snippet header()}
        <h2 class="card-title">面板</h2>
        <span class="lock" title="只能从配置文件或本机命令行修改"><Icon name="lock" size={14} /></span>
      {/snippet}
      <dl class="facts num">
        <dt>监听</dt>
        <dd class="mono">{panel.listen ?? WORDS.off}</dd>
        {#if panel.listen}
          <dt>TLS</dt>
          <dd>{panel.tls ? '开' : WORDS.off}</dd>
          <dt>登录有效期</dt>
          <dd>{panel.session}</dd>
        {/if}
        <dt>账户</dt>
        <dd>{panel.accounts} 个</dd>
      </dl>
    </Card>
  {/if}
</div>

<style>
  .page {
    display: flex;
    flex-direction: column;
    gap: 16px;
    max-width: 720px;
  }
  .cards {
    display: flex;
    flex-direction: column;
    gap: 16px;
    min-width: 0;
    margin: 0;
    padding: 0;
    border: 0;
  }
  .fields {
    display: flex;
    flex-direction: column;
    gap: 12px;
    padding: 14px 0 16px;
  }
  .more {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    padding: 0;
    border: 0;
    background: none;
    color: var(--t3);
    font-size: var(--fs-12);
    text-align: left;
  }
  .card-title {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    flex: 1;
    min-width: 0;
    margin: 0;
    font-size: var(--fs-12);
    line-height: 16px;
    font-weight: 400;
    color: var(--t3);
  }
  .bound {
    font-size: var(--fs-12);
    color: var(--t3);
  }
  .lock {
    display: inline-flex;
    color: var(--t4);
  }
  .facts {
    display: grid;
    grid-template-columns: 96px minmax(0, 1fr);
    margin: 0;
    padding: 4px 0 8px;
    font-size: var(--fs-13);
    line-height: 18px;
  }
  .facts dt,
  .facts dd {
    padding: 9px 0;
    border-top: 1px solid var(--line);
  }
  .facts dt:first-of-type,
  .facts dt:first-of-type + dd {
    border-top: 0;
  }
  .facts dt {
    color: var(--t3);
  }
  .facts dd {
    margin: 0;
  }
  .conflict {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 10px 14px;
    border-radius: var(--r-card);
    background: var(--temporary-tint);
    border: 1px solid var(--temporary-border);
    color: var(--t1);
    font-size: var(--fs-13);
  }
  .conflict :global(svg) {
    color: var(--temporary);
  }
  .grow {
    flex: 1;
  }
  .problem {
    margin: 0;
    font-size: var(--fs-13);
    color: var(--danger);
  }
</style>
