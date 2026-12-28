<script lang="ts">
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
    <p>{links.restricted ? '没有匹配的连接' : '这段时间没有连接'}</p>
    {#if host}
      <Button
        disabled={!app.can('diagnose.run')}
        onclick={() => host && void app.insight.examine(`${host}:443`)}
      >
        测一下 {host}
      </Button>
    {/if}
    {#if links.elsewhere > 0}
      <Button onclick={() => (links.everywhere = true)}>全部网络有 {links.elsewhere} 条</Button>
    {/if}
    {#if links.restricted}<Button variant="link" onclick={() => links.clear()}>清除筛选</Button>{/if}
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
