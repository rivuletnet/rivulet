<script lang="ts">
  import { tr } from '../../locale';

  // 洞察 on a phone: one page at a time, each with its own address.
  import { tick, untrack, type Snippet } from 'svelte';
  import { above, discovering, paramOf, placeOf, type Place } from '../../insight/place';
  import { useApp } from '../../stores/context';
  import { go, openPoint, openProblem, placeHref, readEvidence, turnInto } from '../../stores/insight-nav';
  import { LinksState } from '../../stores/insight.svelte';
  import { router } from '../../stores/router.svelte';
  import Icon from '../Icon.svelte';
  import { axisName } from './axes';
  import LinkDetails from './LinkDetails.svelte';
  import Movers, { movers } from './Movers.svelte';
  import PhoneDiscovery from './PhoneDiscovery.svelte';
  import PhoneLinks from './PhoneLinks.svelte';
  import ProblemDetails from './ProblemDetails.svelte';
  import ProblemList from './ProblemList.svelte';
  import RouteCheck from './RouteCheck.svelte';
  import Search from './Search.svelte';
  import SubjectDetails from './SubjectDetails.svelte';

  const app = useApp();
  const { insight } = app;
  const { discovery } = insight;

  let place = $derived(placeOf(router.param));
  let pages = $derived(place.at === 'links' || place.at === 'discoveries');

  // A problem's page: the one chosen, or back to the others when it is no longer there.
  $effect(() => {
    const p = place;
    if (p.at === 'problem' || p.at === 'evidence') {
      const problem = discovery.problem(p.id);
      if (p.at === 'evidence' && problem) void readEvidence(app, problem);
      if (p.at === 'problem') discovery.select(p.id);
      if (!problem && discovery.loaded) turnInto(above(p));
    } else if (discovering(p)) discovery.select(null);
  });

  // Connections of a subject, apart from the list and its conditions.
  let through = $derived.by(() => {
    if (place.at !== 'through') return null;
    const { subject, failed } = place;
    return untrack(() => {
      const state = new LinksState(app);
      state.follow([insight.titled(subject)], failed ? 'failed' : 'all');
      state.period = insight.links.period;
      return state;
    });
  });
  /** The list the open connection was in. */
  let from = $state.raw<LinksState>(insight.links);
  $effect(() => {
    if (place.at === 'through' && through) from = through;
    else if (place.at === 'evidence' && insight.aside) from = insight.aside;
    else if (pages) from = insight.links;
  });

  let link = $derived.by(() => {
    if (place.at !== 'link') return null;
    const open = from.inspected;
    if (open && (open.key === place.key || from.reference?.key === place.key)) return open;
    return insight.found(place.key);
  });

  // Where a page was left is where it is come back to.
  // eslint-disable-next-line svelte/prefer-svelte-reactivity -- read when a page is come back to, never shown
  const places = new Map<string, number>();
  let shown = '';
  $effect.pre(() => {
    const next = router.param ?? '';
    if (next === shown) return;
    places.set(shown, window.scrollY);
    shown = next;
    const to = router.returned ? (places.get(next) ?? 0) : 0;
    void tick().then(() => window.scrollTo(0, to));
  });

  let search = $state('');
  const TITLES: Partial<Record<Place['at'], string>> = {
    problems: tr('问题', 'Problems', 'Проблемы'),
    problem: tr('问题', 'Problems', 'Проблемы'),
    evidence: tr('连接', 'Connections', 'Подключения'),
    through: tr('连接', 'Connections', 'Подключения'),
    link: tr('连接', 'Connections', 'Подключения'),
    route: tr('核对规则', 'Check rules', 'Проверить правила'),
  };
  let title = $derived(
    place.at === 'subject'
      ? axisName(place.subject.axis)
      : place.at === 'movers'
        ? axisName(place.axis)
        : TITLES[place.at],
  );
</script>

{#snippet top(tools?: Snippet)}
  <header>
    {#if pages}
      <nav class="switch" aria-label={tr('洞察', 'Insights', 'Аналитика')}>
        <a href={placeHref({ at: 'links' })} aria-current={place.at === 'links' ? 'page' : undefined}>
          {tr('连接', 'Connections', 'Подключения')}
        </a>
        <a href={placeHref({ at: 'discoveries' })} aria-current={place.at === 'links' ? undefined : 'page'}>
          {tr('发现', 'Discovery', 'Обзор')}{#if discovery.pressing > 0}<span class="badge num">
              {discovery.pressing}
            </span>{/if}
        </a>
      </nav>
    {:else}
      <button
        type="button"
        class="back"
        aria-label={tr('返回', 'Back', 'Назад')}
        onclick={() => router.back('insight', paramOf(above(place)))}
      >
        <Icon name="chevron-left" size={22} />
      </button>
      <h1>{title}</h1>
    {/if}
    <span class="tools">
      {#if tools}{@render tools()}{/if}
    </span>
  </header>
{/snippet}

{#if place.at === 'links'}
  <PhoneLinks links={insight.links} bar={top} />
{:else if place.at === 'discoveries'}
  <PhoneDiscovery bar={top} />
{:else if place.at === 'through' && through}
  {#key through}<PhoneLinks links={through} bar={top} />{/key}
{:else if place.at === 'evidence'}
  {#if insight.aside?.evidence?.id === place.id}
    <PhoneLinks links={insight.aside} bar={top} />
  {:else}{@render top()}{/if}
{:else}
  {@render top()}
  <div class="page">
    {#if place.at === 'problems'}
      <Search
        bind:value={discovery.search}
        label={tr('搜索问题', 'Search problems', 'Поиск проблем')}
        phone
      />
      <ProblemList phone onpick={(p) => openProblem(p)} />
    {:else if place.at === 'movers'}
      {@const all = movers(place.axis, discovery, '')}
      <Search
        bind:value={search}
        label={tr('搜索$1', 'Search: $1', 'Поиск: $1', axisName(place.axis))}
        phone
      />
      <Movers
        phone
        rows={movers(place.axis, discovery, search)}
        most={(all[0]?.down ?? 0) + (all[0]?.up ?? 0)}
        onpick={(p) => openPoint(app, p)}
      />
    {:else if place.at === 'problem'}
      {#each discovery.selected ? [discovery.selected] : [] as problem (problem.id)}<ProblemDetails
          {problem}
          phone
        />{/each}
    {:else if place.at === 'subject'}
      {@const subject = place.subject}
      {#key subject.key}
        <SubjectDetails
          point={insight.titled(subject)}
          links={insight.links}
          phone
          onlinks={(failed) => go({ at: 'through', subject, failed })}
        />
      {/key}
    {:else if place.at === 'link'}
      {#if link}<LinkDetails links={from} row={link} phone />
      {:else if app.flows.loaded}<p class="none">
          {tr(
            '这条连接的记录已经不在了',
            'This connection record is no longer available',
            'Запись об этом подключении больше недоступна',
          )}
        </p>{/if}
    {:else if place.at === 'route'}
      {#key place.target}<RouteCheck target={place.target} />{/key}
    {/if}
  </div>
{/if}

<style>
  header {
    position: sticky;
    z-index: 5;
    top: 0;
    display: flex;
    align-items: center;
    height: calc(56px + env(safe-area-inset-top));
    margin-top: calc(-12px - env(safe-area-inset-top));
    padding: env(safe-area-inset-top) 10px 0 var(--gutter);
    background: var(--panel-page);
  }
  .switch {
    display: flex;
    padding: 3px;
    border-radius: 10px;
    background: var(--panel-raised2);
  }
  .switch a {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 6px;
    min-width: 72px;
    height: 32px;
    padding: 0 12px;
    border-radius: 8px;
    color: var(--t2);
    font-size: var(--fs-14);
    text-decoration: none;
  }
  .switch [aria-current] {
    background: var(--panel-card);
    color: var(--t1);
    font-weight: 600;
    box-shadow: var(--shadow-knob);
  }
  .badge {
    min-width: 17px;
    height: 17px;
    padding: 0 5px;
    border-radius: 9px;
    background: var(--reject);
    color: var(--on-accent);
    font-size: var(--fs-11);
    line-height: 17px;
    font-weight: 600;
    text-align: center;
  }
  h1 {
    position: absolute;
    left: 50%;
    margin: 0;
    transform: translateX(-50%);
    font-size: var(--fs-17);
    line-height: 24px;
    font-weight: 600;
  }
  .back {
    display: flex;
    align-items: center;
    justify-content: center;
    width: 44px;
    height: 44px;
    margin-left: -14px;
    border: 0;
    background: none;
    color: var(--accent-text);
  }
  .tools {
    display: flex;
    margin-left: auto;
  }
  .page {
    padding: 8px var(--gutter) 24px;
  }
  .none {
    margin: 0;
    padding: 40px 0;
    text-align: center;
    color: var(--t3);
  }
</style>
