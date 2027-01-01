<script lang="ts">
  import { locale, tr } from '../locale';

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
  let { ops, what = tr('改动后', 'After the change', 'После изменения') }: Props = $props();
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
    <p class="big">{tr('预演失败：$1', 'Preview failed: $1', 'Сбой предпросмотра: $1', failure)}</p>
  {:else if !result}
    <p class="big muted">
      {tr('正在按最近的连接预演…', 'Previewing recent connections…', 'Проверка недавних подключений…')}
    </p>
  {:else if !result.changed.length}
    <p class="big">
      {tr('$1，最近的', '$1. Recent connections:', '$1. Недавних подключений:', what)}
      <span class="num">{result.flows.toLocaleString(locale)}</span>
      {tr('条连接都不会换路', 'with no route changes', 'без изменений маршрута')}
    </p>
  {:else}
    <p class="big">
      {tr('$1，最近的', '$1. Recent connections:', '$1. Недавних подключений:', what)}
      <span class="num">{result.flows.toLocaleString(locale)}</span>
      {tr('条连接里有', 'of which', 'из них')}
      <b class="num">{result.changed.length}</b>
      {tr('条会换路', 'would switch routes', 'сменят маршрут')}
    </p>
    <ul>
      {#each result.changed.slice(0, SHOWN) as c (c.flow)}
        <li class="flow">
          <span class="dom ellipsis" title={c.destination}>{shown(c)}</span>
          {#if c.process}<span class="hint">{c.process}</span>{/if}
          {#if c.sniff}<span class="hint">{sniffLabel(c.sniff)}</span>{/if}
          <span class="route">
            <OutboundTag {...target(c.before)} />
            <span class="arrow" aria-label={tr('改为', 'Changes to', 'Изменится на')}>→</span>
            <OutboundTag {...target(c.after)} />
          </span>
        </li>
      {/each}
    </ul>
  {/if}
  <span class="hint">
    {tr(
      '$1按最近的真实连接预演，不会发出任何请求$2',
      '$1Preview based on recent connections. No requests will be sent$2',
      '$1Проверка по недавним подключениям. Запросы не отправляются$2',
      others ? tr('还有 $1 条 · ', '$1 more · ', 'Ещё $1 · ', others) : '',
      result?.changed.some((c) => c.after.unresolved)
        ? tr(
            '；需要解析域名的 IP 条件按不成立算',
            '. IP conditions requiring DNS resolution count as unmatched',
            '. Условия по IP, требующие разрешения домена, считаются невыполненными',
          )
        : '',
    )}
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
