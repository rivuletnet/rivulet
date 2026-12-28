<script lang="ts">
  import type { InsightProblem } from '../../api/schema.gen';
  import { title, when, whenFull } from '../../insight/problems';
  import { useApp } from '../../stores/context';
  import Icon from '../Icon.svelte';
  import Mark, { shapeOf } from './Mark.svelte';

  interface Props {
    problem: InsightProblem;
    selected?: boolean;
    /** With its day, where no day stands above. */
    full?: boolean;
    phone?: boolean;
    onclick: () => void;
  }
  let { problem, selected = false, full = false, phone = false, onclick }: Props = $props();
  const app = useApp();
  const { insight } = app;
  // The words change by the minute at most.
  let now = $derived(app.now && insight.now());
  let words = $derived(title(problem, insight.names));
</script>

<button
  type="button"
  class="row"
  class:selected
  class:phone
  aria-current={selected || undefined}
  title={words}
  {onclick}
>
  <span class="mark"><Mark shape={shapeOf(problem)} size={phone ? 16 : 13} /></span>
  <span class="text">
    <span class="title ellipsis">{words}</span>
    <span class="when num ellipsis">{full ? whenFull(problem, now) : when(problem, now)}</span>
  </span>
  {#if phone}<Icon name="chevron-right" size={16} />{/if}
</button>

<style>
  .row {
    display: flex;
    align-items: center;
    gap: 9px;
    width: 100%;
    height: 42px;
    padding: 0 9px;
    border: 0;
    border-radius: var(--r-control);
    background: none;
    color: var(--t1);
    text-align: left;
  }
  .row:hover {
    background: var(--fill);
  }
  .mark {
    display: flex;
    flex: none;
    justify-content: center;
    width: 18px;
  }
  .text {
    display: flex;
    flex: 1;
    flex-direction: column;
    min-width: 0;
  }
  .title {
    font-size: var(--fs-13);
    line-height: 18px;
  }
  .when {
    font-size: 11.5px;
    line-height: 15px;
    color: var(--t3);
  }
  .selected,
  .selected:hover {
    background: var(--panel-selected);
  }
  .selected .title {
    color: var(--accent-text);
  }
  .phone {
    height: 60px;
    padding: 0;
    gap: 12px;
    border-radius: 0;
  }
  .phone:hover {
    background: none;
  }
  .phone .mark {
    width: 24px;
  }
  .phone .title {
    font-size: 15px;
    line-height: 20px;
  }
  .phone .when {
    font-size: var(--fs-13);
    line-height: 18px;
  }
  .phone > :global(svg) {
    color: var(--t4);
  }
</style>
