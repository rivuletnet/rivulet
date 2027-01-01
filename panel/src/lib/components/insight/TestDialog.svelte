<script lang="ts">
  import { tr } from '../../locale';

  // Whether a destination works now, and what took the time (`diagnose.run`).
  import { ms } from '../../format';
  import { steps, verdict } from '../../insight/diagnosis';
  import { useApp } from '../../stores/context';
  import Button from '../Button.svelte';
  import Dialog from '../Dialog.svelte';
  import Icon from '../Icon.svelte';
  import Mark from './Mark.svelte';
  import WayTimes from './WayTimes.svelte';

  const app = useApp();
  const { insight } = app;
  let test = $derived(insight.testing);
  let found = $derived(test?.result ? verdict(test.result) : null);
  let rows = $derived(test?.result ? steps(test.result, (o) => app.outbound(o)) : []);
</script>

{#if test}
  <Dialog title={test.target} onclose={() => (insight.testing = null)}>
    {#if test.error}
      <p class="error">{test.error}</p>
    {:else if !found}
      <p class="c3" role="status">{tr('测试中', 'Testing', 'Проверка')}</p>
    {:else}
      <p class="found {found.state}" role="status">
        <span class="mark {found.state}">
          {#if found.state === 'ok'}<Icon name="check" />{:else}<Mark shape="failing" />{/if}
        </span>{found.text}
      </p>
      {#if found.way}
        <p class="exit">
          <span class="c3">{tr('出口', 'Outbounds', 'Выходы')}</span>{app.outbound(found.way.outbound)}
        </p>
        {#if (found.way.segments?.length ?? 0) > 1}<WayTimes way={found.way} />{/if}
      {/if}
      <details open={found.state === 'failed'}>
        <summary>{tr('明细', 'Details', 'Подробности')}</summary>
        <ul class="num">
          {#each rows as r (r.name)}
            <li>
              <span class="mark {r.state}">
                {#if r.state === 'ok'}<Icon name="check" />
                {:else if r.state === 'skipped'}<Icon name="minus" />
                {:else}<Mark shape={r.state === 'failed' ? 'failing' : 'slow'} />{/if}
              </span>
              <span class="c3">{r.name}</span>
              <span class="value" class:bad={r.state === 'failed'} class:c3={r.state === 'skipped'}>
                {r.value}
              </span>
              <span class="c3">{r.state === 'skipped' ? '' : ms(r.ms)}</span>
            </li>
          {/each}
        </ul>
      </details>
    {/if}
    {#snippet actions()}
      <Button
        disabled={!test?.result && !test?.error}
        onclick={() => test && void insight.examine(test.target)}
      >
        {tr('再测一次', 'Test again', 'Повторить')}
      </Button>
    {/snippet}
  </Dialog>
{/if}

<style>
  p {
    margin: 0;
    min-height: 60px;
  }
  .error,
  .bad {
    color: var(--danger-text);
  }
  .c3 {
    color: var(--t3);
  }
  .found {
    display: flex;
    align-items: baseline;
    gap: 8px;
    min-height: 0;
    font-size: 15px;
    line-height: 22px;
    font-weight: 600;
  }
  .exit {
    display: flex;
    gap: 10px;
    min-height: 0;
    margin: 6px 0 14px;
    font-size: var(--fs-13);
  }
  details {
    margin-top: 16px;
    border-top: 1px solid var(--line);
  }
  summary {
    padding: 9px 0;
    font-size: var(--fs-13);
    color: var(--t3);
    cursor: pointer;
  }
  ul {
    margin: 0;
    padding: 0;
    list-style: none;
    font-size: var(--fs-13);
  }
  li {
    display: grid;
    grid-template-columns: 18px 34px minmax(0, 1fr) auto;
    align-items: baseline;
    gap: 10px;
    padding: 7px 0;
    line-height: 18px;
  }
  li + li {
    border-top: 1px solid var(--line);
  }
  .mark {
    display: flex;
    justify-content: center;
    align-self: center;
    color: var(--ok);
  }
  .skipped {
    color: var(--t4);
  }
  .value {
    overflow-wrap: anywhere;
  }
</style>
