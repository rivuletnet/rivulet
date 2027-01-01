<script lang="ts">
  import { tr } from '../../locale';

  // One connection, or two held against each other.
  import { size, speed } from '../../format';
  import { facts, type Field } from '../../insight/facts';
  import { title, whenFull } from '../../insight/problems';
  import {
    addressOf,
    disconnect,
    protocolOf,
    slowWords,
    statusWords,
    type Point,
    type Row,
  } from '../../insight/rows';
  import { useApp } from '../../stores/context';
  import { go, openPoint, openProblem } from '../../stores/insight-nav';
  import type { LinksState } from '../../stores/insight.svelte';
  import { WORDS } from '../../words';
  import Button from '../Button.svelte';
  import Icon from '../Icon.svelte';
  import Mark, { shapeOf } from './Mark.svelte';
  import SubjectIcon from './SubjectIcon.svelte';

  interface Props {
    links: LinksState;
    row: Row;
    phone?: boolean;
  }
  let { links, row, phone = false }: Props = $props();
  const app = useApp();
  const { insight } = app;

  let reference = $derived(links.reference);
  let sections = $derived(facts(row, reference, (id) => app.networkTitle(id)));
  let problem = $derived(insight.discovery.covering(row));
  let slow = $derived(slowWords(row));
  let counterpart = $derived(reference ? null : links.counterpart);

  function open(p: Point) {
    if (p.axis === 'exit' && p.key === '\0') return links.follow([p]);
    openPoint(app, p, links);
  }
  const canOpen = (p: Point): boolean => !(p.axis === 'exit' && !p.key);

  async function close() {
    const done = await app.run(
      () => app.kernel.rpc.call('flows.close', { selection: { flow_id: row.id } }),
      tr('关闭连接失败', 'Could not close connection', 'Не удалось закрыть подключение'),
    );
    if (done) app.toast(tr('连接已关闭', 'Connection closed', 'Подключение закрыто'));
  }
</script>

{#snippet value(v: Field['value'])}
  {#if v === null}<span class="none">—</span>
  {:else if typeof v === 'string'}<span class="text">{v}</span>
  {:else if canOpen(v)}<button type="button" class="point" title={v.title} onclick={() => open(v)}>
      {v.title}
    </button>
  {:else}{v.title}{/if}
{/snippet}

<div class="details" class:phone>
  <header>
    {#if !phone}<SubjectIcon point={row.source} size={38} />{/if}
    <div class="who">
      {#if phone}
        <h2>{addressOf(row)}</h2>
        <p class="num">
          <span class="status {row.status}" class:quiet={!insight.discovery.troubles.of(row)}>
            {statusWords(row)}
          </span>
          {#if slow}<span class="slow">{slow}</span>{/if}
          <span class="tag">{protocolOf(row)}</span>
          <span class="id">#{row.id}</span>
        </p>
      {:else}
        <h2>
          <span class="ellipsis">{row.source.title}</span>
          <span class="id num">#{row.id}</span>
          <span class="status {row.status}" class:quiet={!insight.discovery.troubles.of(row)}>
            {statusWords(row)}
          </span>
          {#if slow}<span class="slow">{slow}</span>{/if}
        </h2>
        <p><span class="tag">{protocolOf(row)}</span><span class="ellipsis num">{addressOf(row)}</span></p>
      {/if}
    </div>
    <div class="actions">
      {#if reference}
        <Button size="sm" icon="compare" onclick={() => links.finishComparison()}>
          {tr('结束对照', 'End comparison', 'Завершить сравнение')}
        </Button>
      {:else if counterpart}
        <Button size="sm" icon="compare" onclick={() => counterpart && links.compare(counterpart)}>
          {tr('对照同目标', 'Compare same destination', 'Сравнить ту же цель')}
        </Button>
      {/if}
      <Button
        size="sm"
        onclick={() => go({ at: 'route', target: row.kind === 'rejected' ? row.flow.destination : row.key })}
      >
        {tr('核对规则', 'Check rules', 'Проверить правила')}
      </Button>
      {#if row.kind === 'active'}
        <Button size="sm" variant="danger" disabled={!app.can('flows.close')} onclick={close}>
          {tr('关闭连接', 'Close connection', 'Закрыть подключение')}
        </Button>
      {/if}
      {#if !phone}
        <Button
          size="sm"
          variant="ghost"
          icon="close"
          label={tr('关闭详情', 'Close details', 'Закрыть сведения')}
          onclick={() => links.close()}
        />
      {/if}
    </div>
  </header>
  {#if row.kind === 'active' && phone}
    <p class="rates num">
      <span class="down">↓ {speed(row.down)}</span> <span class="up">↑ {speed(row.up)}</span>
      <span class="c3">{size(row.downloaded + row.uploaded)}</span>
    </p>
  {/if}
  {#if problem}
    <button type="button" class="problem" onclick={() => problem && openProblem(problem)}>
      <Mark shape={shapeOf(problem)} />
      <span class="link">{title(problem, insight.names)}</span>
      <span class="num">{whenFull(problem, insight.now())}</span>
      {#if phone}<Icon name="chevron-right" size={14} />{/if}
    </button>
  {/if}
  {#if row.status === 'failed' && disconnect(row)}<p class="error">{disconnect(row)}</p>{/if}
  <div class="sections">
    {#each sections as s (s.title)}
      <section>
        <h3>
          {s.title}
          {#if reference}<span class="sides">
              <span>{tr('参照', 'Reference', 'Образец')}</span><span>
                {tr('所选', 'Selected', 'Выбрано')}
              </span>
            </span>{/if}
        </h3>
        <dl class="num" class:two={reference}>
          {#each s.fields as f (f.title)}
            <div class:changed={f.changed}>
              <dt>{f.title}</dt>
              {#if reference}<dd class="other">{@render value(f.other)}</dd>{/if}
              <dd>{@render value(f.value)}</dd>
            </div>
          {/each}
        </dl>
      </section>
    {/each}
  </div>
  <span class="sr-only">
    {tr(
      '$1 $2，$3 $4',
      '$1 $2, $3 $4',
      '$1 $2, $3 $4',
      WORDS.download,
      size(row.downloaded),
      WORDS.upload,
      size(row.uploaded),
    )}
  </span>
</div>

<style>
  .details {
    font-size: var(--fs-12);
    line-height: 18px;
  }
  header {
    display: flex;
    align-items: center;
    gap: 11px;
  }
  .who {
    flex: 1;
    min-width: 0;
  }
  h2 {
    display: flex;
    align-items: baseline;
    gap: 8px;
    margin: 0;
    font-size: 15px;
    line-height: 20px;
    font-weight: 600;
  }
  .who p {
    display: flex;
    align-items: center;
    gap: 7px;
    margin: 1px 0 0;
    min-width: 0;
    color: var(--t2);
  }
  .id {
    flex: none;
    font-size: var(--fs-12);
    font-weight: 400;
    color: var(--t3);
  }
  .status {
    flex: none;
    font-size: var(--fs-12);
    font-weight: 400;
    color: var(--t3);
  }
  .slow {
    color: var(--reject);
  }
  .status.active {
    color: var(--ok);
  }
  .status.failed:not(.quiet) {
    color: var(--danger);
  }
  .status.rejected {
    color: var(--reject);
  }
  .tag {
    flex: none;
    padding: 0 5px;
    border-radius: 4px;
    background: var(--panel-raised2);
    color: var(--t2);
    font-size: 10px;
    font-weight: 600;
    line-height: 16px;
  }
  .actions {
    display: flex;
    align-items: center;
    gap: 7px;
  }
  .problem {
    display: flex;
    align-items: center;
    gap: 7px;
    margin: 10px 0 0;
    padding: 0;
    border: 0;
    background: none;
    color: var(--t3);
    font: inherit;
  }
  .link {
    color: var(--accent-text);
  }
  .error {
    margin: 8px 0 0;
    color: var(--danger-text);
    overflow-wrap: anywhere;
  }
  .sections {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(212px, 1fr));
    gap: 14px 26px;
    margin-top: 14px;
  }
  h3 {
    display: flex;
    justify-content: space-between;
    margin: 0 0 4px;
    font-size: var(--fs-12);
    line-height: 18px;
    font-weight: 500;
    color: var(--t3);
  }
  dl {
    margin: 0;
  }
  dl > div {
    display: grid;
    grid-template-columns: 62px minmax(0, 1fr);
    gap: 10px;
    padding: 2px 0;
  }
  dt {
    color: var(--t3);
  }
  dd {
    margin: 0;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .text {
    white-space: pre-line;
  }
  .two > div,
  .sides {
    grid-template-columns: 62px minmax(0, 1fr) minmax(0, 1fr);
  }
  .sides {
    display: grid;
    flex: 1;
    gap: 10px;
    margin-left: -48px;
  }
  .sides span:first-child {
    grid-column: 2;
  }
  .other {
    color: var(--t3);
  }
  .two .changed dd:last-child {
    font-weight: 600;
  }
  .none {
    color: var(--t4);
  }
  .point {
    max-width: 100%;
    padding: 0;
    border: 0;
    background: none;
    color: var(--accent-text);
    font: inherit;
    text-align: inherit;
    overflow-wrap: anywhere;
  }
  .point:hover {
    text-decoration: underline;
  }

  .phone {
    font-size: var(--fs-14);
    line-height: 20px;
  }
  .phone header {
    display: block;
  }
  .phone h2 {
    display: block;
    font-size: var(--fs-20);
    line-height: 26px;
    overflow-wrap: anywhere;
  }
  .phone .who p {
    margin-top: 4px;
  }
  .phone :is(.status, .id) {
    font-size: var(--fs-13);
  }
  .phone .actions {
    flex-wrap: wrap;
    margin-top: 12px;
  }
  .phone .actions :global(.btn) {
    height: 34px;
    padding: 0 12px;
    font-size: var(--fs-13);
  }
  .rates {
    display: flex;
    gap: 14px;
    margin: 12px 0 0;
  }
  .down {
    color: var(--down-text);
  }
  .up {
    color: var(--up-text);
  }
  .c3 {
    color: var(--t3);
  }
  .phone .problem {
    width: 100%;
    min-height: 44px;
  }
  .phone .problem :global(svg:last-child) {
    margin-left: auto;
  }
  .phone .sections {
    display: block;
    margin-top: 8px;
  }
  .phone section {
    margin-top: 20px;
  }
  .phone h3 {
    font-size: var(--fs-17);
    line-height: 24px;
    font-weight: 600;
    color: var(--t1);
  }
  .phone dl > div {
    grid-template-columns: auto minmax(0, 1fr);
    gap: 16px;
    min-height: 44px;
    align-items: center;
    border-bottom: 1px solid var(--line);
  }
  .phone dl:not(.two) dd {
    text-align: right;
  }
  .phone dl.two > div,
  .phone .sides {
    grid-template-columns: 72px minmax(0, 1fr) minmax(0, 1fr);
  }
  .phone .sides {
    margin-left: 0;
    flex: none;
    width: 100%;
    font-size: var(--fs-12);
    font-weight: 400;
    color: var(--t3);
  }
  .phone h3:has(.sides) {
    display: block;
  }
</style>
