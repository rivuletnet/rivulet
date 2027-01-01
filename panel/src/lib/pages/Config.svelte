<script lang="ts">
  import { language, plural, tr } from '../locale';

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
  // ${tr('每一项是一个操作：upsert（新增或替换组件）、rename（原位改名）、remove（删除组件）、set（替换 rules、final、dns 等整段）', 'One operation per item: upsert (add or replace), rename, remove or set (replace a section such as rules, final or dns)', 'Одна операция на элемент: upsert (добавить или заменить), rename (переименовать), remove (удалить), set (заменить раздел rules, final, dns и т. д.)')}
  { "op": "upsert", "section": "nodes", "name": "${tr('香港 03', 'Hong Kong 03', 'Гонконг 03')}",
    "value": { "type": "naive", "name": "${tr('香港 03', 'Hong Kong 03', 'Гонконг 03')}", "server": "hk-03.example.net:443" } }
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
  let fileName = $derived(
    view?.file.path?.split('/').pop() ??
      tr('没有配置文件', 'No configuration file', 'Нет файла конфигурации'),
  );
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
      problem = d.length ? tr('修改有错误', 'Changes contain errors', 'В изменениях есть ошибки') : e.message;
    } else if (e instanceof RpcError && e.code === ErrorCode.GenerationConflict) {
      problem = tr(
        '配置在你编辑时被改过了，已经按最新的配置重新预览',
        'Configuration changed while you were editing. Preview refreshed with the latest version.',
        'Во время правки конфигурация изменилась. Предпросмотр обновлён по последней версии.',
      );
    } else if (e instanceof RpcError && e.code === ErrorCode.FileChanged) {
      problem = tr(
        '配置文件在读入之后被别处改过，需要先重新读入配置文件',
        'The configuration file changed on disk. Reload it first.',
        'Файл конфигурации изменился на диске. Сначала перечитайте его.',
      );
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
        app.toast(
          tr(
            '已写入配置文件并应用',
            'Saved configuration file and applied',
            'Файл конфигурации сохранён и применён',
          ),
        );
      } else {
        await rpc.call('overlay.add', {
          patch: draft.patch,
          base_generation: preview.base_generation,
          expires_in_ms: expiry === 'forever' ? null : Number(expiry),
          note: draft.note.trim() || null,
        });
        app.toast(tr('已添加临时修改', 'Temporary change added', 'Добавлено временное изменение'));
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
    await app.run(
      () => app.kernel.rpc.call('overlay.remove', { id: o.id }),
      tr('撤销失败', 'Could not undo', 'Не удалось отменить'),
    );
  }

  function updateRuleSets(tags: string[]) {
    void app.run(
      () => app.updateRuleSets(tags),
      tr('更新规则集失败', 'Could not update rule sets', 'Не удалось обновить наборы правил'),
    );
  }

  async function rollback(generation: number) {
    confirmRollback = null;
    const r = await app.run(
      () => app.kernel.rpc.call('config.rollback', { generation }),
      tr('回滚失败', 'Rollback failed', 'Сбой отката'),
    );
    if (r)
      app.toast(
        tr(
          '已回退配置文件并应用',
          'Configuration file restored and applied',
          'Файл конфигурации восстановлен и применён',
        ),
      );
  }

  let changes = $derived(preview ? describePlan(preview.diff) : '');
  let changeSummary = $derived.by(() => {
    if (!preview) return '';
    const d = preview.diff;
    const n = d.components.length;
    const parts = [
      n ? plural(n, '个组件', ['component', 'components'], ['компонент', 'компонента', 'компонентов']) : '',
      d.route_rules_changed || d.route_settings_changed ? tr('路由', 'Routing', 'Маршрутизация') : '',
      d.dns_rules_changed || d.dns_settings_changed ? 'DNS' : '',
    ].filter(Boolean);
    return parts.join(tr('、', ', ', ', ')) || tr('无', 'None', 'Нет');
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
  <PageHeader title={tr('配置', 'Configuration', 'Конфигурация')} meta={fileName}>
    {#snippet badges()}
      {#if view && !view.file.from_file}
        <Tag
          tone="reject"
          title={tr(
            'config.write 会拒绝，先重新读入配置文件',
            'config.write will be rejected. Reload the configuration file first.',
            'config.write будет отклонён. Сначала перечитайте файл конфигурации.',
          )}
        >
          {tr(
            '生效的配置和文件不一致',
            'Active configuration differs from file',
            'Конфигурация отличается от файла',
          )}
        </Tag>
      {/if}
    {/snippet}
    {#snippet actions()}
      {#if ui.phone}
        <Button icon="rules" href={href('rules')}>{WORDS.rule}</Button>
        <Button icon="device" href={href('device')}>{WORDS.device}</Button>
      {/if}
      <Button icon="edit" href={href('config', 'edit')} disabled={!view?.file.text}>
        {tr('编辑配置文件', 'Edit configuration file', 'Изменить файл конфигурации')}
      </Button>
      <Button icon="plus" onclick={() => start('overlay')} disabled={!app.can('overlay.add') || !!draft}>
        {tr('新增临时修改', 'New temporary change', 'Временное изменение')}
      </Button>
    {/snippet}
  </PageHeader>

  <div class="columns">
    <div class="main">
      {#if draft && editing}
        <Card highlight label={tr('编辑修改', 'Edit change', 'Редактировать изменение')}>
          <div class="editor">
            <div class="ed-head">
              <Tag tone="accent">
                {draft.intent === 'write'
                  ? tr('修改配置文件', 'Modify configuration file', 'Изменить файл конфигурации')
                  : WORDS.overlays}
              </Tag>
              <span class="ed-help">
                {tr(
                  '在配置文件原文上编辑，注释和格式会保留。格式和',
                  'Edits preserve comments and formatting in the original file. Use the same format as',
                  'Комментарии и форматирование исходного файла сохраняются. Формат такой же, как у',
                )} <code>rivulet config edit</code>
                {tr('相同。', '.', '.')}
              </span>
            </div>
            <label class="sr-only" for="patch">{tr('修改内容', 'Changes', 'Изменения')}</label>
            <textarea
              id="patch"
              class="mono"
              bind:value={draft.patch}
              spellcheck="false"
              autocapitalize="off"
              rows="10"></textarea>
            {#if draft.intent === 'overlay'}
              <label class="note-field">
                <span>{tr('说明', 'Note', 'Примечание')}</span>
                <input
                  bind:value={draft.note}
                  placeholder={tr(
                    '比如：排查 status.example.net 的连接问题',
                    'For example, troubleshoot connections to status.example.net',
                    'Например, проверка подключения к status.example.net',
                  )}
                />
              </label>
            {/if}
            {#if problem}
              <div class="problem" role="alert">
                <Icon name="warning" />
                <div>
                  <p>{problem}</p>
                  {#each diagnostics as d, i (i)}
                    <p class="diag num" title={d.message}>
                      {tr(
                        '第 $1 行第 $2 列$3：$4',
                        'Line $1, column $2$3: $4',
                        'Строка $1, столбец $2$3: $4',
                        d.line,
                        d.column,
                        d.path ? tr('（$1）', ' ($1)', ' ($1)', d.path) : '',
                        said(d),
                      )}
                    </p>
                  {/each}
                </div>
              </div>
            {/if}
            <div class="row-actions">
              <Button variant="primary" size="lg" onclick={runPreview} disabled={busy}>
                {busy
                  ? tr('正在预览…', 'Previewing…', 'Подготовка…')
                  : tr('预览修改', 'Preview changes', 'Проверить изменения')}
              </Button>
              <Button variant="ghost" size="lg" onclick={discard}>{tr('取消', 'Cancel', 'Отмена')}</Button>
            </div>
          </div>
        </Card>
      {/if}

      {#if draft && preview}
        <Card highlight flush label={tr('待应用的修改', 'Pending changes', 'Ожидающие изменения')}>
          <div class="pending-head">
            <Tag tone="accent">{tr('待应用', 'Pending', 'Ожидает')}</Tag>
            <span class="pending-title ellipsis">
              {changes || tr('没有实际变化', 'No effective changes', 'Изменений нет')}
            </span>
            <span class="pending-src">{tr('来自你的编辑', 'From your edits', 'Из ваших правок')}</span>
          </div>
          {#if preview.file != null}
            <ConfigDiff {before} after={preview.file} />
          {:else}
            <pre class="ops mono">{draft.patch}</pre>
          {/if}
          <dl class="impact num">
            <div>
              <dt>{tr('改动', 'Changes', 'Изменения')}</dt>
              <dd>{changeSummary}</dd>
            </div>
            <div>
              <dt>{tr('额外重建', 'Additional rebuilds', 'Также пересоздать')}</dt>
              <dd>
                {#if preview.rebuilt?.length}
                  {#each preview.rebuilt as r, i (i)}<span title={r.reason}>
                      {i ? tr('、', ', ', ', ') : ''}{kindLabel(r.kind)}
                      {r.name}
                    </span>{/each}
                {:else}{tr('无', 'None', 'Нет')}{/if}
              </dd>
            </div>
            <div>
              <dt>{tr('影响现有连接', 'Existing connections affected', 'Затронутые подключения')}</dt>
              <dd>
                {preview.affected_flows
                  ? tr('$1 条', '$1', '$1', preview.affected_flows)
                  : tr('无', 'None', 'Нет')}
              </dd>
            </div>
          </dl>
          {#if preview.rebuilt?.length}
            <p class="why">
              {tr(
                '额外重建的原因：$1',
                'Additional rebuild reasons: $1',
                'Причины пересоздания: $1',
                preview.rebuilt
                  .map((r) => tr('$1（$2）', '$1 ($2)', '$1 ($2)', r.name, r.reason))
                  .join(tr('；', '; ', '; ')),
              )}
            </p>
          {/if}
          {#if preview.invalidated?.length}
            <p class="warn">
              <Icon name="warning" />
              {tr(
                '$1 条临时修改会因此失效并被移除：$2',
                'Invalidated temporary changes to remove ($1): $2',
                'Будут удалены временные изменения ($1): $2',
                preview.invalidated.length,
                preview.invalidated.map((i) => i.reason).join(tr('；', '; ', '; ')),
              )}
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
                {tr('写入配置文件并应用', 'Save to file and apply', 'Записать в файл и применить')}
              </Button>
            {/if}
            <div class="split">
              <Button
                variant={draft.intent === 'overlay' || !canWrite ? 'primary' : 'secondary'}
                size="lg"
                onclick={() => commit('overlay')}
                disabled={busy || !app.can('overlay.add')}
              >
                {tr('作为临时修改', 'Apply temporarily', 'Применить временно')}
              </Button>
              <label class="expiry">
                <span class="sr-only">{tr('有效期', 'Duration', 'Срок действия')}</span>
                <select bind:value={expiry}>
                  <option value="1800000">{tr('30 分钟', '30 min', '30 мин')}</option>
                  <option value="3600000">{tr('1 小时', '1 hr', '1 ч')}</option>
                  <option value="86400000">{tr('1 天', '1 day', '1 день')}</option>
                  <option value="forever">{tr('直到我撤销', 'Until I undo it', 'До ручной отмены')}</option>
                </select>
              </label>
            </div>
            <Button variant="ghost" size="lg" onclick={() => (editing = true)}>
              {tr('继续编辑', 'Keep editing', 'Продолжить правку')}
            </Button>
            <span class="spacer"></span>
            <Button variant="ghost" size="lg" onclick={discard}>{tr('放弃', 'Discard', 'Отбросить')}</Button>
          </div>
        </Card>
      {/if}

      <Managed />

      <Card flush label={WORDS.overlays}>
        {#snippet header()}
          <h2 class="card-title">
            {tr(
              '临时修改 · 叠在配置文件之上，不写入文件',
              'Temporary changes · applied over the file without writing to it',
              'Временные изменения · применяются без записи в файл',
            )}
          </h2>
          <span class="count num">{tr('$1 条', '$1', '$1', app.overlays.length)}</span>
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
                    {withAccount(
                      language === 'zh'
                        ? byActor(actorLabel(o.actor, app.me, o.account), '添加')
                        : tr('添加者 $1', 'Added by $1', 'Автор: $1', actorLabel(o.actor, app.me, o.account)),
                      o.account,
                    )} · {ago(o.created_at_ms, app.now)}
                  </span>
                </button>
                {#if o.expires_at_ms}
                  <Tag
                    tone="overlay"
                    size="md"
                    icon="clock"
                    title={tr(
                      '到期后自动撤销',
                      'Automatically undone on expiry',
                      'Автоматическая отмена по истечении срока',
                    )}
                  >
                    {span(o.expires_at_ms - app.now)}
                  </Tag>
                {:else}
                  <Tag size="md">{tr('直到撤销', 'Until undone', 'До отмены')}</Tag>
                {/if}
                <Button size="sm" onclick={() => removeOverlay(o)} disabled={!app.can('overlay.remove')}>
                  {tr('撤销', 'Undo', 'Отменить')}
                </Button>
              </div>
              {#if openOverlay === o.id}
                <pre class="ops mono">{JSON.stringify(o.ops, null, 2)}</pre>
              {/if}
            </li>
          {:else}
            <li class="none">{tr('没有临时修改', 'No temporary changes', 'Временных изменений нет')}</li>
          {/each}
        </ul>
      </Card>

      <Subscriptions />

      <Card flush label={WORDS.ruleSet}>
        {#snippet header()}
          <h2 class="card-title">{WORDS.ruleSet}</h2>
          <span class="count num">{tr('$1 个', '$1', '$1', app.ruleSets.length)}</span>
          {#if app.ruleSets.some((r) => r.type === 'remote')}
            <Button
              size="sm"
              icon="refresh"
              onclick={() => updateRuleSets([])}
              disabled={!app.can('rule_set.update') || app.ruleSetsUpdating.size > 0}
              title={app.can('rule_set.update')
                ? tr(
                    '马上检查所有远程规则集',
                    'Check all remote rule sets now',
                    'Проверить все удалённые наборы правил',
                  )
                : tr(
                    '这个账号不能更新规则集',
                    'This account cannot update rule sets',
                    'Нет прав на обновление наборов правил',
                  )}
            >
              {tr('全部更新', 'Update all', 'Обновить все')}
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
                  {r.source}{r.download_detour
                    ? tr(' · 经 $1', ' · via $1', ' · через $1', r.download_detour)
                    : ''}
                </span>
              </span>
              <span class="rs-entries num">
                {#each v.entries.split(' · ') as part (part)}<span>{part}</span>{/each}
              </span>
              <span class="rs-status num">
                <span class="rs-result {v.tone}">
                  {busy ? tr('正在检查…', 'Checking…', 'Проверка…') : v.status}
                </span>
                {#if v.next && !busy}<span class="rs-next">{v.next}</span>{/if}
              </span>
              <span class="rs-action">
                <Button
                  size="sm"
                  variant="ghost"
                  onclick={() => updateRuleSets([r.name])}
                  disabled={!app.can('rule_set.update') || busy}
                  title={r.type === 'local'
                    ? tr('重新读取这个文件', 'Reload this file', 'Перечитать файл')
                    : tr('马上检查这个规则集', 'Check this rule set now', 'Проверить набор правил')}
                >
                  {r.type === 'local'
                    ? tr('重新读取', 'Reload', 'Перечитать')
                    : tr('更新', 'Update', 'Обновить')}
                </Button>
              </span>
            </li>
          {:else}
            <li class="none">
              {tr('配置里没有规则集', 'No rule sets configured', 'Наборы правил не заданы')}
            </li>
          {/each}
        </ul>
      </Card>
    </div>

    <Card flush label={WORDS.timeline}>
      {#snippet header()}
        <h2 class="card-title">{WORDS.timeline}</h2>
        <span class="count">
          {tr('每一版都可以回到', 'Any version can be restored', 'Можно восстановить любую версию')}
        </span>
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
                <Tag tone="ok">{tr('当前', 'Current', 'Текущая')}</Tag>
              {:else if confirmRollback === v.generation}
                <span class="confirm">
                  <Button size="sm" variant="primary" onclick={() => rollback(v.generation)}>
                    {tr('回到', 'Restore', 'Вернуть')}
                  </Button>
                  <Button size="sm" variant="ghost" onclick={() => (confirmRollback = null)}>
                    {tr('取消', 'Cancel', 'Отмена')}
                  </Button>
                </span>
              {:else}
                <Button
                  size="sm"
                  variant="link"
                  onclick={() => (confirmRollback = v.generation)}
                  disabled={!app.can('config.rollback')}
                >
                  {tr('回到这一版', 'Restore this version', 'Вернуть эту версию')}
                </Button>
              {/if}
            </span>
          </li>
        {:else}
          <li class="none">{tr('还没有历史', 'No history yet', 'История пуста')}</li>
        {/each}
      </ol>
      {#if versions.length > 1}
        <p class="tl-foot">
          {tr(
            '回到某一版只恢复它的配置文件内容，现有的临时修改保留。',
            'Restoring a version restores only the configuration file. Current temporary changes remain active.',
            'Восстановится только файл конфигурации. Временные изменения останутся в силе.',
          )}
        </p>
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
    flex: 1 0 min-content;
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
    overflow-wrap: anywhere;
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
