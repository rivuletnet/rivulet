<script lang="ts">
  import { tr } from '../../locale';

  // The problems, those that hold now first and the others under their day.
  import type { InsightProblem } from '../../api/schema.gen';
  import { byDay } from '../../insight/problems';
  import { useApp } from '../../stores/context';
  import ProblemRow from './ProblemRow.svelte';

  interface Props {
    phone?: boolean;
    onpick: (p: InsightProblem) => void;
  }
  let { phone = false, onpick }: Props = $props();
  const app = useApp();
  const { insight } = app;
  const { discovery } = insight;
  let days = $derived(byDay(discovery.found, app.now && insight.now()));
</script>

{#if days.length === 0}
  {#if discovery.loaded}
    <p class="none">
      {discovery.search.trim()
        ? tr('没有匹配的问题', 'No matching problems', 'Подходящих проблем нет')
        : tr('没有问题', 'No problems', 'Нет проблем')}
    </p>
  {/if}
{:else}
  {#each days as d (d.title)}
    <section class:phone>
      <h3>{d.title}</h3>
      <ul>
        {#each d.problems as p (p.id)}
          <li>
            <ProblemRow
              problem={p}
              {phone}
              selected={!phone && discovery.selection === p.id}
              onclick={() => onpick(p)}
            />
          </li>
        {/each}
      </ul>
    </section>
  {/each}
{/if}

<style>
  h3 {
    margin: 12px 0 3px;
    padding-left: 9px;
    font-size: 11.5px;
    line-height: 16px;
    font-weight: 500;
    color: var(--t3);
  }
  ul {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .none {
    margin: 0;
    padding: 24px 9px;
    font-size: var(--fs-13);
    text-align: center;
    color: var(--t3);
  }
  .phone h3 {
    margin: 22px 0 2px;
    padding: 0;
    font-size: var(--fs-13);
  }
  .phone li + li {
    border-top: 1px solid var(--line);
  }
</style>
