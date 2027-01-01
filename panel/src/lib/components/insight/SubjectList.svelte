<script lang="ts">
  import { tr } from '../../locale';

  // The apps, sites or outbounds of the connections listed. Each narrows the table, and one
  // of each kind can hold at once.
  import type { Group } from '../../insight/pool';
  import { title } from '../../insight/problems';
  import { pointId } from '../../insight/rows';
  import { useApp } from '../../stores/context';
  import type { LinksState } from '../../stores/insight.svelte';
  import { AXES } from './axes';
  import Condition from './Condition.svelte';
  import Icon from '../Icon.svelte';
  import SubjectIcon from './SubjectIcon.svelte';
  import Segmented from '../Segmented.svelte';

  interface Props {
    links: LinksState;
  }
  let { links }: Props = $props();
  const app = useApp();
  const { names } = app.insight;

  /** The order when the pointer came over the list, so that nothing moves under it. */
  let kept = $state.raw<readonly string[] | null>(null);
  let groups = $derived(links.pool.groups);
  let rows = $derived.by((): readonly Group[] => {
    // What is chosen stays listed when nothing of it is left.
    const missing = links.filters
      .filter((f) => f.axis === links.axis && !groups.some((g) => g.point.key === f.key))
      .map((point) => ({ point, count: 0, troubled: { hosts: [], fails: false }, trouble: null }));
    const all = [...missing, ...groups];
    if (!kept) return all;
    const place = new Map(kept.map((id, i) => [id, i]));
    const at = (g: Group) => place.get(pointId(g.point)) ?? Infinity;
    return all.toSorted((a, b) => (at(a) === at(b) ? 0 : at(a) - at(b)));
  });
  let chosen = $derived(links.chosenOn(links.axis)?.key);
</script>

<div class="axes">
  <Segmented
    label={tr('按对象查看', 'View by subject', 'Группировка')}
    size="sm"
    full
    options={AXES}
    bind:value={links.axis}
    onchange={() => (kept = null)}
  />
</div>
<div
  class="rows"
  role="group"
  aria-label={AXES.find((a) => a.value === links.axis)?.label}
  onpointerenter={(e) => e.pointerType === 'mouse' && (kept = rows.map((g) => pointId(g.point)))}
  onpointerleave={() => (kept = null)}
>
  <button
    type="button"
    class:selected={chosen === undefined}
    aria-pressed={chosen === undefined}
    onclick={() => links.remove(links.axis)}
  >
    <span class="all"><Icon name="connections" /></span>
    <span class="ellipsis">{tr('全部', 'All', 'Все')}</span>
    <span class="count num">{groups.reduce((n, g) => n + g.count, 0)}</span>
  </button>
  {#each rows as g (pointId(g.point))}
    <button
      type="button"
      class:selected={chosen === g.point.key}
      aria-pressed={chosen === g.point.key}
      title={g.point.title}
      onclick={() => links.toggle(g.point)}
    >
      <SubjectIcon point={g.point} />
      <span class="ellipsis">{g.point.title}</span>
      <Condition
        axis={g.point.axis}
        troubled={links.show === 'failed' ? undefined : g.troubled}
        condition={g.trouble?.condition}
        label={g.trouble ? title(g.trouble.problem, names) : undefined}
      />
      <span class="count num">{g.count}</span>
    </button>
  {/each}
</div>

<style>
  .axes {
    padding: 11px 10px 9px;
  }
  .rows {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    padding: 0 10px 14px;
  }
  button {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    height: 30px;
    margin-bottom: 1px;
    padding: 0 9px;
    border: 0;
    border-radius: var(--r-control);
    background: none;
    color: var(--t1);
    font-size: var(--fs-13);
    text-align: left;
  }
  button:hover {
    background: var(--fill);
  }
  .selected,
  .selected:hover {
    background: var(--panel-selected);
    color: var(--accent-text);
  }
  .all {
    display: flex;
    justify-content: center;
    width: 20px;
    color: var(--t2);
  }
  .count {
    flex: none;
    min-width: 18px;
    font-size: 11.5px;
    text-align: right;
    color: var(--t3);
  }
  button > :global(.ellipsis) {
    flex: 1;
  }
  :global(html:lang(ru)) .axes :global(.seg button) {
    padding-inline: 5px;
  }
</style>
