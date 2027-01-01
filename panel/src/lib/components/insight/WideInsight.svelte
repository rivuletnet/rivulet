<script lang="ts">
  import { tr } from '../../locale';

  // 洞察 in a wide window: on the left which of its two pages shows and what of it, on the
  // right the connections with the details of what is chosen below them, or the discoveries.
  import { WORDS } from '../../words';
  import { timeOfDay } from '../../format';
  import { discovering, placeOf } from '../../insight/place';
  import { everyNetwork, networkScopes } from '../../insight/menus';
  import { PERIODS, periodLabel, SHOWS, type Period } from '../../insight/pool';
  import { whenFull } from '../../insight/problems';
  import { useApp } from '../../stores/context';
  import { go, openPoint, openProblem, readEvidence, turnInto } from '../../stores/insight-nav';
  import { router } from '../../stores/router.svelte';
  import Button from '../Button.svelte';
  import Icon from '../Icon.svelte';
  import Segmented from '../Segmented.svelte';
  import DiscoveryView from './DiscoveryView.svelte';
  import Flow from './Flow.svelte';
  import LinkDetails from './LinkDetails.svelte';
  import LinkTable from './LinkTable.svelte';
  import Mark, { shapeOf } from './Mark.svelte';
  import Nothing from './Nothing.svelte';
  import Pick from './Pick.svelte';
  import ProblemList from './ProblemList.svelte';
  import RouteCheck from './RouteCheck.svelte';
  import Search from './Search.svelte';
  import SubjectDetails from './SubjectDetails.svelte';
  import SubjectIcon from './SubjectIcon.svelte';
  import SubjectList from './SubjectList.svelte';

  const app = useApp();
  const { insight } = app;
  const { discovery } = insight;

  let place = $derived(placeOf(router.param));
  let found = $derived(discovering(place));
  let links = $derived(place.at === 'evidence' && insight.aside?.evidence ? insight.aside : insight.links);

  // A page of a phone's is something chosen here: the address is turned into that.
  $effect(() => {
    const p = place;
    if (p.at === 'subject' || p.at === 'through') {
      openPoint(app, insight.titled(p.subject));
      if (p.at === 'through' && p.failed) insight.links.select('failed');
      turnInto({ at: 'links' });
    } else if (p.at === 'problems' || p.at === 'movers') turnInto({ at: 'discoveries' });
    else if (p.at === 'link' && app.flows.loaded) {
      const row = insight.found(p.key);
      if (row) insight.links.inspect(row);
      turnInto({ at: 'links' });
    } else if (p.at === 'evidence') {
      const problem = discovery.problem(p.id);
      if (problem) void readEvidence(app, problem);
      else if (discovery.loaded) turnInto({ at: 'discoveries' });
    }
  });
  $effect(() => {
    if (found) discovery.select(place.at === 'problem' ? place.id : null);
    // One that turned out to be part of another, or fell out of the record.
    if (place.at === 'problem' && discovery.loaded && !discovery.problem(place.id))
      turnInto({ at: 'discoveries' });
  });

  let problem = $derived(found ? discovery.selected : null);
  let totals = $derived(links.pool.totals);
  let away = $state(false);
  let table: { toTop: () => void } | undefined = $state();
  let scopes = $derived(networkScopes(app, links.everywhere));

  function visit(at: 'links' | 'discoveries') {
    // Once more leads back to the whole list.
    if (at === 'links' && place.at === 'links') insight.links.clear();
    if (at === 'discoveries' && found) discovery.search = '';
    go({ at });
  }
</script>

<div class="insight">
  <div class="left">
    <div class="pages">
      {#each [{ at: 'links', label: tr('连接', 'Connections', 'Подключения'), icon: 'connections' }, { at: 'discoveries', label: tr('发现', 'Discovery', 'Обзор'), icon: 'pulse' }] as const as p (p.at)}
        {@const on = (p.at === 'discoveries') === found}
        <button type="button" class:on aria-current={on ? 'page' : undefined} onclick={() => visit(p.at)}>
          <Icon name={p.icon} />
          <span>{p.label}</span>
          {#if p.at === 'discoveries' && discovery.pressing > 0}
            <span
              class="badge num"
              aria-label={tr(
                '$1 个正在发生的问题',
                'Ongoing problems: $1',
                'Текущие проблемы: $1',
                discovery.pressing,
              )}
            >
              {discovery.pressing}
            </span>
          {/if}
        </button>
      {/each}
    </div>
    {#if found}
      <div class="problems">
        <ProblemList
          onpick={(p) => (p.id === discovery.selection ? go({ at: 'discoveries' }) : openProblem(p))}
        />
      </div>
    {:else}
      <SubjectList {links} />
    {/if}
  </div>

  <div class="main">
    <header>
      <h1>{found ? tr('发现', 'Discovery', 'Обзор') : tr('连接', 'Connections', 'Подключения')}</h1>
      <div class="chips">
        {#each problem ? [problem] : [] as selected (selected.id)}
          <span class="chip">
            <Mark shape={shapeOf(selected)} />
            <span class="num">
              {whenFull(selected, insight.now(), false)}
            </span>
            <button
              type="button"
              aria-label={tr('不再选中', 'Deselect', 'Снять выделение')}
              onclick={() => go({ at: 'discoveries' })}
            >
              <Icon name="close" size={12} />
            </button>
          </span>
        {/each}
        {#if !found && links.evidence}
          <span class="chip">
            <span class="ellipsis" title={links.evidence.title}>{links.evidence.title}</span>
            <button
              type="button"
              aria-label={tr('回到问题', 'Back to problems', 'К проблемам')}
              onclick={() => links.evidence && go({ at: 'problem', id: links.evidence.id })}
            >
              <Icon name="close" size={12} />
            </button>
          </span>
        {/if}
        {#if !found}
          {#each links.filters as f (f.axis + f.key)}
            {@const title = insight.named(f).title}
            <span class="chip">
              {#if f.axis === 'source' || f.axis === 'site'}<SubjectIcon point={f} size={16} />{/if}
              <span class="ellipsis" {title}>{title}</span>
              <button
                type="button"
                aria-label={tr('去掉 $1', 'Remove $1', 'Убрать $1', title)}
                onclick={() => links.toggle(f)}
              >
                <Icon name="close" size={12} />
              </button>
            </span>
          {/each}
        {/if}
      </div>
      {#if found}
        <Pick
          label={WORDS.network}
          items={everyNetwork(app, discovery.network)}
          onselect={(v) => {
            go({ at: 'discoveries' });
            discovery.on(v || null);
          }}
        />
        <Search bind:value={discovery.search} label={tr('搜索发现', 'Search discovery', 'Поиск по обзору')} />
      {:else}
        <Segmented
          label={tr('状态', 'Status', 'Состояние')}
          size="sm"
          value={links.show}
          options={SHOWS.map(([value, label]) => ({
            value,
            label,
            count: totals[value],
            alarm: value === 'failed' && links.pool.troubled,
          }))}
          onchange={(v) => links.select(v)}
        />
        <Search bind:value={links.search} label={tr('搜索连接', 'Search connections', 'Поиск подключений')} />
      {/if}
    </header>

    {#if found}
      <div class="body"><DiscoveryView /></div>
    {:else}
      <div class="body links">
        <div class="table">
          <LinkTable bind:this={table} {links} bind:away />
          {#if links.rows.length === 0}<div class="nothing"><Nothing {links} /></div>{/if}
        </div>
        {#if place.at === 'route'}
          <div class="check">
            <span class="close">
              <Button
                size="sm"
                variant="ghost"
                icon="close"
                label={tr('关闭核对', 'Close rule check', 'Закрыть проверку')}
                onclick={() => router.back('insight')}
              />
            </span>
            {#key place.target}<RouteCheck target={place.target} />{/key}
          </div>
        {:else if links.primary}
          <div class="panel scroll"><LinkDetails {links} row={links.inspected ?? links.primary} /></div>
        {:else if links.subject}
          <div class="panel">
            {#key links.subject.key}<SubjectDetails point={links.subject} {links} />{/key}
          </div>
        {/if}
      </div>
      <footer class="num">
        {#if links.evidence}
          <span>{tr('$1 条', '$1', '$1', links.pool.totals.all)}</span>
          {#if links.evidence.frame.incomplete}<span class="c3">
              {tr('记录不完整', 'Incomplete data', 'Неполные данные')}
            </span>{/if}
        {:else}
          <button
            type="button"
            class="pause"
            aria-label={links.paused
              ? tr('继续刷新', 'Resume updates', 'Возобновить обновления')
              : tr('暂停刷新', 'Pause updates', 'Приостановить обновления')}
            title={links.paused
              ? tr('继续刷新', 'Resume updates', 'Возобновить обновления')
              : tr('暂停刷新', 'Pause updates', 'Приостановить обновления')}
            onclick={() => links.pause(!links.paused)}
          >
            <Icon name={links.paused ? 'play' : 'pause'} size={14} />
          </button>
          {#if links.paused}<span class="stopped">
              {tr('暂停于 $1', 'Paused at $1', 'Пауза с $1', timeOfDay((links.frame?.end ?? 1) - 1))}
            </span>{/if}
          <span><i class="dot"></i>{tr('$1 活动', '$1 active', 'Активно: $1', totals.active)}</span>
          <Flow value={links.pool.down} rate />
          <Flow up value={links.pool.up} rate />
          {#if app.flows.incomplete}<span class="c3">
              {tr('记录不完整', 'Incomplete data', 'Неполные данные')}
            </span>{/if}
        {/if}
        <span class="right">
          {#if away}
            <button
              type="button"
              class="pause"
              aria-label={tr('回到顶部', 'Back to top', 'Наверх')}
              title={tr('回到顶部', 'Back to top', 'Наверх')}
              onclick={() => table?.toTop()}
            >
              <Icon name="to-top" size={14} />
            </button>
          {/if}
          {#if !links.evidence}
            <Pick label={WORDS.network} items={scopes} onselect={(v) => (links.everywhere = v === '')} />
            <Pick
              label={tr('时段', 'Time range', 'Период')}
              items={PERIODS.map((p) => ({
                value: String(p),
                label: periodLabel(p),
                selected: p === links.period,
              }))}
              onselect={(v) => (links.period = Number(v) as Period)}
            />
          {/if}
        </span>
      </footer>
    {/if}
  </div>
</div>

<style>
  .insight {
    display: flex;
    height: 100vh;
    height: 100dvh;
    min-height: 420px;
  }
  .left {
    display: flex;
    flex: 0 0 214px;
    min-width: 0;
    flex-direction: column;
    min-height: 0;
    border-right: 1px solid var(--line);
  }
  .pages {
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding: 12px 10px 9px;
    border-bottom: 1px solid var(--line);
  }
  .pages button {
    display: flex;
    align-items: center;
    gap: 9px;
    height: 31px;
    padding: 0 9px;
    border: 0;
    border-radius: var(--r-control);
    background: none;
    color: var(--t1);
    font-size: var(--fs-13);
    text-align: left;
  }
  .pages button:hover {
    background: var(--fill);
  }
  .pages .on,
  .pages .on:hover {
    background: var(--panel-raised2);
    font-weight: 600;
  }
  .pages .on :global(svg) {
    color: var(--accent-text);
  }
  .badge {
    min-width: 18px;
    height: 18px;
    margin-left: auto;
    padding: 0 5px;
    border-radius: 9px;
    background: var(--reject);
    color: var(--on-accent);
    font-size: var(--fs-11);
    line-height: 18px;
    font-weight: 600;
    text-align: center;
  }
  .problems {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    padding: 0 10px 14px;
  }
  .main {
    display: flex;
    flex: 1;
    flex-direction: column;
    min-width: 0;
    container: insight / inline-size;
  }
  header {
    display: flex;
    flex: none;
    align-items: center;
    gap: 12px;
    min-height: 52px;
    flex-wrap: wrap;
    padding: 8px 16px 8px 20px;
  }
  h1 {
    flex: none;
    margin: 0;
    font-size: 15px;
    line-height: 20px;
    font-weight: 600;
  }
  .chips {
    display: flex;
    flex: 1;
    gap: 6px;
    min-width: 0;
    overflow: hidden;
  }
  .chip {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    flex: 0 1 auto;
    min-width: 48px;
    height: 26px;
    padding: 0 3px 0 8px;
    border-radius: var(--r-small);
    background: var(--accent-tint);
    font-size: var(--fs-12);
    white-space: nowrap;
  }
  .chip button {
    display: flex;
    flex: none;
    padding: 4px;
    border: 0;
    background: none;
    color: var(--t3);
  }
  .chip button:hover {
    color: var(--t1);
  }
  .body {
    flex: 1;
    min-height: 0;
  }
  .links {
    display: flex;
    flex-direction: column;
    position: relative;
  }
  .table {
    position: relative;
    flex: 1;
    min-height: 0;
  }
  .nothing {
    position: absolute;
    inset: 28px 0 0;
    display: grid;
    place-items: center;
  }
  .panel {
    flex: none;
    height: clamp(224px, 37%, 340px);
    border-top: 1px solid var(--line);
    background: var(--panel-raised);
  }
  .scroll {
    padding: 14px 20px;
    overflow-y: auto;
  }
  .check {
    position: absolute;
    inset: 0 0 0 auto;
    width: min(100%, 368px);
    padding: 18px 20px;
    overflow-y: auto;
    border-left: 1px solid var(--line);
    border-top: 1px solid var(--line);
    background: var(--panel-raised);
  }
  .close {
    float: right;
    margin: -4px -6px 0 8px;
  }
  footer {
    display: flex;
    flex: none;
    align-items: center;
    gap: 16px;
    min-height: 38px;
    flex-wrap: wrap;
    row-gap: 0;
    padding: 4px 14px 4px 16px;
    border-top: 1px solid var(--line);
    font-size: var(--fs-12);
  }
  footer > :global(*) {
    white-space: nowrap;
  }
  .pause {
    display: inline-flex;
    padding: 5px;
    margin: 0 -4px;
    border: 0;
    border-radius: var(--r-small);
    background: none;
    color: var(--t2);
  }
  .pause:hover {
    background: var(--fill);
  }
  .dot {
    display: inline-block;
    width: 7px;
    height: 7px;
    margin-right: 6px;
    border-radius: 50%;
    background: var(--ok);
  }
  .stopped {
    color: var(--reject);
  }
  .c3 {
    color: var(--t3);
  }
  .right {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-left: auto;
  }
  @container insight (max-width: 440px) {
    header {
      gap: 6px;
      padding-inline: 10px;
    }
    header :global(.seg) {
      max-width: 100%;
      overflow-x: auto;
    }
    header :global(.seg button) {
      padding-inline: 5px;
    }
    footer {
      gap: 0 10px;
    }
    .right {
      flex-wrap: wrap;
    }
  }
</style>
