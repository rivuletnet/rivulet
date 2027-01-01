<script lang="ts">
  import { tr } from '../../locale';

  // How an app, a site or an outbound is doing, and what can be done about it: below the list
  // in a wide window, a page of its own on a phone.
  import { ms, size } from '../../format';
  import { said, scaleOf, legName } from '../../insight/problems';
  import type { Troubled } from '../../insight/reach';
  import { sitePoint, type Point } from '../../insight/rows';
  import {
    isSlow,
    named,
    sitesHeading,
    sitesOf,
    statusOf,
    subjectFacts,
    type StatusLine,
  } from '../../insight/subjects';
  import { useApp } from '../../stores/context';
  import { openPoint, openProblem } from '../../stores/insight-nav';
  import type { LinksState } from '../../stores/insight.svelte';
  import Button from '../Button.svelte';
  import Icon from '../Icon.svelte';
  import Condition from './Condition.svelte';
  import Curve from './Curve.svelte';
  import Figure from './Figure.svelte';
  import Flow from './Flow.svelte';
  import Hours from './Hours.svelte';
  import Meter from './Meter.svelte';
  import SiteActions from './SiteActions.svelte';
  import SubjectIcon from './SubjectIcon.svelte';
  import SwitchAway from './SwitchAway.svelte';
  import Test from './Test.svelte';
  import TestResult from './TestResult.svelte';
  import WayTimes from './WayTimes.svelte';

  interface Props {
    point: Point;
    links: LinksState;
    phone?: boolean;
    /** To its connections, on a phone. */
    onlinks?: (failed: boolean) => void;
  }
  let { point, links, phone = false, onlinks }: Props = $props();
  const app = useApp();
  const { insight } = app;
  const { report, discovery, names } = insight;

  $effect(() => {
    void app.now;
    void report.read(point, links.network);
  });

  let live = $derived(insight.live(point, links));
  let answer = $derived(insight.answer(point, live, links.network));
  let shown = $derived(named(point, answer));
  let status = $derived(statusOf(answer, live, (id) => discovery.find(id), names, insight.now()));
  let facts = $derived(subjectFacts(answer, live, (o) => discovery.trouble(o), names));
  let sites = $derived(answer && answer.kind !== 'site' ? sitesOf(answer, live) : []);
  let ways = $derived(answer?.kind === 'site' ? answer.detail.outbounds : []);
  let scale = $derived(scaleOf(ways.map((w) => w.response)));
  /** Only an app's hours are kept, not a system process's. */
  let middle = $derived(!!answer && !(answer.kind === 'app' && answer.hours.length === 0));

  let way = $derived.by(() => {
    const first = ways[0];
    return first?.response.now_ms != null && first.segments?.length ? first : null;
  });

  let curve = $derived.by(() => {
    if (answer?.kind !== 'exit' || !answer.curve?.points.some((p) => p.median_ms != null)) return null;
    const { curve, use } = answer;
    const last = curve.points.at(-1);
    const first = curve.points[0]?.start_ms ?? 0;
    const end = last ? last.start_ms + last.duration_ms : 0;
    const problem = discovery.find(use.problem);
    // A stretch that began an hour ago would be a sliver of the day.
    const from = problem
      ? Math.max(first, problem.started_ms - Math.max(45 * 60_000, end - problem.started_ms))
      : first;
    return {
      curve,
      from,
      to: Math.max(from + 1, end),
      stretch: problem && { from: problem.started_ms, to: Math.max(problem.started_ms + 1, problem.last_ms) },
    };
  });

  function follow(s: StatusLine) {
    if (s.problem) openProblem(s.problem);
    else if (onlinks) onlinks(true);
    else links.select('failed');
  }

  function site(p: Point) {
    if (phone) return openPoint(app, p, links);
    // Narrows the list further; what was chosen stays.
    links.axis = 'site';
    links.toggle(p);
  }
</script>

{#snippet identity()}
  <div class="who">
    <SubjectIcon point={shown} size={phone ? 44 : 38} />
    <div>
      <h2 class="ellipsis" title={shown.title}>{shown.title}</h2>
      {#if status}
        {#if status.problem || status.failed}
          <button
            type="button"
            class="status {status.tone}"
            title={status.text}
            onclick={() => status && follow(status)}
          >
            <span class="ellipsis">{status.text}</span>{#if phone}<Icon name="chevron-right" size={14} />{/if}
          </button>
        {:else}<span class="status {status.tone}">{status.text}</span>{/if}
      {/if}
    </div>
  </div>
{/snippet}

{#snippet table()}
  <dl class="num">
    {#each facts as { name, value } (name)}
      <dt>{name}</dt>
      <dd>
        {#if value.kind === 'text'}<span class="ellipsis" title={value.text}>{value.text}</span>
        {:else if value.kind === 'latency'}
          <Figure value={value.now} size={phone ? 14 : 12} weight={600} />
          {#if value.usual !== null}<span class="c3">
              {tr('平时 $1', 'Usually $1', 'Обычно $1', ms(value.usual))}
            </span>{/if}
        {:else}
          <Flow value={value.down} rate={value.kind === 'rates'} />
          <Flow up value={value.up} rate={value.kind === 'rates'} />
        {/if}
      </dd>
    {/each}
  </dl>
{/snippet}

{#snippet hosts({ hosts }: Troubled)}
  {#if hosts.length > 0}
    <h3 class="troubled">
      {hosts.every((h) => h.broken)
        ? tr('传输中断的域名', 'Domains with interrupted transfers', 'Домены с обрывом передачи данных')
        : tr('没连上的域名', 'Domains with failed connections', 'Домены со сбоями подключения')}
    </h3>
    <ul class="steps num">
      {#each hosts.slice(0, 4) as h (h.host)}
        <li>
          <span class="ellipsis" class:bad={live.trouble} title={h.host}>{h.host}</span>
          <span class="c3">{h.stage}</span>
          <span class="count c3">{tr('$1 次', '×$1', '×$1', h.attempts)}</span>
        </li>
      {/each}
      {#if hosts.length > 4}<li class="c3">{tr('还有 $1 个', '$1 more', 'Ещё $1', hosts.length - 4)}</li>{/if}
    </ul>
  {/if}
{/snippet}

{#snippet centre()}
  {#if answer?.kind === 'site'}
    {#if !live.troubled.fails}
      <h3 class="ellipsis">{tr('打开 $1 要多久', 'Time to open $1', 'Время открытия $1', shown.title)}</h3>
      {#if way}<WayTimes {way} slowIn={answer.detail.slow_in} />{:else}<p class="c3">
          {tr('样本太少', 'Too few samples', 'Мало данных')}
        </p>{/if}
    {/if}
    {@render hosts(live.troubled)}
  {:else if answer?.kind === 'exit'}
    <h3>
      {answer.use.direct ? tr('连接延迟', 'Connection latency', 'Задержка подключения') : legName('node')}
    </h3>
    {#each curve ? [curve] : [] as chart (chart.from)}<Curve
        {...chart}
        live
        height={phone ? 130 : 104}
      />{:else}<p class="c3">
        {tr('样本太少', 'Too few samples', 'Мало данных')}
      </p>{/each}
  {:else if answer?.kind === 'app'}
    <Hours hours={answer.hours} height={phone ? 110 : 92} />
  {/if}
{/snippet}

{#snippet side()}
  {#if answer?.kind === 'site'}
    <h3>{tr('各出口', 'By outbound', 'По выходам')}</h3>
    <ul class="list">
      {#each ways as w (w.outbound)}
        <li>
          <button
            type="button"
            title={app.outbound(w.outbound)}
            onclick={() =>
              openPoint(app, { axis: 'exit', key: w.outbound, title: app.outbound(w.outbound) }, links)}
          >
            <span class="ellipsis" class:current={w.current}>{app.outbound(w.outbound)}</span>
            {#if w.current}<span class="c3">{tr('正在用', 'In use', 'Используется')}</span>{:else}<Condition
                axis="exit"
                condition={w.condition}
              />{/if}
            <span class="end"><Figure value={w.response.now_ms} /></span>
            <span class="meter"><Meter time={w.response} {scale} slow={isSlow(answer.detail, w)} /></span>
          </button>
        </li>
      {/each}
    </ul>
  {:else if answer}
    <h3>{sitesHeading(answer)}</h3>
    {#if sites.length === 0}<p class="c3">{tr('没有记录', 'No records', 'Нет записей')}</p>{/if}
    <ul class="list sites">
      {#each sites as s (s.site.key)}
        {@const p = sitePoint(s.site)}
        <li>
          <button type="button" title={p.title} onclick={() => site(p)}>
            <SubjectIcon point={p} size={phone ? 28 : 20} />
            <span class="ellipsis">{p.title}</span>
            {#if s.condition === 'fine'}<Condition axis="site" troubled={s.troubled} />
            {:else}<span class="said {s.condition}">
                {said(s.condition, 'site')}
              </span>{/if}
            <span class="end num c3">{s.bytes === undefined ? ms(s.time) : size(s.bytes)}</span>
          </button>
        </li>
      {/each}
    </ul>
  {/if}
{/snippet}

{#snippet actions()}
  {#if answer?.kind === 'site'}
    <div class="actions"><SiteActions detail={answer.detail} {live} /></div>
  {:else if answer?.kind === 'exit' && !(answer.use.direct && report.standing.length === 0)}
    {@const tag = answer.use.outbound}
    <div class="actions">
      {#if !answer.use.direct}<Test tags={discovery.trouble(tag) ? report.candidates(tag) : [tag]} />{/if}
      <SwitchAway from={tag} />
      {#if !answer.use.direct}{#key tag}<TestResult {tag} />{/key}{/if}
    </div>
  {/if}
{/snippet}

{#if phone}
  <div class="page">
    {@render identity()}
    {@render actions()}
    {@render table()}
    {#if live.total > 0 && onlinks}
      <button type="button" class="through" onclick={() => onlinks?.(false)}>
        {tr('连接', 'Connections', 'Подключения')}
        <span class="num">{tr('$1 条', '$1', '$1', live.total)}</span><Icon name="chevron-right" size={16} />
      </button>
    {/if}
    {#if middle}<section>{@render centre()}</section>{/if}
    {#if answer}<section>{@render side()}</section>{/if}
    {#if report.empty && !answer}<p class="c3">{tr('没有记录', 'No records', 'Нет записей')}</p>{/if}
  </div>
{:else}
  <div class="panel">
    <div class="identity">{@render identity()}{@render table()}</div>
    <div class="centre">
      {#if middle}{@render centre()}{:else if answer}{@render side()}{/if}
    </div>
    <div class="side">
      <div class="scroll">
        {#if middle}{@render side()}{/if}
      </div>
      {@render actions()}
    </div>
    <span class="close">
      <Button
        size="sm"
        variant="ghost"
        icon="close"
        label={tr('关闭详情', 'Close details', 'Закрыть сведения')}
        onclick={() => links.dismissSubject()}
      />
    </span>
  </div>
{/if}

<style>
  .panel,
  .page {
    font-size: var(--fs-12);
    line-height: 18px;
  }
  .panel {
    position: relative;
    display: grid;
    grid-template-columns: 178px minmax(0, 1fr) 286px;
    grid-template-rows: minmax(0, 1fr);
    column-gap: 22px;
    height: 100%;
    padding: 15px 20px 13px;
  }
  .panel :global(h3),
  .page :global(h3) {
    margin: 0 0 9px;
    font-size: var(--fs-12);
    line-height: 18px;
    font-weight: 500;
    color: var(--t3);
  }
  .centre {
    min-width: 0;
    overflow-y: auto;
  }
  .side {
    display: flex;
    flex-direction: column;
    gap: 8px;
    min-height: 0;
  }
  .scroll {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
  }
  .close {
    position: absolute;
    top: 10px;
    right: 10px;
  }
  @container insight (min-width: 1040px) {
    .panel {
      grid-template-columns: 230px minmax(0, 1fr) 360px;
    }
  }
  @container insight (max-width: 740px) {
    .panel {
      grid-template-columns: 160px minmax(0, 1fr);
      grid-template-rows: auto auto;
      overflow-y: auto;
    }
    .identity {
      grid-row: span 2;
    }
    .side {
      margin-top: 14px;
    }
  }
  .who {
    display: flex;
    align-items: center;
    gap: 10px;
    margin-bottom: 11px;
  }
  .who > div {
    min-width: 0;
  }
  h2 {
    margin: 0;
    font-size: 15px;
    line-height: 20px;
    font-weight: 600;
  }
  .status {
    display: flex;
    align-items: center;
    max-width: 100%;
    padding: 0;
    border: 0;
    background: none;
    font: inherit;
    color: var(--t3);
  }
  .status.failing,
  .bad {
    color: var(--danger);
  }
  .status.slow {
    color: var(--reject);
  }
  button.status:hover {
    text-decoration: underline;
  }
  dl {
    display: grid;
    grid-template-columns: auto minmax(0, 1fr);
    gap: 4px 14px;
    margin: 0;
  }
  dt,
  .c3 {
    color: var(--t3);
  }
  dt {
    white-space: nowrap;
  }
  dd {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 0 14px;
    margin: 0;
    min-width: 0;
  }
  p {
    margin: 0;
  }
  ul {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .list {
    margin: 0 -6px;
  }
  .panel .list {
    margin-right: 0;
  }
  .list button {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    height: 28px;
    padding: 0 6px;
    border: 0;
    border-radius: var(--r-small);
    background: none;
    font: inherit;
    text-align: left;
  }
  @media (hover: hover) {
    .list button:hover {
      background: var(--fill);
    }
  }
  .list .c3 {
    flex: none;
  }
  .current {
    font-weight: 600;
  }
  .end {
    flex: none;
    margin-left: auto;
  }
  .meter {
    flex: none;
    width: 72px;
  }
  .said {
    flex: none;
    color: var(--reject);
  }
  .said.failing {
    color: var(--danger);
  }
  .troubled:not(:first-child) {
    margin-top: 14px;
  }
  .steps li {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto 44px;
    align-items: center;
    gap: 10px;
    height: 26px;
    color: var(--t1);
  }
  .count {
    text-align: right;
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 7px 8px;
  }

  .page {
    font-size: var(--fs-14);
    line-height: 20px;
  }
  .page h2 {
    font-size: var(--fs-20);
    line-height: 26px;
  }
  .page .who {
    gap: 12px;
    margin-bottom: 14px;
  }
  .page .actions {
    margin-bottom: 18px;
  }
  .page .actions :global(.btn) {
    height: 34px;
    padding: 0 12px;
    font-size: var(--fs-13);
  }
  .page dl {
    gap: 8px 20px;
  }
  .page :global(h3) {
    font-size: var(--fs-17);
    line-height: 24px;
    font-weight: 600;
    color: var(--t1);
  }
  .page section {
    margin-top: 28px;
  }
  .through {
    display: flex;
    align-items: center;
    gap: 6px;
    width: 100%;
    height: 48px;
    margin-top: 16px;
    padding: 0;
    border: 0;
    border-block: 1px solid var(--line);
    background: none;
    font: inherit;
  }
  .through span {
    margin-left: auto;
    color: var(--t3);
  }
  .through :global(svg) {
    color: var(--t4);
  }
  .page .list {
    margin: 0;
  }
  .page .list li {
    border-bottom: 1px solid var(--line);
  }
  .page .list button {
    height: 52px;
    padding: 0;
    border-radius: 0;
  }
  .page .list:not(.sites) button {
    position: relative;
    height: 56px;
    padding-bottom: 14px;
  }
  .page .list:not(.sites) .meter {
    position: absolute;
    left: 0;
    right: 0;
    bottom: 9px;
    width: auto;
  }
  @container insight (max-width: 510px) {
    .panel {
      grid-template-columns: minmax(0, 1fr);
      grid-template-rows: auto auto auto;
      row-gap: 14px;
    }
    .identity {
      grid-row: auto;
    }
    .side {
      margin-top: 0;
    }
    .centre,
    .scroll {
      overflow: visible;
    }
  }
</style>
