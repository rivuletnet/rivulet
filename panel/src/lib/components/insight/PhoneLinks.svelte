<script lang="ts">
  import { tr } from '../../locale';

  // The connections on a phone: the page scrolls, and what they are narrowed by steps out of
  // the way while it goes down.
  import { WORDS } from '../../words';
  import { untrack, type Snippet } from 'svelte';
  import { ms, timeOfDay } from '../../format';
  import {
    ORDERS,
    PERIODS,
    periodLabel,
    SHOWS,
    type GroupAxis,
    type Order,
    type Period,
  } from '../../insight/pool';
  import { ALL_NETWORKS } from '../../insight/menus';
  import { pointId, refusalWords, statusWords, timesOf, type Row } from '../../insight/rows';
  import { title } from '../../insight/problems';
  import { networkName } from '../../networks';
  import { useApp } from '../../stores/context';
  import { openLink } from '../../stores/insight-nav';
  import type { LinksState } from '../../stores/insight.svelte';
  import Button from '../Button.svelte';
  import Dialog from '../Dialog.svelte';
  import Icon from '../Icon.svelte';
  import Segmented from '../Segmented.svelte';
  import { AXES, axisName } from './axes';
  import Choices from './Choices.svelte';
  import Condition from './Condition.svelte';
  import Flow from './Flow.svelte';
  import Nothing from './Nothing.svelte';
  import Search from './Search.svelte';
  import SubjectIcon from './SubjectIcon.svelte';
  import VirtualList from './VirtualList.svelte';

  interface Props {
    links: LinksState;
    /** The top of the page: what stays while the rest scrolls. */
    bar: Snippet<[Snippet]>;
  }
  let { links, bar }: Props = $props();
  const app = useApp();
  const { discovery, names } = app.insight;

  let searching = $state(untrack(() => links.search !== ''));
  let sheet = $state<'more' | GroupAxis | null>(null);
  let look = $state('');
  let axis = $derived(sheet === 'more' ? null : sheet);
  let groups = $derived(
    axis === null || links.axis !== axis
      ? []
      : links.pool.groups.filter((g) => g.point.title.toLowerCase().includes(look.trim().toLowerCase())),
  );
  /** Apps only where the kernel tells them apart. */
  let axes = $derived(
    AXES.filter((a) => a.value !== 'source' || app.flows.rows.some((r) => r.flow.origin?.kind === 'app')),
  );
  function choose(a: GroupAxis) {
    links.axis = a;
    look = '';
    sheet = a;
  }

  let totals = $derived(links.pool.totals);
  let list = $derived(
    [links.filters.map(pointId).join(), links.search, links.show, links.period, links.order].join(),
  );
  let here = $derived(app.info?.network ? networkName(app.info.network) : ALL_NETWORKS);

  // Hidden after a stretch down, back after a stretch up.
  let tucked = $state(false);
  let last = 0;
  let turned = 0;
  let down = true;
  function onscroll() {
    const y = Math.max(0, window.scrollY);
    if (y > last !== down) {
      down = y > last;
      turned = last;
    }
    last = y;
    if (y < 60) tucked = false;
    else if (down ? y - turned > 28 : turned - y > 36) tucked = down;
  }

  const second = (r: Row): string =>
    [
      r.exit.title,
      r.flow.timing?.first_download_ms != null ? ms(r.flow.timing.first_download_ms) : null,
      timeOfDay(r.started),
    ]
      .filter(Boolean)
      .join(' · ');
</script>

<svelte:window {onscroll} />

{#snippet tools()}
  {#if !searching}
    <button
      type="button"
      class="tool"
      aria-label={tr('搜索连接', 'Search connections', 'Поиск подключений')}
      onclick={() => (searching = true)}
    >
      <Icon name="search" size={20} />
    </button>
  {/if}
  {#if !links.evidence}
    <button
      type="button"
      class="tool"
      aria-label={tr('更多', 'More', 'Ещё')}
      onclick={() => (sheet = 'more')}
    >
      <Icon name="more" size={20} />
    </button>
  {/if}
{/snippet}

{@render bar(tools)}

<div class="controls" class:tucked>
  {#if searching}
    <Search
      bind:value={links.search}
      label={tr('搜索连接', 'Search connections', 'Поиск подключений')}
      phone
      autofocus
      onclose={() => (searching = false)}
    />
  {/if}
  {#if links.evidence}<p class="title">{links.evidence.title}</p>{/if}
  <Segmented
    label={tr('状态', 'Status', 'Состояние')}
    size="sm"
    full
    value={links.show}
    options={SHOWS.map(([value, label]) => ({
      value,
      label,
      count: totals[value],
      alarm: value === 'failed' && links.pool.troubled,
    }))}
    onchange={(v) => links.select(v)}
  />
  <div class="line">
    <div class="chips">
      {#each links.filters.filter((f) => !axes.some((a) => a.value === f.axis)) as f (pointId(f))}
        <button type="button" class="chip on" onclick={() => links.toggle(f)}>
          <span class="ellipsis">{app.insight.named(f).title}</span><Icon name="close" size={12} />
        </button>
      {/each}
      {#each axes as a (a.value)}
        {@const f = links.chosenOn(a.value)}
        <button
          type="button"
          class="chip"
          class:on={f}
          onclick={() => (f ? links.remove(a.value) : choose(a.value))}
        >
          <span class="ellipsis">{f ? app.insight.named(f).title : a.label}</span>
          <Icon name={f ? 'close' : 'chevron-down'} size={12} />
        </button>
      {/each}
    </div>
    {#if links.paused}
      <button type="button" class="chip stopped num" onclick={() => links.pause(false)}>
        {tr('暂停于 $1', 'Paused at $1', 'Пауза с $1', timeOfDay((links.frame?.end ?? 1) - 1))}
      </button>
    {:else if !links.evidence}
      <span class="rates">
        <Flow value={links.pool.down} rate tinted />
        <Flow up value={links.pool.up} rate tinted />
      </span>
    {/if}
  </div>
</div>

<div class="rows">
  <VirtualList
    rows={links.rows}
    height={58}
    page
    label={tr('连接', 'Connections', 'Подключения')}
    {list}
    onmoved={(by) => {
      last += by;
      turned += by;
    }}
    grows={links.order === 'recent' || links.order === 'ended'}
  >
    {#snippet row(r)}
      <div role="listitem">
        <button type="button" class="row num" onclick={() => openLink(links, r)}>
          <SubjectIcon point={r.site} size={28} />
          <span class="text">
            <span class="host ellipsis">{r.host || r.site.title}</span>
            <span class="second ellipsis">
              <i class={r.status} class:quiet={!discovery.troubles.of(r)}></i>{second(r)}
            </span>
          </span>
          {#if r.status === 'failed'}<span class="end" class:bad={discovery.troubles.of(r)}>
              {r.failure ?? tr('失败', 'Failed', 'Сбой')}
              {timesOf(r)}
            </span>
          {:else if r.status === 'rejected'}<span class="end refused">{refusalWords(r)}</span>
          {:else if r.fellBack}<span class="end">{statusWords(r)}</span>
          {:else if r.kind === 'active'}
            {#if r.down + r.up > 0}
              <span class="end rate">
                <Flow value={r.down} rate tinted /><Flow up value={r.up} rate tinted />
              </span>
            {:else}<span class="end none">0</span>{/if}
          {/if}
        </button>
      </div>
    {/snippet}
  </VirtualList>
  {#if links.rows.length === 0}
    <Nothing {links} />
  {:else if !links.evidence}
    <p class="last">{links.everywhere ? ALL_NETWORKS : here} · {periodLabel(links.period)}</p>
  {:else if links.evidence.frame.incomplete}<p class="last">
      {tr('记录不完整', 'Incomplete data', 'Неполные данные')}
    </p>{/if}
</div>

{#if sheet === 'more'}
  <Dialog title={tr('连接', 'Connections', 'Подключения')} onclose={() => (sheet = null)}>
    <Button
      full
      onclick={() => {
        links.pause(!links.paused);
        sheet = null;
      }}
      icon={links.paused ? 'play' : 'pause'}
    >
      {links.paused
        ? tr('回到实时', 'Go live', 'В реальном времени')
        : tr('暂停刷新', 'Pause updates', 'Приостановить обновления')}
    </Button>
    <Choices
      title={tr('时段', 'Time range', 'Период')}
      items={PERIODS.map((p) => ({ value: String(p), label: periodLabel(p) }))}
      value={String(links.period)}
      onpick={(v) => (links.period = Number(v) as Period)}
    />
    {#if app.info?.network}
      <Choices
        title={WORDS.network}
        items={[
          { value: 'here', label: here },
          { value: 'all', label: ALL_NETWORKS },
        ]}
        value={links.everywhere ? 'all' : 'here'}
        onpick={(v) => (links.everywhere = v === 'all')}
      />
    {/if}
    <Choices
      title={tr('排序', 'Sort', 'Порядок')}
      items={ORDERS.map(([value, label]) => ({ value, label }))}
      value={links.order}
      onpick={(v: Order) => (links.order = v)}
    />
  </Dialog>
{:else if axis}
  <Dialog title={axisName(axis)} onclose={() => (sheet = null)}>
    <Search bind:value={look} label={tr('搜索$1', 'Search: $1', 'Поиск: $1', axisName(axis))} phone />
    <ul class="groups">
      {#each groups as g (pointId(g.point))}
        <li>
          <button
            type="button"
            onclick={() => {
              links.toggle(g.point);
              sheet = null;
            }}
          >
            <SubjectIcon point={g.point} size={28} />
            <span class="ellipsis">{g.point.title}</span>
            <Condition
              axis={g.point.axis}
              troubled={links.show === 'failed' ? undefined : g.troubled}
              condition={g.trouble?.condition}
              label={g.trouble ? title(g.trouble.problem, names) : undefined}
              size={14}
            />
            <span class="count num">{g.count}</span>
          </button>
        </li>
      {/each}
    </ul>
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
    border-radius: 10px;
    background: none;
    color: var(--t1);
  }
  .tool + :global(.tool) {
    margin-left: -4px;
  }
  .controls {
    position: sticky;
    z-index: 4;
    top: calc(56px + env(safe-area-inset-top));
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 2px var(--gutter) 8px;
    background: var(--panel-page);
    transition: transform 0.2s;
  }
  .tucked {
    transform: translateY(-100%);
    pointer-events: none;
  }
  .title {
    margin: 0;
    font-size: var(--fs-13);
    color: var(--t2);
  }
  .controls :global(.seg button) {
    height: 30px;
    padding: 0 4px;
    gap: 4px;
    font-size: min(var(--fs-13), 3.5vw);
  }
  .line {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 10px;
    min-height: 34px;
  }
  .chips {
    display: flex;
    flex: 1;
    gap: 7px;
    min-width: 0;
    overflow-x: auto;
    scrollbar-width: none;
  }
  .chip {
    display: inline-flex;
    flex: none;
    align-items: center;
    gap: 5px;
    max-width: 150px;
    height: 32px;
    padding: 0 11px;
    border: 0;
    border-radius: var(--r-control);
    background: var(--panel-raised2);
    color: var(--t1);
    font-size: var(--fs-13);
  }
  .chip.on {
    background: var(--accent-tint);
    color: var(--accent-text);
  }
  .stopped {
    color: var(--reject);
  }
  .rates {
    display: flex;
    flex: none;
    flex-direction: column;
    align-items: flex-end;
    font-size: var(--fs-12);
    line-height: 16px;
  }
  .rows {
    padding: 0 var(--gutter);
  }
  .row {
    display: flex;
    align-items: center;
    gap: 12px;
    width: 100%;
    height: 58px;
    padding: 0;
    border: 0;
    border-bottom: 1px solid var(--line);
    background: none;
    color: var(--t1);
    text-align: left;
  }
  .text {
    display: flex;
    flex: 1;
    flex-direction: column;
    min-width: 0;
  }
  .host {
    font-size: 15px;
    line-height: 20px;
  }
  .second {
    font-size: 12.5px;
    line-height: 17px;
    color: var(--t3);
  }
  .second i {
    display: inline-block;
    width: 6px;
    height: 6px;
    margin-right: 6px;
    border-radius: 50%;
    background: var(--t4);
    vertical-align: 1px;
  }
  .second .active {
    background: var(--ok);
  }
  .second .failed:not(.quiet) {
    background: var(--danger);
  }
  .second .rejected {
    background: var(--reject);
  }
  .end {
    flex: none;
    max-width: 38%;
    font-size: var(--fs-13);
    text-align: right;
  }
  .rate {
    display: flex;
    flex-direction: column;
    line-height: 18px;
  }
  .none {
    color: var(--t4);
  }
  .bad {
    color: var(--danger);
  }
  .refused {
    color: var(--reject);
  }
  .last {
    margin: 0;
    padding: 18px 0;
    font-size: var(--fs-12);
    text-align: center;
    color: var(--t4);
  }
  .groups {
    min-height: 50dvh;
    margin: 8px 0 0;
    padding: 0;
    list-style: none;
  }
  .groups button {
    display: flex;
    align-items: center;
    gap: 12px;
    width: 100%;
    height: 50px;
    padding: 0;
    border: 0;
    border-bottom: 1px solid var(--line);
    background: none;
    font-size: 15px;
    text-align: left;
  }
  .groups .ellipsis {
    flex: 1;
  }
  .count {
    min-width: 24px;
    text-align: right;
    color: var(--t3);
  }
</style>
