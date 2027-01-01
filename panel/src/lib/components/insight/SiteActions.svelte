<script lang="ts">
  import { tr } from '../../locale';

  // What can be done about a site: a test, another way for it alone or for its whole group,
  // and the way back.
  import type { InsightSiteDetail } from '../../api/schema.gen';
  import type { Live } from '../../insight/subjects';
  import { useApp } from '../../stores/context';
  import Button from '../Button.svelte';
  import Dialog from '../Dialog.svelte';
  import ExpirySelect, { DEFAULT_EXPIRY } from '../ExpirySelect.svelte';
  import SwitchAway from './SwitchAway.svelte';
  import SwitchGroup from './SwitchGroup.svelte';

  interface Props {
    detail: InsightSiteDetail;
    live: Live;
  }
  let { detail, live }: Props = $props();
  const app = useApp();
  const { insight } = app;
  const { report } = insight;

  let site = $derived(detail.usage.site);
  let current = $derived(detail.outbounds.find((o) => o.current)?.outbound);
  let reroute = $derived(report.reroute(site, live));
  let change = $derived(report.standing.find((c) => c.group === detail.group));
  let way = $derived(report.better(detail, live));
  let whole = $derived(
    detail.group &&
      current &&
      app.runtime?.groups?.[detail.group]?.manual &&
      app.selected(detail.group) === current
      ? detail.group
      : null,
  );

  let asking = $state(false);
  let expires = $state<number | null>(DEFAULT_EXPIRY);
  let busy = $state(false);
  async function send() {
    if (!way) return;
    busy = true;
    await report.send(detail, live, way.outbound, expires);
    busy = false;
    asking = false;
  }
</script>

<Button
  size="sm"
  disabled={!app.can('diagnose.run')}
  onclick={() => void insight.examine(detail.test_target || site.key)}
>
  {tr('测一下', 'Test', 'Проверить')}
</Button>
{#if reroute}
  <Button
    size="sm"
    disabled={!app.can('overlay.remove')}
    onclick={() => reroute && void report.takeBack(reroute.id)}
  >
    {tr('$1 换回去', 'Switch $1 back', 'Вернуть $1', reroute.target)}
  </Button>
{:else if change}
  <SwitchGroup group={change.group} from={change.to} to={change.from} back />
{:else if way}
  <span class="to">{tr('换到 $1', 'Switch to $1', 'Перейти на $1', app.outbound(way.outbound))}</span>
  <Button
    size="sm"
    variant="primary"
    disabled={!live.latest || !app.can('overlay.add')}
    onclick={() => (asking = true)}
  >
    {tr('只换 $1…', 'Switch only $1…', 'Переключить только $1…', site.name ?? site.key)}
  </Button>
  {#if whole && current}<SwitchGroup group={whole} from={current} to={way.outbound} />{/if}
{:else if current}
  <SwitchAway from={current} />
{/if}

{#if asking && way}
  <Dialog
    title={tr(
      '$1 换到 $2',
      'Switch $1 to $2',
      'Переключить $1 на $2',
      site.name ?? site.key,
      app.outbound(way.outbound),
    )}
    onclose={() => (asking = false)}
  >
    <ExpirySelect bind:value={expires} />
    {#snippet actions()}
      <Button onclick={() => (asking = false)}>{tr('取消', 'Cancel', 'Отмена')}</Button>
      <Button variant="primary" disabled={busy} onclick={send}>{tr('添加', 'Add', 'Добавить')}</Button>
    {/snippet}
  </Dialog>
{/if}

<style>
  .to {
    padding-left: 4px;
    color: var(--t3);
    white-space: nowrap;
  }
</style>
