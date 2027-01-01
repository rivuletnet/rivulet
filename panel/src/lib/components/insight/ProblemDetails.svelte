<script lang="ts">
  import { tr } from '../../locale';

  // One problem: where it was slow or what failed, as far as that is known, and beside it
  // what it did to the sites.
  import type { InsightProblem } from '../../api/schema.gen';
  import { size } from '../../format';
  import {
    headline,
    legName,
    problemFacts,
    running,
    scaleOf,
    shownMeasures,
    sitesTitle,
    toneOf,
    whenFull,
  } from '../../insight/problems';
  import { networkIcon } from '../../networks';
  import { sitePoint } from '../../insight/rows';
  import { useApp } from '../../stores/context';
  import { go, openPoint } from '../../stores/insight-nav';
  import Icon, { type IconName } from '../Icon.svelte';
  import Curve from './Curve.svelte';
  import Figure from './Figure.svelte';
  import Meter from './Meter.svelte';
  import SubjectIcon from './SubjectIcon.svelte';
  import SwitchAway from './SwitchAway.svelte';
  import Test from './Test.svelte';
  import TestResult from './TestResult.svelte';

  interface Props {
    problem: InsightProblem;
    phone?: boolean;
  }
  let { problem, phone = false }: Props = $props();
  const app = useApp();
  const { insight } = app;
  const { discovery, names, report } = insight;

  let detail = $derived(discovery.detail?.problem.id === problem.id ? discovery.detail : null);
  let curve = $derived.by(() => {
    const c = detail?.curve;
    const first = c?.points[0];
    const last = c?.points.at(-1);
    if (!c || !first || !last || !c.points.some((p) => p.median_ms != null)) return null;
    return {
      curve: c,
      from: first.start_ms,
      to: Math.max(first.start_ms + 1, last.start_ms + last.duration_ms),
      stretch: { from: problem.started_ms, to: Math.max(problem.started_ms + 1, problem.last_ms) },
      live: running(problem),
    };
  });
  let measures = $derived(shownMeasures(problem));
  let facts = $derived(problemFacts(problem, names));
  let sites = $derived(problem.sites ?? []);
  let apps = $derived(problem.apps ?? []);
  let siteScale = $derived(scaleOf(sites.map((s) => s.response)));
  let node = $derived(running(problem) && problem.object.kind === 'node' ? problem.object.name : null);

  let sign = $derived.by((): IconName => {
    switch (problem.object.kind) {
      case 'node':
        return 'route';
      case 'network':
        return problem.kind === 'captive_portal'
          ? 'logout'
          : networkIcon(app.networks.get(problem.object.name)?.kind);
      case 'group':
        return 'swap';
      case 'device':
        return 'device';
      default:
        return 'globe';
    }
  });
</script>

{#snippet cause()}
  <div class="head">
    {#if problem.site}<SubjectIcon point={sitePoint(problem.site)} size={38} />
    {:else}<span class="plate" aria-hidden="true"><Icon name={sign} size={20} /></span>{/if}
    <div>
      <h2>{headline(problem, names)}</h2>
      <span class="num c3">{whenFull(problem, app.now && insight.now())}</span>
    </div>
  </div>
  {#if phone}{@render actions()}{/if}
  {#each curve ? [curve] : [] as chart (chart.from)}
    <div class="curve">
      <h3>{legName(chart.curve.leg)}</h3>
      <Curve {...chart} />
    </div>
  {/each}
  {#if measures.length}
    {@const scale = scaleOf(measures)}
    <div class="measures">
      {#each measures as m, i (i)}
        {@const out = m.leg === 'node' ? m.outbound : null}
        <div>
          {#if out}
            <button
              type="button"
              class="c3 ellipsis"
              title={app.outbound(out)}
              onclick={() => openPoint(app, { axis: 'exit', key: out, title: app.outbound(out) })}
            >
              {app.outbound(out)}
            </button>
          {:else}<span class="c3">{legName(m.leg)}</span>{/if}
          <Figure value={m.now_ms} size={19} weight={600} />
          <Meter time={m} {scale} slow={m.slow} />
        </div>
      {/each}
    </div>
  {/if}
  {#if facts.length}
    <dl class="num">
      {#each facts as f (f.label)}
        <dt class="ellipsis" title={f.label}>{f.label}</dt>
        <dd class:bad={f.bad} title={f.value}>{f.value}</dd>
      {/each}
    </dl>
  {/if}
{/snippet}

{#snippet actions()}
  {#if node}
    <div class="actions">
      <Test tags={report.candidates(node)} />
      <SwitchAway from={node} />
      {#key node}<TestResult tag={node} />{/key}
    </div>
  {/if}
{/snippet}

{#snippet effects()}
  {#if sites.length}
    <h3>{sitesTitle(problem)}</h3>
    <ul>
      {#each sites as s (s.site.key)}
        {@const p = sitePoint(s.site)}
        <li>
          <button type="button" class="row" title={p.title} onclick={() => openPoint(app, p)}>
            <SubjectIcon point={p} size={phone ? 28 : 24} />
            <span class="ellipsis">{p.title}</span>
            {#if s.condition === 'failing'}
              <span class="end bad num">
                {tr('$1 / $2 条失败', '$1 / $2 failed', 'Сбоев: $1 из $2', s.failed, s.flows)}
              </span>
            {:else if s.condition !== 'fine'}
              <span class="end"><Figure value={s.response.now_ms} /></span>
              <span class="meter"><Meter time={s.response} scale={siteScale} slow /></span>
            {/if}
          </button>
        </li>
      {/each}
    </ul>
    {#if problem.sites_total > sites.length}
      <p class="more num">{tr('还有 $1 个', '$1 more', 'Ещё $1', problem.sites_total - sites.length)}</p>
    {/if}
  {/if}
  {#if apps.length}
    <h3>
      {tr('当时在用网的应用', 'Apps using the network then', 'Приложения, использовавшие сеть в тот момент')}
    </h3>
    <ul>
      {#each apps as a (a.key)}
        {@const p = discovery.origin(a)}
        <li>
          <button type="button" class="row" title={p.title} onclick={() => openPoint(app, p)}>
            <SubjectIcon point={p} size={phone ? 28 : 24} />
            <span class="ellipsis">{p.title}</span>
            <span class="end c3 num">{size(a.downloaded_bytes + a.uploaded_bytes)}</span>
          </button>
        </li>
      {/each}
    </ul>
  {/if}
  {#if !sites.length && !apps.length}<p class="more">
      {tr('没有网站受影响', 'No sites affected', 'Сайты не затронуты')}
    </p>{/if}
{/snippet}

{#snippet connections()}
  {#if discovery.kept > 0}
    <button type="button" class="connections" onclick={() => go({ at: 'evidence', id: problem.id })}>
      {tr('连接', 'Connections', 'Подключения')}
      <span class="num">{tr('$1 条', '$1', '$1', discovery.kept)}</span><Icon
        name="chevron-right"
        size={phone ? 16 : 14}
      />
    </button>
  {/if}
{/snippet}

{#if phone}
  <div class="phone {toneOf(problem)}">
    {@render cause()}
    <div class="effects">{@render effects()}</div>
    {@render connections()}
  </div>
{:else}
  <div class="cards">
    <section class="card">
      <div class="scroll cause">{@render cause()}</div>
      {#if node}<div class="foot">{@render actions()}</div>{/if}
    </section>
    <section class="card">
      <div class="scroll effects">{@render effects()}</div>
      {@render connections()}
    </section>
  </div>
{/if}

<style>
  .cards {
    display: grid;
    grid-template-columns: minmax(0, 1fr) clamp(228px, 38%, 400px);
    gap: 12px;
    height: 100%;
    min-height: 0;
    font-size: 12.5px;
    line-height: 18px;
  }
  .card {
    display: flex;
    flex-direction: column;
    min-height: 0;
    min-width: 0;
    border-radius: var(--r-card);
    background: var(--panel-card);
    overflow: hidden;
  }
  .scroll {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
  }
  .cause {
    padding: 18px 20px 12px;
  }
  .cards .effects {
    padding: 14px 8px 8px;
  }
  .foot {
    padding: 0 20px 16px;
  }
  .head {
    display: flex;
    align-items: center;
    gap: 13px;
  }
  .plate {
    display: flex;
    flex: none;
    align-items: center;
    justify-content: center;
    width: 38px;
    height: 38px;
    border-radius: 9px;
    background: var(--accent-tint);
    color: var(--accent-text);
  }
  h2 {
    margin: 0;
    font-size: var(--fs-17);
    line-height: 23px;
    font-weight: 600;
    overflow-wrap: anywhere;
  }
  h3 {
    margin: 0 0 8px;
    font-size: var(--fs-12);
    line-height: 18px;
    font-weight: 500;
    color: var(--t3);
  }
  .c3 {
    color: var(--t3);
  }
  .bad {
    color: var(--danger);
  }
  .curve,
  .measures,
  dl {
    margin: 18px 0 0;
  }
  .measures {
    display: flex;
    gap: 24px;
  }
  .measures > div {
    display: flex;
    flex: 1;
    flex-direction: column;
    align-items: flex-start;
    gap: 3px;
    min-width: 0;
    max-width: 200px;
  }
  .measures button {
    max-width: 100%;
    padding: 0;
    border: 0;
    background: none;
    font: inherit;
  }
  @media (hover: hover) {
    .measures button:hover {
      color: var(--accent-text);
    }
  }
  dl {
    display: grid;
    grid-template-columns: fit-content(160px) minmax(0, 1fr);
    gap: 8px 18px;
  }
  dt {
    color: var(--t3);
  }
  dd {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 7px 8px;
  }
  .effects h3 {
    margin: 0 10px 4px;
  }
  .effects ul + h3,
  .effects p + h3 {
    margin-top: 16px;
  }
  ul {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .row,
  .connections {
    display: flex;
    align-items: center;
    gap: 10px;
    width: 100%;
    height: 35px;
    padding: 0 10px;
    border: 0;
    border-radius: var(--r-control);
    background: none;
    font: inherit;
    text-align: left;
  }
  @media (hover: hover) {
    .row:hover,
    .connections:hover {
      background: var(--fill);
    }
  }
  .end {
    flex: none;
    margin-left: auto;
  }
  .meter {
    flex: none;
    width: 44px;
  }
  .more {
    margin: 5px 10px 0;
    color: var(--t3);
  }
  .connections {
    flex: none;
    height: 44px;
    padding: 0 18px;
    border-radius: 0;
    border-top: 1px solid var(--line);
  }
  .connections span {
    margin-left: auto;
    color: var(--t3);
  }
  .connections :global(svg) {
    color: var(--t4);
  }

  .phone {
    font-size: var(--fs-14);
    line-height: 20px;
  }
  .phone h2 {
    font-size: var(--fs-20);
    line-height: 26px;
  }
  .phone h3 {
    margin: 0 0 8px;
    font-size: var(--fs-17);
    line-height: 24px;
    font-weight: 600;
    color: var(--t1);
  }
  .phone .actions {
    margin-top: 16px;
  }
  .phone .actions :global(.btn) {
    height: 34px;
    padding: 0 12px;
    font-size: var(--fs-13);
  }
  .phone :is(.curve, .measures, dl) {
    margin-top: 24px;
  }
  .phone .measures {
    flex-wrap: wrap;
    gap: 16px 20px;
  }
  .phone .measures > div {
    flex: 1 1 40%;
    max-width: none;
  }
  .phone .effects {
    margin-top: 28px;
  }
  .phone .effects ul + h3 {
    margin-top: 26px;
  }
  .phone .row {
    height: 52px;
    padding: 0;
    border-radius: 0;
  }
  .phone li + li {
    border-top: 1px solid var(--line);
  }
  .phone .row .meter {
    width: 64px;
  }
  .phone .more {
    margin: 8px 0 0;
  }
  .phone .connections {
    height: 48px;
    margin-top: 22px;
    padding: 0;
    border-block: 1px solid var(--line);
  }
  @container insight (max-width: 600px) {
    .cards {
      grid-template-columns: minmax(0, 1fr);
      grid-template-rows: repeat(2, minmax(0, 1fr));
    }
    .cause {
      padding: 12px;
    }
    .foot {
      padding: 0 12px 8px;
    }
  }
</style>
