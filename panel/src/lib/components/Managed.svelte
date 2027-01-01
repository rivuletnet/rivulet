<script lang="ts">
  import { plural, tr } from '../locale';

  import { bare, WORDS } from '../words';
  // The provider of a managed configuration: where from, in which format, how current, the
  // last check; checking now, and taking the configuration over (the provider's sections go
  // into the file and stop following it).
  import { ago, span, timeOfDay } from '../format';
  import {
    cachedDownload,
    currentMs,
    formatLabel,
    host,
    managedFailureText,
    managedSkipped,
    plan,
  } from '../sources';
  import { useApp } from '../stores/context';
  import Button from './Button.svelte';
  import Card from './Card.svelte';
  import Dot from './Dot.svelte';

  const app = useApp();
  let confirming = $state(false);

  let m = $derived(app.managed);
  let left = $derived(plan(m?.userinfo));
  let updated = $derived(m ? currentMs(m.checked_at_ms, m.updated_at_ms, !!m.failure) : null);
  let skipped = $derived(m ? managedSkipped(m) : 0);

  async function takeover() {
    const ok = await app.run(
      () => app.takeover(),
      tr('修改失败', 'Could not make changes', 'Не удалось внести изменения'),
    );
    confirming = false;
    if (ok !== undefined)
      app.toast(tr('已改成自定义', 'Switched to custom configuration', 'Выбрана собственная конфигурация'));
  }
</script>

{#if m}
  <Card flush label={WORDS.subscription}>
    {#snippet header()}
      <h2 class="card-title">{WORDS.subscription}</h2>
    {/snippet}
    <dl class="facts num">
      <dt>{tr('来源', 'Source', 'Источник')}</dt>
      <dd class="ellipsis" title={m.source}>{m.name ?? host(m.source)}</dd>
      {#if formatLabel(m.format)}
        <dt>{tr('格式', 'Format', 'Формат')}</dt>
        <dd>{formatLabel(m.format)}</dd>
      {/if}
      {#if m.pending}
        <dt>{tr('状态', 'Status', 'Состояние')}</dt>
        <dd class="warn" title={m.pending.reason}><Dot tone="overlay" />{bare('managed.pending')}</dd>
      {/if}
      {#if updated}
        <dt>{tr('更新于', 'Updated', 'Обновлено')}</dt>
        <dd>{timeOfDay(updated)} · {ago(updated, app.now)}</dd>
      {/if}
      {#if m.update_interval_ms}
        <dt>{tr('更新间隔', 'Update interval', 'Период обновления')}</dt>
        <dd>{span(m.update_interval_ms)}</dd>
      {/if}
      {#if left}
        <dt>{WORDS.traffic}</dt>
        <dd>{left}</dd>
      {/if}
      {#if m.failure}
        <dt>{tr('上次检查', 'Last check', 'Последняя проверка')}</dt>
        {@const cached = cachedDownload(m.failure.code, m.updated_at_ms, app.now)}
        {#if cached}
          <dd class="cached" title={m.failure.error}>{cached}</dd>
        {:else}
          <dd class="fail" title={m.failure.error}>
            <Dot tone="reject" />{managedFailureText(m.failure, app.now)}
          </dd>
        {/if}
      {/if}
      {#if skipped}
        <dt>{tr('跳过', 'Skipped', 'Пропущено')}</dt>
        <dd>{plural(skipped, '项', ['item', 'items'], ['элемент', 'элемента', 'элементов'])}</dd>
      {/if}
    </dl>
    <div class="actions">
      {#if confirming}
        <span class="ask">
          {tr(
            '改了以后，规则不再跟着机场更新。',
            'Your provider will no longer update the rules.',
            'Правила больше не будут обновляться поставщиком.',
          )}
        </span>
        <span class="grow"></span>
        <Button size="sm" variant="ghost" onclick={() => (confirming = false)} disabled={app.managedBusy}>
          {tr('取消', 'Cancel', 'Отмена')}
        </Button>
        <Button size="sm" variant="primary" onclick={takeover} disabled={app.managedBusy}>
          {tr('改', 'Switch', 'Перейти')}
        </Button>
      {:else}
        <Button
          size="sm"
          icon="refresh"
          onclick={() =>
            void app.run(
              () => app.updateManaged(),
              tr('检查更新失败', 'Update check failed', 'Не удалось проверить обновления'),
            )}
          disabled={!app.can('managed.update') || app.managedBusy}
        >
          {app.managedBusy
            ? tr('正在检查…', 'Checking…', 'Проверка…')
            : tr('检查更新', 'Check for updates', 'Проверить обновления')}
        </Button>
        <span class="grow"></span>
        <Button
          size="sm"
          variant="ghost"
          onclick={() => (confirming = true)}
          disabled={!app.can('config.takeover') || app.managedBusy || !!m.pending}
        >
          {tr('改成自定义…', 'Switch to custom…', 'Настроить вручную…')}
        </Button>
      {/if}
    </div>
  </Card>
{/if}

<style>
  .cached {
    color: var(--t3);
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
  .facts {
    display: grid;
    grid-template-columns: 72px minmax(0, 1fr);
    margin: 0;
    padding: 4px 16px 0;
    font-size: var(--fs-13);
    line-height: 18px;
  }
  .facts dt,
  .facts dd {
    padding: 8px 0;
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
    color: var(--t1);
  }
  .warn,
  .fail {
    display: inline-flex;
    align-items: center;
    gap: 8px;
  }
  .fail {
    color: var(--reject) !important;
  }
  .actions {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 10px 16px 14px;
    border-top: 1px solid var(--line);
  }
  .ask {
    font-size: var(--fs-13);
  }
  .grow {
    flex: 1;
  }
</style>
