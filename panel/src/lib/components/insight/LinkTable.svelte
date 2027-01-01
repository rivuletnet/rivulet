<script lang="ts">
  import { tr } from '../../locale';

  import { ms, size, speed, timeOfDay } from '../../format';
  import { columnsFor, GAP, type Field } from '../../insight/columns';
  import { lasting } from '../../insight/facts';
  import { ORDERS, type Order } from '../../insight/pool';
  import {
    addressOf,
    disconnect,
    failureWords,
    protocolOf,
    refusalWords,
    statusWords,
    timesOf,
    transportOf,
    type Row,
  } from '../../insight/rows';
  import type { LinksState } from '../../stores/insight.svelte';
  import { useApp } from '../../stores/context';
  import { WORDS } from '../../words';
  import Icon from '../Icon.svelte';
  import Menu from '../Menu.svelte';
  import Mark from './Mark.svelte';
  import VirtualList from './VirtualList.svelte';

  interface Props {
    links: LinksState;
    away?: boolean;
  }
  let { links, away = $bindable(false) }: Props = $props();
  const app = useApp();
  let troubles = $derived(app.insight.discovery.troubles);

  const HEIGHT = 26;
  /** From here on a rate stands out. */
  const FAST = 1_000_000;

  let width = $state(900);
  let precise = $derived(links.chosenOn('host') !== undefined);
  let columns = $derived(
    columnsFor(width, links.show, links.order, links.chosenOn('source') === undefined, precise),
  );
  let template = $derived(columns.map((f) => `${f.width}px`).join(' '));
  let list = $derived(
    [
      links.filters.map((f) => f.axis + f.key).join(),
      links.search,
      links.show,
      links.period,
      links.order,
    ].join(),
  );
  let view: { toTop: () => void; show: (key: string) => void } | undefined = $state();
  export const toTop = () => view?.toTop();

  // The panel below takes room from the list: what was chosen stays in sight.
  let chosen = $derived(links.primary?.key ?? null);
  $effect(() => {
    if (chosen !== null) requestAnimationFrame(() => chosen !== null && view?.show(chosen));
  });

  const TITLES: Record<Field, string> = {
    state: tr('状态', 'Status', 'Состояние'),
    source: WORDS.app,
    target: tr('目标', 'Destination', 'Цель'),
    protocol: tr('协议', 'Protocol', 'Протокол'),
    rule: tr('命中规则', 'Matched rule', 'Правило'),
    exit: tr('出口', 'Outbound', 'Выход'),
    result: tr('原因', 'Reason', 'Причина'),
    down: tr(WORDS.download, 'Down', 'Приём'),
    up: tr(WORDS.upload, 'Up', 'Отдача'),
    bytes: tr('累计', 'Total', 'Всего'),
    latency: tr('首字节', 'First byte', 'Первый байт'),
    elapsed: tr('耗时', 'Duration', 'Время'),
    number: tr('编号', 'ID', 'Номер'),
    time: tr('开始', 'Start', 'Начало'),
  };
  const SORTS: Partial<Record<Field, Order>> = {
    time: 'recent',
    latency: 'latency',
    bytes: 'bytes',
    down: 'down',
    up: 'up',
  };
  const RIGHT = new Set<Field>(['down', 'up', 'bytes', 'latency', 'elapsed', 'number', 'time']);

  const sorted = (f: Field) => SORTS[f] === links.order || (f === 'time' && links.order === 'ended');
  function sort(f: Field, by: Order) {
    links.order = f === 'time' && links.order === 'recent' ? 'ended' : by;
  }

  function open(r: Row) {
    links.inspect(links.primary?.key === r.key ? null : r);
  }
</script>

{#snippet cell(r: Row, f: Field)}
  {#if f === 'state'}
    {#if r.status === 'active'}<span class="live" title={statusWords(r)}></span>
    {:else if r.status === 'ended'}<span class="ended" title={statusWords(r)}>
        <Icon name="check-circle" size={13} />
      </span>
    {:else}<Mark
        shape={r.status === 'failed' ? 'failing' : 'refused'}
        size={11}
        quiet={r.status === 'failed' && !troubles.of(r)}
        label={r.status === 'failed' ? failureWords(r) : statusWords(r)}
      />{/if}
  {:else if f === 'source'}
    <span class="ellipsis" title={r.source.title}>{r.source.title}</span>
  {:else if f === 'target'}
    <span class="ellipsis" title={addressOf(r)}>{addressOf(r)}</span>
    {#if r.tries}<span class="times">{timesOf(r)}</span>{/if}
  {:else if f === 'protocol'}
    {@const p = protocolOf(r)}
    <span class="tag p-{p.toLowerCase()}" title={transportOf(r)}>{p}</span>
  {:else if f === 'rule'}
    <span class="ellipsis c2" title={r.rule.title}>{r.rule.title}</span>
  {:else if f === 'exit'}
    <span class="ellipsis" title={r.exit.title}>{r.exit.title}</span>
  {:else if f === 'down' || f === 'up'}
    <!-- What is open but still stays faint, and what is over has none. -->
    {#if r.kind === 'active'}
      {@const v = f === 'down' ? r.down : r.up}
      <span class="rate {f}" class:zero={v === 0} class:fast={v >= FAST}>{v === 0 ? '0' : speed(v)}</span>
    {/if}
  {:else if f === 'bytes'}
    {#if r.kind !== 'rejected'}
      <span class:c3={r.downloaded + r.uploaded === 0} title="↓ {size(r.downloaded)}  ↑ {size(r.uploaded)}">
        {size(r.downloaded + r.uploaded)}
      </span>
    {/if}
  {:else if f === 'latency'}
    {#if r.flow.timing?.first_download_ms != null}{ms(r.flow.timing.first_download_ms)}
    {:else if r.status === 'failed'}<span class="c2" class:bad={troubles.of(r)}>
        {r.failure ?? tr('失败', 'Failed', 'Сбой')}
      </span>
    {:else}<span class="c4">—</span>{/if}
  {:else if f === 'elapsed'}
    {#if r.fellBack || r.tries}<span class="c4">—</span>
    {:else}{lasting(Math.max(0, (r.ended ?? Math.max(app.flows.now(), r.started)) - r.started))}{/if}
  {:else if f === 'result'}
    <span class="ellipsis {r.status}" class:quiet={!troubles.of(r)} title={disconnect(r)}>
      {r.status === 'rejected' ? refusalWords(r) : statusWords(r)}
    </span>
  {:else if f === 'number'}
    <span class="c2 small">{r.id}</span>
  {:else}
    <span class="c2 small">
      {timeOfDay((links.order === 'ended' ? r.ended : null) ?? r.started, precise)}
    </span>
  {/if}
{/snippet}

<div class="table num" bind:clientWidth={width} style:--template={template} style:--gap="{GAP}px">
  <div class="heads">
    {#each columns as { id } (id)}
      {@const by = SORTS[id]}
      <span class="head" class:right={RIGHT.has(id)} class:center={id === 'state' || id === 'protocol'}>
        {#if id === 'state'}
          <Menu
            label={tr('排序', 'Sort', 'Порядок')}
            align="start"
            items={ORDERS.map(([value, label]) => ({ value, label, selected: links.order === value }))}
            onselect={(v) => (links.order = v as Order)}
          >
            {#snippet trigger({ toggle, open, id: menu })}
              <button
                type="button"
                class="sort"
                onclick={toggle}
                aria-label={tr('排序', 'Sort', 'Порядок')}
                title={tr('排序', 'Sort', 'Порядок')}
                aria-expanded={open}
                aria-controls={menu}
              >
                <Icon name="sort" size={14} />
              </button>
            {/snippet}
          </Menu>
        {:else if by}
          <button type="button" class:on={sorted(id)} aria-pressed={sorted(id)} onclick={() => sort(id, by)}>
            {#if id === 'down' || id === 'up'}<span class={id}>{id === 'up' ? '↑' : '↓'}</span>{/if}
            {id === 'time' && links.order === 'ended' ? tr('结束', 'End', 'Конец') : TITLES[id]}
            {#if sorted(id)}<Icon name="chevron-down" size={11} />{/if}
          </button>
        {:else}{TITLES[id]}{/if}
      </span>
    {/each}
  </div>
  <div class="rows">
    <VirtualList
      bind:this={view}
      bind:away
      rows={links.rows}
      height={HEIGHT}
      label={tr('连接', 'Connections', 'Подключения')}
      {list}
      grows={links.order === 'recent' || links.order === 'ended'}
      held={links.held}
      onpointed={(inside) => (links.pointed = inside)}
    >
      {#snippet row(r, i)}
        <div role="listitem">
          <button
            type="button"
            class="row"
            class:odd={i % 2 === 1}
            class:chosen={chosen === r.key || links.inspected?.key === r.key}
            onclick={() => open(r)}
          >
            {#each columns as { id } (id)}
              <span
                class="cell"
                class:right={RIGHT.has(id)}
                class:center={id === 'state' || id === 'protocol'}
              >
                {@render cell(r, id)}
              </span>
            {/each}
          </button>
        </div>
      {/snippet}
    </VirtualList>
  </div>
</div>

<style>
  .table {
    display: flex;
    flex-direction: column;
    min-height: 0;
    height: 100%;
    font-size: 12.5px;
  }
  .heads,
  .row {
    display: grid;
    grid-template-columns: var(--template);
    column-gap: var(--gap);
    align-items: center;
    padding: 0 8px;
  }
  .heads {
    flex: none;
    height: 28px;
    margin: 0 6px;
    font-size: 11.5px;
    font-weight: 500;
    color: var(--t3);
  }
  .rows {
    flex: 1;
    min-height: 0;
    border-top: 1px solid var(--line);
  }
  .rows :global(.list) {
    padding: 0 6px;
    scrollbar-width: none;
  }
  .head,
  .cell {
    display: flex;
    align-items: center;
    min-width: 0;
    overflow: hidden;
    white-space: nowrap;
  }
  .right {
    justify-content: flex-end;
  }
  .center {
    justify-content: center;
  }
  .head {
    overflow: visible;
  }
  .head button {
    display: inline-flex;
    align-items: center;
    gap: 3px;
    height: 24px;
    padding: 0;
    border: 0;
    background: none;
    color: inherit;
    font: inherit;
    white-space: nowrap;
  }
  .head button:hover,
  .head .on {
    color: var(--t1);
  }
  .row {
    width: 100%;
    height: 26px;
    border: 0;
    border-radius: 5px;
    background: none;
    color: var(--t1);
    font: inherit;
    line-height: 18px;
    text-align: left;
  }
  .odd {
    background: var(--panel-hover);
  }
  .row:hover {
    background: var(--fill);
  }
  .row:focus-visible {
    outline-offset: -2px;
  }
  .live {
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--ok);
  }
  .times {
    flex: none;
    margin-left: 6px;
    color: var(--t3);
  }
  .ended,
  .c4,
  .zero {
    color: var(--t4);
  }
  .c2 {
    color: var(--t2);
  }
  .c3 {
    color: var(--t3);
  }
  .small {
    font-size: var(--fs-12);
  }
  .bad,
  .failed:not(.quiet) {
    color: var(--danger);
  }
  .failed.quiet {
    color: var(--t2);
  }
  .rejected {
    color: var(--reject);
  }
  .down {
    color: var(--down-text);
  }
  .up {
    color: var(--up-text);
  }
  .rate.zero {
    color: var(--t4);
  }
  .fast {
    font-weight: 600;
  }
  .tag {
    --tint: var(--t3);
    padding: 0 5px;
    border-radius: 4px;
    background: color-mix(in srgb, var(--tint) 13%, transparent);
    color: var(--tint);
    font-size: 10px;
    font-weight: 600;
    line-height: 16px;
  }
  .p-tls {
    --tint: var(--up-text);
  }
  .p-tcp,
  .p-http {
    --tint: var(--down-text);
  }
  .p-quic {
    --tint: var(--reject);
  }
  .p-udp {
    --tint: var(--leg-local);
  }
  /* The chosen row is one colour with one ink. */
  .row.chosen,
  .row.chosen:hover {
    background: var(--accent);
    color: var(--on-accent);
  }
  .chosen :is(.c2, .c3, .c4, .times, .ended, .down, .up, .zero, .bad, .failed.failed, .rejected),
  .chosen :global(.mark) {
    color: inherit;
  }
  .chosen .live {
    background: var(--on-accent);
  }
  .chosen .tag {
    --tint: var(--on-accent);
    background: color-mix(in srgb, var(--on-accent) 22%, transparent);
  }
</style>
