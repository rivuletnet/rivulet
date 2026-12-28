<script lang="ts">
  import { WORDS } from '../words';
  import { ErrorCode, RpcError } from '../api/rpc';
  import { said } from '../config-check';
  import type { ConfigDiagnostic, Overlay, Preview } from '../api/schema.gen';
  import Button from '../components/Button.svelte';
  import Card from '../components/Card.svelte';
  import ConfigDiff from '../components/ConfigDiff.svelte';
  import Dot from '../components/Dot.svelte';
  import Icon from '../components/Icon.svelte';
  import Managed from '../components/Managed.svelte';
  import Subscriptions from '../components/Subscriptions.svelte';
  import PageHeader from '../components/PageHeader.svelte';
  import Tag from '../components/Tag.svelte';
  import { ago, span } from '../format';
  import { actorLabel, byActor, describePlan, kindLabel, overlayTitle, withAccount } from '../history';
  import { ruleSetView } from '../rulesets';
  import { useApp } from '../stores/context';
  import { href } from '../stores/router.svelte';
  import { ui } from '../stores/ui.svelte';

  const app = useApp();

  const EXAMPLE = `[
  // 每一项是一个操作：upsert（新增或替换组件）、rename（原位改名）、remove（删除组件）、set（替换 rules、final、dns 等整段）
  { "op": "upsert", "section": "nodes", "name": "香港 03",
    "value": { "type": "naive", "name": "香港 03", "server": "hk-03.example.net:443" } }
]`;

  type Draft = {
    patch: string;
    /** Where the user meant it to go when they started. */
    intent: 'write' | 'overlay';
    note: string;
  };

  let draft = $state<Draft | null>(null);
  let editing = $state(false);
  let preview = $state<Preview | null>(null);
  let before = $state('');
  let diagnostics = $state<ConfigDiagnostic[]>([]);
  let problem = $state('');
  let busy = $state(false);
  let expiry = $state<'1800000' | '3600000' | '86400000' | 'forever'>('3600000');
  let openOverlay = $state<number | null>(null);
  let confirmRollback = $state<number | null>(null);

  let view = $derived(app.config);
  let fileName = $derived(view?.file.path?.split('/').pop() ?? '没有配置文件');
  let canWrite = $derived(!!view?.file.path && view.file.from_file);
  let versions = $derived([...app.versions].reverse());

  function start(intent: Draft['intent']) {
    draft = { patch: EXAMPLE, intent, note: '' };
    editing = true;
    preview = null;
    diagnostics = [];
    problem = '';
  }

  function discard() {
    draft = null;
    editing = false;
    preview = null;
    diagnostics = [];
    problem = '';
  }

  function explainError(e: unknown): void {
    diagnostics = [];
    if (e instanceof RpcError && e.code === ErrorCode.InvalidConfig) {
      const d = (e.data as { diagnostics?: ConfigDiagnostic[] } | undefined)?.diagnostics ?? [];
      diagnostics = d;
      problem = d.length ? '修改有错误' : e.message;
    } else if (e instanceof RpcError && e.code === ErrorCode.GenerationConflict) {
      problem = '配置在你编辑时被改过了，已经按最新的配置重新预览';
    } else if (e instanceof RpcError && e.code === ErrorCode.FileChanged) {
      problem = '配置文件在读入之后被别处改过，需要先重新读入配置文件';
    } else {
      problem = e instanceof Error ? e.message : String(e);
    }
  }

  async function runPreview() {
    if (!draft) return;
    busy = true;
    problem = '';
    diagnostics = [];
    const { rpc } = app.kernel;
    try {
      const target = canWrite ? 'write' : 'overlay';
      // The file's text as the daemon last read or wrote it is the "before" of the diff.
      before = view?.file.text ?? '';
      preview = await rpc.call('config.plan', { patch: draft.patch, target, file: target === 'write' });
      editing = false;
    } catch (e) {
      explainError(e);
    } finally {
      busy = false;
    }
  }

  async function commit(how: 'write' | 'overlay') {
    if (!draft || !preview) return;
    busy = true;
    const { rpc } = app.kernel;
    try {
      if (how === 'write') {
        await rpc.call('config.write', {
          patch: draft.patch,
          base_generation: preview.base_generation,
        });
        app.toast('已写入配置文件并应用');
      } else {
        await rpc.call('overlay.add', {
          patch: draft.patch,
          base_generation: preview.base_generation,
          expires_in_ms: expiry === 'forever' ? null : Number(expiry),
          note: draft.note.trim() || null,
        });
        app.toast('已添加临时修改');
      }
      discard();
    } catch (e) {
      explainError(e);
      if (e instanceof RpcError && e.code === ErrorCode.GenerationConflict) await runPreview();
    } finally {
      busy = false;
    }
  }

  async function removeOverlay(o: Overlay) {
    await app.run(() => app.kernel.rpc.call('overlay.remove', { id: o.id }), '撤销失败');
  }

  function updateRuleSets(tags: string[]) {
    void app.run(() => app.updateRuleSets(tags), '更新规则集失败');
  }

  async function rollback(generation: number) {
    confirmRollback = null;
    const r = await app.run(() => app.kernel.rpc.call('config.rollback', { generation }), '回滚失败');
    if (r) app.toast('已回退配置文件并应用');
  }

  let changes = $derived(preview ? describePlan(preview.diff) : '');
  let changeSummary = $derived.by(() => {
    if (!preview) return '';
    const d = preview.diff;
    const n = d.components.length;
    const parts = [
      n ? `${n} 个组件` : '',
      d.route_rules_changed || d.route_settings_changed ? '路由' : '',
      d.dns_rules_changed || d.dns_settings_changed ? 'DNS' : '',
    ].filter(Boolean);
    return parts.join('、') || '无';
  });

  const DOTS = {
    change: 'accent',
    overlay: 'overlay',
    removal: 'muted',
    expiry: 'muted',
    rollback: 'accent',
  } as const;
</script>

<div class="page">
  <PageHeader title="配置" meta={fileName}>
    {#snippet badges()}
      {#if view && !view.file.from_file}
        <Tag tone="reject" title="config.write 会拒绝，先重新读入配置文件">生效的配置和文件不一致</Tag>
      {/if}
    {/snippet}
    {#snippet actions()}
      {#if ui.phone}
        <Button icon="rules" href={href('rules')}>{WORDS.rule}</Button>
        <Button icon="device" href={href('device')}>{WORDS.device}</Button>
      {/if}
      <Button icon="edit" href={href('config', 'edit')} disabled={!view?.file.text}>编辑配置文件</Button>
      <Button icon="plus" onclick={() => start('overlay')} disabled={!app.can('overlay.add') || !!draft}>
        新增临时修改
      </Button>
    {/snippet}
  </PageHeader>

  <div class="columns">
    <div class="main">
      {#if draft && editing}
        <Card highlight label="编辑修改">
          <div class="editor">
            <div class="ed-head">
              <Tag tone="accent">{draft.intent === 'write' ? '修改配置文件' : WORDS.overlays}</Tag>
              <span class="ed-help">
                在配置文件原文上编辑，注释和格式会保留。格式和 <code>rivulet config edit</code> 相同。
              </span>
            </div>
            <label class="sr-only" for="patch">修改内容</label>
            <textarea
              id="patch"
              class="mono"
              bind:value={draft.patch}
              spellcheck="false"
              autocapitalize="off"
              rows="10"></textarea>
            {#if draft.intent === 'overlay'}
              <label class="note-field">
                <span>说明</span>
                <input bind:value={draft.note} placeholder="比如：排查 status.example.net 的连接问题" />
              </label>
            {/if}
            {#if problem}
              <div class="problem" role="alert">
                <Icon name="warning" />
                <div>
                  <p>{problem}</p>
                  {#each diagnostics as d, i (i)}
                    <p class="diag num" title={d.message}>
                      第 {d.line} 行第 {d.column} 列{d.path ? `（${d.path}）` : ''}：{said(d)}
                    </p>
                  {/each}
                </div>
              </div>
            {/if}
            <div class="row-actions">
              <Button variant="primary" size="lg" onclick={runPreview} disabled={busy}>
                {busy ? '正在预览…' : '预览修改'}
              </Button>
              <Button variant="ghost" size="lg" onclick={discard}>取消</Button>
            </div>
          </div>
        </Card>
      {/if}

      {#if draft && preview}
        <Card highlight flush label="待应用的修改">
          <div class="pending-head">
            <Tag tone="accent">待应用</Tag>
            <span class="pending-title ellipsis">{changes || '没有实际变化'}</span>
            <span class="pending-src">来自你的编辑</span>
          </div>
          {#if preview.file != null}
            <ConfigDiff {before} after={preview.file} />
          {:else}
            <pre class="ops mono">{draft.patch}</pre>
          {/if}
          <dl class="impact num">
            <div>
              <dt>改动</dt>
              <dd>{changeSummary}</dd>
            </div>
            <div>
              <dt>额外重建</dt>
              <dd>
                {#if preview.rebuilt?.length}
                  {#each preview.rebuilt as r, i (i)}<span title={r.reason}>
                      {i ? '、' : ''}{kindLabel(r.kind)}
                      {r.name}
                    </span>{/each}
                {:else}无{/if}
              </dd>
            </div>
            <div>
              <dt>影响现有连接</dt>
              <dd>{preview.affected_flows ? `${preview.affected_flows} 条` : '无'}</dd>
            </div>
          </dl>
          {#if preview.rebuilt?.length}
            <p class="why">
              额外重建的原因：{preview.rebuilt.map((r) => `${r.name}（${r.reason}）`).join('；')}
            </p>
          {/if}
          {#if preview.invalidated?.length}
            <p class="warn">
              <Icon name="warning" />
              {preview.invalidated.length} 条临时修改会因此失效并被移除：{preview.invalidated
                .map((i) => i.reason)
                .join('；')}
            </p>
          {/if}
          {#if problem}
            <p class="warn" role="alert"><Icon name="warning" />{problem}</p>
          {/if}
          <div class="pending-actions">
            {#if canWrite}
              <Button
                variant={draft.intent === 'write' ? 'primary' : 'secondary'}
                size="lg"
                onclick={() => commit('write')}
                disabled={busy || !app.can('config.write')}
              >
                写入配置文件并应用
              </Button>
            {/if}
            <div class="split">
              <Button
                variant={draft.intent === 'overlay' || !canWrite ? 'primary' : 'secondary'}
                size="lg"
                onclick={() => commit('overlay')}
                disabled={busy || !app.can('overlay.add')}
              >
                作为临时修改
              </Button>
              <label class="expiry">
                <span class="sr-only">有效期</span>
                <select bind:value={expiry}>
                  <option value="1800000">30 分钟</option>
                  <option value="3600000">1 小时</option>
                  <option value="86400000">1 天</option>
                  <option value="forever">直到我撤销</option>
                </select>
              </label>
            </div>
            <Button variant="ghost" size="lg" onclick={() => (editing = true)}>继续编辑</Button>
            <span class="spacer"></span>
            <Button variant="ghost" size="lg" onclick={discard}>放弃</Button>
          </div>
        </Card>
      {/if}

      <Managed />

      <Card flush label={WORDS.overlays}>
        {#snippet header()}
          <h2 class="card-title">临时修改 · 叠在配置文件之上，不写入文件</h2>
          <span class="count num">{app.overlays.length} 条</span>
        {/snippet}
        <ul class="overlays">
          {#each app.overlays as o (o.id)}
            <li>
              <div class="ov-row">
                <button
                  type="button"
                  class="ov-main"
                  aria-expanded={openOverlay === o.id}
                  onclick={() => (openOverlay = openOverlay === o.id ? null : o.id)}
                >
                  <span class="ov-what ellipsis">{overlayTitle(o)}</span>
                  <span class="ov-who num">
                    {withAccount(byActor(actorLabel(o.actor, app.me, o.account), '添加'), o.account)} · {ago(
                      o.created_at_ms,
                      app.now,
                    )}
                  </span>
                </button>
                {#if o.expires_at_ms}
                  <Tag tone="overlay" size="md" icon="clock" title="到期后自动撤销">
                    {span(o.expires_at_ms - app.now)}
                  </Tag>
                {:else}
                  <Tag size="md">直到撤销</Tag>
                {/if}
                <Button size="sm" onclick={() => removeOverlay(o)} disabled={!app.can('overlay.remove')}>
                  撤销
                </Button>
              </div>
              {#if openOverlay === o.id}
                <pre class="ops mono">{JSON.stringify(o.ops, null, 2)}</pre>
              {/if}
            </li>
          {:else}
            <li class="none">没有临时修改</li>
          {/each}
        </ul>
      </Card>

      <Subscriptions />

      <Card flush label={WORDS.ruleSet}>
        {#snippet header()}
          <h2 class="card-title">{WORDS.ruleSet}</h2>
          <span class="count num">{app.ruleSets.length} 个</span>
          {#if app.ruleSets.some((r) => r.type === 'remote')}
            <Button
              size="sm"
              icon="refresh"
              onclick={() => updateRuleSets([])}
              disabled={!app.can('rule_set.update') || app.ruleSetsUpdating.size > 0}
              title={app.can('rule_set.update') ? '马上检查所有远程规则集' : '这个账号不能更新规则集'}
            >
              全部更新
            </Button>
          {/if}
        {/snippet}
        <ul class="rulesets">
          {#each app.ruleSets as r (r.name)}
            {@const v = ruleSetView(r, app.now)}
            {@const busy = !!app.ruleSetsUpdating.has(r.name)}
            <li>
              <span class="rs-name">
                <span class="rs-tag">
                  {r.name}<Tag size="xs" tone={r.type === 'remote' ? 'accent' : 'neutral'}>{v.kind}</Tag>
                </span>
                <span class="rs-source mono ellipsis" title={r.path ?? r.source}>
                  {r.source}{r.download_detour ? ` · 经 ${r.download_detour}` : ''}
                </span>
              </span>
              <span class="rs-entries num">
                {#each v.entries.split(' · ') as part (part)}<span>{part}</span>{/each}
              </span>
              <span class="rs-status num">
                <span class="rs-result {v.tone}">{busy ? '正在检查…' : v.status}</span>
                {#if v.next && !busy}<span class="rs-next">{v.next}</span>{/if}
              </span>
              <span class="rs-action">
                <Button
                  size="sm"
                  variant="ghost"
                  onclick={() => updateRuleSets([r.name])}
                  disabled={!app.can('rule_set.update') || busy}
                  title={r.type === 'local' ? '重新读取这个文件' : '马上检查这个规则集'}
                >
                  {r.type === 'local' ? '重新读取' : '更新'}
                </Button>
              </span>
            </li>
          {:else}
            <li class="none">配置里没有规则集</li>
          {/each}
        </ul>
      </Card>
    </div>

    <Card flush label={WORDS.timeline}>
      {#snippet header()}
        <h2 class="card-title">{WORDS.timeline}</h2>
        <span class="count">每一版都可以回到</span>
      {/snippet}
      <ol class="timeline">
        {#each versions as v, i (v.generation)}
          <li>
            <Dot tone={DOTS[v.kind]} />
            <span class="tl-text">
              <span class="tl-what">{v.what}</span>
              {#if v.detail}<span class="tl-detail">{v.detail}</span>{/if}
              <span class="tl-meta num">
                {withAccount(v.who, v.account)} · {ago(v.at, app.now)}
              </span>
            </span>
            <span class="tl-action">
              {#if i === 0}
                <Tag tone="ok">当前</Tag>
              {:else if confirmRollback === v.generation}
                <span class="confirm">
                  <Button size="sm" variant="primary" onclick={() => rollback(v.generation)}>回到</Button>
                  <Button size="sm" variant="ghost" onclick={() => (confirmRollback = null)}>取消</Button>
                </span>
              {:else}
                <Button
                  size="sm"
                  variant="link"
                  onclick={() => (confirmRollback = v.generation)}
                  disabled={!app.can('config.rollback')}
                >
                  回到这一版
                </Button>
              {/if}
            </span>
          </li>
        {:else}
          <li class="none">还没有历史</li>
        {/each}
      </ol>
      {#if versions.length > 1}
        <p class="tl-foot">回到某一版只恢复它的配置文件内容，现有的临时修改保留。</p>
      {/if}
    </Card>
  </div>
</div>

<style>
  .page {
    display: flex;
    flex-direction: column;
    gap: 16px;
  }
  .columns {
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(300px, 360px);
    gap: 16px;
    align-items: start;
  }
  .main {
    display: flex;
    flex-direction: column;
    gap: 16px;
    min-width: 0;
  }
  .card-title {
    margin: 0;
    flex: 1;
    min-width: 0;
    font-size: var(--fs-12);
    line-height: 16px;
    font-weight: 400;
    color: var(--t3);
  }
  .count {
    font-size: var(--fs-12);
    color: var(--t4);
  }

  .editor {
    display: flex;
    flex-direction: column;
    gap: 12px;
    padding: 14px 0 16px;
  }
  .ed-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 10px;
  }
  .ed-help {
    font-size: var(--fs-12);
    line-height: 16px;
    color: var(--t4);
  }
  code {
    font-family: var(--mono);
    font-size: var(--fs-11);
    color: var(--t3);
  }
  textarea {
    width: 100%;
    min-height: 200px;
    padding: 12px;
    border-radius: var(--r-control);
    border: 1px solid var(--panel-border);
    background: var(--panel-page);
    color: var(--t1);
    font-size: var(--fs-12);
    line-height: 20px;
    resize: vertical;
    outline: none;
    tab-size: 2;
  }
  textarea:focus {
    border-color: var(--accent);
  }
  .note-field {
    display: flex;
    align-items: center;
    gap: 10px;
    font-size: var(--fs-13);
    color: var(--t3);
  }
  .note-field input {
    flex: 1;
    min-width: 0;
    height: var(--h-button);
    padding: 0 10px;
    border-radius: var(--r-control);
    border: 1px solid var(--panel-border);
    background: var(--panel-raised);
    color: var(--t1);
    font-size: var(--fs-13);
    outline: none;
  }
  .note-field input:focus {
    border-color: var(--accent);
  }
  .note-field input::placeholder {
    color: var(--t4);
  }
  .problem {
    display: flex;
    gap: 8px;
    padding: 10px 12px;
    border-radius: var(--r-control);
    background: var(--danger-tint);
    color: var(--danger);
    font-size: var(--fs-13);
    line-height: 18px;
  }
  .problem p {
    margin: 0;
  }
  .problem :global(svg) {
    margin-top: 1px;
  }
  .diag {
    color: var(--t2);
    font-size: var(--fs-12);
  }
  .row-actions {
    display: flex;
    gap: 8px;
  }

  .pending-head {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 14px 16px 12px;
  }
  .pending-title {
    font-size: var(--fs-14);
    line-height: 20px;
    font-weight: 600;
  }
  .pending-src {
    margin-left: auto;
    flex: none;
    font-size: var(--fs-12);
    color: var(--t4);
  }
  .pending-head + :global(.diff),
  .ops {
    border-top: 1px solid var(--line);
    border-bottom: 1px solid var(--line);
  }
  .ops {
    margin: 0;
    padding: 12px 16px;
    background: var(--panel-page);
    font-size: var(--fs-12);
    line-height: 20px;
    color: var(--t3);
    overflow-x: auto;
  }
  .impact {
    margin: 0;
    padding: 12px 16px;
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: 12px;
  }
  .impact div {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }
  .impact dt {
    font-size: var(--fs-11);
    line-height: 14px;
    color: var(--t4);
  }
  .impact dd {
    margin: 0;
    font-size: var(--fs-13);
  }
  .why {
    margin: -4px 16px 12px;
    font-size: var(--fs-12);
    line-height: 16px;
    color: var(--t4);
  }
  .warn {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    margin: 0 16px 12px;
    font-size: var(--fs-12);
    line-height: 16px;
    color: var(--reject);
  }
  .pending-actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    padding: 12px 16px;
    border-top: 1px solid var(--line);
  }
  .spacer {
    flex: 1;
  }
  .split {
    display: inline-flex;
    border-radius: var(--r-control);
    background: var(--panel-raised2);
  }
  .split :global(.btn) {
    border-radius: var(--r-control) 0 0 var(--r-control);
  }
  .expiry {
    display: inline-flex;
    align-items: center;
    border-left: 1px solid var(--panel-border);
  }
  .expiry select {
    height: var(--h-button-lg);
    padding: 0 8px;
    border: 0;
    background: transparent;
    color: var(--t2);
    font-size: var(--fs-13);
  }

  .overlays,
  .timeline {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .overlays li {
    border-top: 1px solid var(--line);
  }
  .ov-row {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto auto;
    column-gap: 12px;
    align-items: center;
    min-height: 52px;
    padding: 0 16px;
  }
  .ov-main {
    display: flex;
    flex-direction: column;
    min-width: 0;
    padding: 8px 0;
    border: 0;
    background: none;
    color: var(--t1);
    text-align: left;
  }
  .ov-what {
    font-size: var(--fs-13);
    line-height: 18px;
  }
  .ov-who {
    font-size: var(--fs-12);
    line-height: 16px;
    color: var(--t4);
  }
  .overlays .ops {
    border-bottom: 0;
  }
  .none {
    padding: 12px 16px;
    border-top: 1px solid var(--line);
    font-size: var(--fs-13);
    color: var(--t4);
  }
  .rulesets {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .rulesets li:not(.none) {
    display: grid;
    grid-template-columns: minmax(0, 1.3fr) 112px minmax(0, 1.4fr) auto;
    column-gap: 14px;
    align-items: center;
    min-height: 52px;
    padding: 6px 12px 6px 16px;
    border-top: 1px solid var(--line);
  }
  .rs-name,
  .rs-status {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }
  .rs-tag {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    font-size: var(--fs-13);
    line-height: 18px;
  }
  .rs-source {
    font-size: var(--fs-11);
    line-height: 14px;
    color: var(--t4);
  }
  .rs-entries {
    display: flex;
    flex-direction: column;
    font-size: var(--fs-12);
    text-align: right;
    color: var(--t2);
  }
  .rs-result {
    font-size: var(--fs-12);
    line-height: 16px;
    color: var(--t3);
  }
  .rs-result.ok {
    color: var(--t2);
  }
  .rs-result.danger {
    color: var(--danger);
  }
  .rs-next {
    font-size: var(--fs-11);
    line-height: 14px;
    color: var(--t4);
  }
  .timeline li:not(.none) {
    display: grid;
    grid-template-columns: 14px minmax(0, 1fr) auto;
    column-gap: 10px;
    padding: 10px 16px;
    border-top: 1px solid var(--line);
  }
  .timeline li :global(.dot) {
    margin-top: 7px;
    justify-self: center;
  }
  .tl-text {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }
  .tl-what {
    font-size: var(--fs-13);
    line-height: 18px;
  }
  .tl-detail {
    font-size: var(--fs-12);
    line-height: 16px;
    color: var(--t2);
    overflow-wrap: anywhere;
  }
  .tl-meta {
    font-size: var(--fs-12);
    line-height: 16px;
    color: var(--t4);
  }
  .tl-action {
    display: flex;
    align-items: flex-start;
  }
  .confirm {
    display: inline-flex;
    gap: 4px;
  }
  .tl-foot {
    margin: 0;
    padding: 10px 16px 12px;
    border-top: 1px solid var(--line);
    font-size: var(--fs-11);
    line-height: 14px;
    color: var(--t4);
  }
  @media (max-width: 1080px) {
    .columns {
      grid-template-columns: minmax(0, 1fr);
    }
  }
  @media (max-width: 760px) {
    .rulesets li:not(.none) {
      grid-template-columns: minmax(0, 1fr) auto;
      row-gap: 4px;
      padding: 10px 12px 10px 16px;
    }
    .rs-entries {
      grid-column: 2;
      grid-row: 1;
    }
    .rs-status {
      grid-column: 1;
    }
    .rs-action {
      grid-column: 2;
      grid-row: 2;
    }
    .impact {
      grid-template-columns: minmax(0, 1fr);
      gap: 8px;
    }
    .impact div {
      flex-direction: row;
      justify-content: space-between;
    }
    .pending-head {
      flex-wrap: wrap;
    }
    .pending-src {
      display: none;
    }
    .ov-row {
      column-gap: 8px;
      padding: 4px 16px;
    }
    .ov-what {
      white-space: normal;
    }
    .pending-actions {
      display: grid;
      grid-template-columns: repeat(2, minmax(0, 1fr));
    }
    .pending-actions > :global(.btn:first-child),
    .split {
      grid-column: 1 / -1;
    }
    .split :global(.btn) {
      flex: 1;
    }
    .spacer {
      display: none;
    }
  }
</style>
