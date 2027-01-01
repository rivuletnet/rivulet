<script lang="ts">
  import { tr } from '../../locale';

  // 发现 in a wide window: the traffic over time on top; below it what moved the most, or the
  // chosen problem.
  import { SPANS } from '../../stores/insight.svelte';
  import { useApp } from '../../stores/context';
  import { go, openPoint, openProblem } from '../../stores/insight-nav';
  import Segmented from '../Segmented.svelte';
  import BarContents, { barSpan, during } from './BarContents.svelte';
  import DayPlot, { type Picked } from './DayPlot.svelte';
  import Movers, { movers } from './Movers.svelte';
  import ProblemDetails from './ProblemDetails.svelte';
  import ProblemRow from './ProblemRow.svelte';
  import Totals from './Totals.svelte';

  const app = useApp();
  const { insight } = app;
  const { discovery, names } = insight;

  let overview = $derived(discovery.overview);
  let problem = $derived(discovery.selected);
  let tall = $state(800);
  let plot = $derived(Math.round(Math.min(230, Math.max(110, tall * 0.24))));
  let apps = $derived(movers('source', discovery, discovery.search));
  let sites = $derived(movers('site', discovery, discovery.search));
  let most = $derived(Math.max(1, ...[...apps, ...sites].map((m) => m.down + m.up)));

  let picked = $state<Picked | null>(null);
  let bar = $derived(picked && overview?.bars[picked.index]);
  let width = $state(0);
  let pop: HTMLElement | undefined = $state();
  // Another chart has other bars.
  $effect(() => {
    void discovery.span;
    void discovery.until;
    void discovery.network;
    picked = null;
  });
  let left = $derived(picked ? Math.min(Math.max(0, picked.x - 150), Math.max(0, width - 300)) : 0);

  function outside(e: PointerEvent) {
    if (picked && !pop?.contains(e.target as Node)) picked = null;
  }
</script>

<svelte:window
  onpointerdown={outside}
  onkeydown={(e) => e.key === 'Escape' && (picked ? (picked = null) : problem && go({ at: 'discoveries' }))}
/>

<div class="view" bind:clientHeight={tall}>
  {#if overview}
    <div class="chart">
      <div class="top">
        <Totals down={overview.downloaded_bytes} up={overview.uploaded_bytes} />
        <Segmented
          label={tr('时段', 'Time range', 'Период')}
          size="sm"
          options={[...SPANS]}
          value={discovery.span}
          onchange={(s) => discovery.choose(s)}
        />
      </div>
      <div class="plot" bind:clientWidth={width}>
        <DayPlot
          {overview}
          problems={discovery.listed}
          selected={discovery.selection}
          {names}
          days={discovery.span === 'days'}
          live={discovery.until === null}
          height={plot}
          picked={picked?.index ?? null}
          onproblem={(id) => openProblem({ id })}
          onbar={(p) => (picked = picked?.index === p.index ? null : p)}
        />
        {#if bar}
          {@const there = during(discovery.listed, bar).slice(0, 4)}
          <div
            class="pop"
            bind:this={pop}
            style:left="{left}px"
            role="dialog"
            aria-label={barSpan(bar, insight.now())}
          >
            <h3 class="num">{barSpan(bar, insight.now())}</h3>
            <BarContents {bar} most={7} />
            {#if there.length}
              <div class="there">
                {#each there as p (p.id)}<ProblemRow problem={p} full onclick={() => openProblem(p)} />{/each}
              </div>
            {/if}
          </div>
        {/if}
      </div>
    </div>
  {:else if discovery.unavailable}
    <p class="none">{tr('没有记录', 'No records', 'Нет записей')}</p>
  {/if}
  <div class="below">
    {#if problem}
      {#each [problem] as selected (selected.id)}<ProblemDetails problem={selected} />{/each}
    {:else if overview}
      <div class="movers">
        {#each [{ title: tr('流量最多的应用', 'Top apps by traffic', 'Приложения с наибольшим трафиком'), rows: apps }, { title: tr('流量最多的网站', 'Top sites by traffic', 'Сайты с наибольшим трафиком'), rows: sites }] as c (c.title)}
          <section class="card">
            <h3>{c.title}</h3>
            {#if c.rows.length}
              <div class="scroll"><Movers rows={c.rows} {most} onpick={(p) => openPoint(app, p)} /></div>
            {:else}<p class="none">
                {discovery.search.trim()
                  ? tr('没有匹配的结果', 'No matches', 'Нет совпадений')
                  : tr('没有记录', 'No records', 'Нет записей')}
              </p>{/if}
          </section>
        {/each}
      </div>
    {/if}
  </div>
</div>

<style>
  .view {
    display: flex;
    flex-direction: column;
    gap: 10px;
    height: 100%;
    min-height: 0;
    padding: 8px 20px 18px;
  }
  .chart {
    flex: none;
    padding: 0 4px;
  }
  .top {
    display: flex;
    flex-wrap: wrap;
    align-items: flex-start;
    justify-content: space-between;
    gap: 16px;
  }
  .plot {
    position: relative;
  }
  .pop {
    position: absolute;
    z-index: 20;
    top: 24px;
    width: min(300px, 100%);
    padding: 10px 8px;
    border: 1px solid var(--panel-line-strong);
    border-radius: 10px;
    background: var(--panel-raised2);
    box-shadow: var(--shadow-pop);
    font-size: var(--fs-12);
    line-height: 18px;
  }
  .pop h3 {
    margin: 0;
    padding: 0 6px 6px;
    font-size: var(--fs-12);
    line-height: 18px;
    font-weight: 600;
  }
  .there {
    margin-top: 6px;
    padding-top: 6px;
    border-top: 1px solid var(--line);
  }
  .below {
    flex: 1;
    min-height: 0;
  }
  .movers {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 12px;
    height: 100%;
  }
  .card {
    display: flex;
    flex-direction: column;
    min-height: 0;
    border-radius: var(--r-card);
    background: var(--panel-card);
    container-type: inline-size;
  }
  .card h3 {
    margin: 0;
    padding: 13px 18px 6px;
    font-size: var(--fs-13);
    line-height: 18px;
    font-weight: 600;
  }
  .scroll {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    padding: 0 8px 8px;
  }
  .none {
    margin: auto;
    padding: 24px;
    text-align: center;
    color: var(--t3);
    font-size: var(--fs-13);
  }
  @container insight (max-width: 510px) {
    .movers {
      grid-template-columns: minmax(0, 1fr);
      grid-template-rows: repeat(2, minmax(0, 1fr));
    }
    .view {
      padding-inline: 12px;
    }
  }
</style>
