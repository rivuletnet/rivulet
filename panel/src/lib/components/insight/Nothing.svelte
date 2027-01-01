<script lang="ts">
  import { tr } from '../../locale';

  // What an empty list says, and the way out of it.
  import { hostIn } from '../../insight/host';
  import { useApp } from '../../stores/context';
  import type { LinksState } from '../../stores/insight.svelte';
  import Button from '../Button.svelte';

  interface Props {
    links: LinksState;
  }
  let { links }: Props = $props();
  const app = useApp();
  let host = $derived(hostIn(links.search));
</script>

{#if app.flows.loaded || links.evidence}
  <div class="nothing">
    <p>
      {links.restricted
        ? tr('没有匹配的连接', 'No matching connections', 'Подходящих подключений нет')
        : tr('这段时间没有连接', 'No connections in this period', 'За этот период нет подключений')}
    </p>
    {#if host}
      <Button
        disabled={!app.can('diagnose.run')}
        onclick={() => host && void app.insight.examine(`${host}:443`)}
      >
        {tr('测一下 $1', 'Test $1', 'Проверить $1', host)}
      </Button>
    {/if}
    {#if links.elsewhere > 0}
      <Button onclick={() => (links.everywhere = true)}>
        {tr('全部网络有 $1 条', 'All networks: $1', 'Во всех сетях: $1', links.elsewhere)}
      </Button>
    {/if}
    {#if links.restricted}<Button variant="link" onclick={() => links.clear()}>
        {tr('清除筛选', 'Clear filters', 'Сбросить фильтры')}
      </Button>{/if}
  </div>
{/if}

<style>
  .nothing {
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 10px;
    padding: 48px 16px;
    color: var(--t3);
    font-size: var(--fs-13);
  }
  p {
    margin: 0;
  }
</style>
