<script lang="ts">
  // 发现 on a phone. A tap on the chart turns what follows into that stretch of it.
  import { WORDS } from '../../words';
  import type { Snippet } from 'svelte';
  import { SPANS } from '../../stores/insight.svelte';
  import { everyNetwork } from '../../insight/menus';
  import { running } from '../../insight/problems';
  import { useApp } from '../../stores/context';
  import { go, openPoint, openProblem, placeHref } from '../../stores/insight-nav';
  import Dialog from '../Dialog.svelte';
  import Icon from '../Icon.svelte';
  import Segmented from '../Segmented.svelte';
  import BarContents, { barSpan, during } from './BarContents.svelte';
  import Choices from './Choices.svelte';
  import DayPlot from './DayPlot.svelte';
  import Movers, { movers } from './Movers.svelte';
  import ProblemRow from './ProblemRow.svelte';
  import Totals from './Totals.svelte';

  interface Props {
    bar: Snippet<[Snippet]>;
  }
  let { bar }: Props = $props();
  const app = useApp();
  const { insight } = app;
  const { discovery, names } = insight;

  let overview = $derived(discovery.overview);
  let picked = $state<number | null>(null);
  $effect(() => {
    void discovery.span;
    void discovery.network;
    picked = null;
  });
  let chosen = $derived(picked === null ? null : (overview?.bars[picked] ?? null));
  let problems = $derived.by(() => {
    if (chosen) return during(discovery.listed, chosen);
    return [...discovery.listed.filter(running), ...discovery.listed.filter((p) => !running(p))].slice(0, 3);
  });
  let apps = $derived(movers('source', discovery, ''));
  let sites = $derived(movers('site', discovery, ''));
  let more = $state(false);
</script>

{#snippet tools()}
  {#if app.networks.size > 0}
    <button type="button" class="tool" aria-label="更多" onclick={() => (more = true)}>
      <Icon name="more" size={20} />
    </button>
  {/if}
{/snippet}

{@render bar(tools)}

{#snippet heading(title: string, all: string | null, count: number)}
  <h2>
    {title}
    {#if all}<a class="num" href={all}>
        全部{count ? ` ${count}` : ''}<Icon name="chevron-right" size={14} />
      </a>{/if}
  </h2>
{/snippet}

<div class="page">
  {#if overview}
    <div class="top">
      <Totals
        phone
        down={chosen?.downloaded_bytes ?? overview.downloaded_bytes}
        up={chosen?.uploaded_bytes ?? overview.uploaded_bytes}
      />
      {#if chosen}
        <button type="button" class="chosen num" onclick={() => (picked = null)}>
          {barSpan(chosen, insight.now())}<Icon name="close" size={12} />
        </button>
      {:else}
        <Segmented
          label="时段"
          size="sm"
          options={[...SPANS]}
          value={discovery.span}
          onchange={(s) => discovery.choose(s)}
        />
      {/if}
    </div>
    <DayPlot
      {overview}
      problems={discovery.listed}
      selected={null}
      {names}
      days={discovery.span === 'days'}
      live={discovery.until === null}
      height={206}
      phone
      {picked}
      onproblem={(id) => openProblem({ id })}
      onbar={(p) => (picked = picked === p.index ? null : p.index)}
    />
  {:else if discovery.unavailable}<p class="none">没有记录</p>{/if}

  {#if problems.length || (!chosen && discovery.loaded)}
    {@const all = chosen || discovery.listed.length <= 3 ? null : placeHref({ at: 'problems' })}
    {@render heading('问题', all, discovery.listed.length)}
    {#if problems.length === 0}<p class="none">没有问题</p>{/if}
    <ul>
      {#each problems as p (p.id)}
        <li><ProblemRow problem={p} full phone onclick={() => openProblem(p)} /></li>
      {/each}
    </ul>
  {/if}

  {#if chosen}
    <h2>出口</h2>
    <BarContents bar={chosen} phone />
  {:else}
    {#each [{ axis: 'source', title: '流量最多的应用', rows: apps }, { axis: 'site', title: '流量最多的网站', rows: sites }] as const as c (c.axis)}
      {#if c.rows.length}
        {@render heading(c.title, c.rows.length > 5 ? placeHref({ at: 'movers', axis: c.axis }) : null, 0)}
        <Movers
          phone
          rows={c.rows.slice(0, 5)}
          most={(c.rows[0]?.down ?? 0) + (c.rows[0]?.up ?? 0)}
          onpick={(p) => openPoint(app, p)}
        />
      {/if}
    {/each}
  {/if}
</div>

{#if more}
  <Dialog title="发现" onclose={() => (more = false)}>
    <Choices
      title={WORDS.network}
      items={everyNetwork(app, discovery.network)}
      value={discovery.network ?? ''}
      onpick={(v) => {
        discovery.on(v || null);
        more = false;
        go({ at: 'discoveries' });
      }}
    />
  </Dialog>
{/if}

<style>
  .tool {
    display: flex;
    align-items: center;
    justify-content: center;
    width: 40px;
    height: 40px;
    border: 0;
    background: none;
    color: var(--t1);
  }
  .page {
    padding: 6px var(--gutter) 24px;
  }
  .top {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    margin-bottom: 14px;
  }
  .top :global(.seg button) {
    height: 30px;
  }
  .chosen {
    display: inline-flex;
    flex: none;
    align-items: center;
    gap: 6px;
    height: 32px;
    padding: 0 11px;
    border: 0;
    border-radius: var(--r-control);
    background: var(--accent-tint);
    color: var(--accent-text);
    font-size: var(--fs-12);
    font-weight: 500;
  }
  h2 {
    display: flex;
    align-items: center;
    justify-content: space-between;
    margin: 26px 0 4px;
    font-size: var(--fs-17);
    line-height: 26px;
    font-weight: 600;
  }
  h2 a {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    min-height: 32px;
    font-size: var(--fs-13);
    font-weight: 400;
    color: var(--t3);
  }
  ul {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  li + li {
    border-top: 1px solid var(--line);
  }
  .none {
    margin: 0;
    padding: 10px 0;
    color: var(--t3);
  }
</style>
