<script lang="ts">
  // Which recent flows a rule change would send elsewhere: `route.preview` evaluates the
  // flows the kernel keeps under the candidate rules, without sending anything.
  import type { RouteOutcome, RoutePreview } from '../api/schema.gen';
  import type { PatchOp } from '../patch';
  import { sniffLabel } from '../flows';
  import { useApp } from '../stores/context';
  import OutboundTag from './OutboundTag.svelte';

  interface Props {
    /** The change, as operations on the configuration in effect. */
    ops: PatchOp[];
    /** What the change is, for the sentence: `把 geosite-apple-cn 去掉后`. */
    what?: string;
  }
  let { ops, what = '改动后' }: Props = $props();
  const app = useApp();

  let result = $state<RoutePreview | null>(null);
  let failure = $state('');
  let loading = $state(false);
  let patch = $derived(JSON.stringify(ops));
  let seq = 0;

  $effect(() => {
    const p = patch;
    const mine = ++seq;
    loading = true;
    failure = '';
    // Typing changes the rule on every key; ask once the typing pauses.
    const timer = setTimeout(() => {
      app.kernel.rpc.call('route.preview', { patch: p, target: 'overlay' }).then(
        (r) => {
          if (mine !== seq) return;
          result = r;
          loading = false;
        },
        (e: unknown) => {
          if (mine !== seq) return;
          loading = false;
          result = null;
          failure = e instanceof Error ? e.message : String(e);
        },
      );
    }, 350);
    return () => clearTimeout(timer);
  });

  function shown(c: RoutePreview['changed'][number]): string {
    return c.domain || c.destination.replace(/:\d+$/, '');
  }
  const SHOWN = 4;
  let others = $derived(Math.max(0, (result?.changed.length ?? 0) - SHOWN));
  const target = (o: RouteOutcome) => (o.reject ? { reject: true as const } : { tag: o.outbound ?? '' });
</script>

<div class="impact" aria-live="polite" aria-busy={loading}>
  {#if failure}
    <p class="big">预演失败：{failure}</p>
  {:else if !result}
    <p class="big muted">正在按最近的连接预演…</p>
  {:else if !result.changed.length}
    <p class="big">
      {what}，最近的 <span class="num">{result.flows.toLocaleString()}</span> 条连接都不会换路
    </p>
  {:else}
    <p class="big">
      {what}，最近的 <span class="num">{result.flows.toLocaleString()}</span> 条连接里有
      <b class="num">{result.changed.length}</b> 条会换路
    </p>
    <ul>
      {#each result.changed.slice(0, SHOWN) as c (c.flow)}
        <li class="flow">
          <span class="dom ellipsis" title={c.destination}>{shown(c)}</span>
          {#if c.process}<span class="hint">{c.process}</span>{/if}
          {#if c.sniff}<span class="hint">{sniffLabel(c.sniff)}</span>{/if}
          <span class="route">
            <OutboundTag {...target(c.before)} />
            <span class="arrow" aria-label="改为">→</span>
            <OutboundTag {...target(c.after)} />
          </span>
        </li>
      {/each}
    </ul>
  {/if}
  <span class="hint">
    {others ? `还有 ${others} 条 · ` : ''}按最近的真实连接预演，不会发出任何请求{result?.changed.some(
      (c) => c.after.unresolved,
    )
      ? '；需要解析域名的 IP 条件按不成立算'
      : ''}
  </span>
</div>

<style>
  .impact {
    border-radius: 10px;
    background: var(--panel-raised);
    padding: 12px;
    display: flex;
    flex-direction: column;
    gap: 8px;
    min-width: 0;
  }
  .big {
    margin: 0;
    font-size: var(--fs-13);
    line-height: 20px;
  }
  .big b {
    font-size: var(--fs-17);
    font-weight: 600;
  }
  .muted {
    color: var(--t3);
  }
  ul {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .flow {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto;
    gap: 8px;
    align-items: center;
    font-size: var(--fs-12);
  }
  .dom {
    color: var(--t2);
  }
  .route {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }
  .arrow {
    color: var(--t4);
  }
  .hint {
    font-size: var(--fs-11);
    color: var(--t4);
  }
</style>
