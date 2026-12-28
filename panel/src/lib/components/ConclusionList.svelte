<script lang="ts">
  // The conclusions that hold on an object, at the top of its details: what each says, since
  // when, what it depends on, how much it rests on and the kernel's buttons.
  import type { Conclusion } from '../api/schema.gen';
  import { buttonText, line, metaText } from '../conclusions';
  import { runButton } from '../conclusion-actions';
  import { useApp } from '../stores/context';
  import Button from './Button.svelte';
  import Dot from './Dot.svelte';
  import DotLine from './DotLine.svelte';

  interface Props {
    items: Conclusion[];
  }
  let { items }: Props = $props();
  const app = useApp();
</script>

{#if items.length}
  <ul class="conclusions">
    {#each items as c (c.key)}
      <li class:handled={c.level === 'handled'}>
        {#if c.level === 'handled'}<span class="mark" aria-hidden="true">↳</span>{:else}<Dot
            tone="reject"
          />{/if}
        <span class="body">
          <span class="what"><DotLine text={line(c, app.names)} /></span>
          <span class="meta num">
            <DotLine text={metaText(c)} />
          </span>
        </span>
        {#if c.buttons?.length}
          <span class="buttons">
            {#each c.buttons as b (b)}
              <Button size="sm" onclick={() => void runButton(app, c, b)}>{buttonText(b)}</Button>
            {/each}
          </span>
        {/if}
      </li>
    {/each}
  </ul>
{/if}

<style>
  .conclusions {
    margin: 0;
    padding: 0 16px 10px;
    list-style: none;
  }
  li {
    display: grid;
    grid-template-columns: 12px minmax(0, 1fr) auto;
    column-gap: 8px;
    align-items: start;
    padding: 6px 0;
  }
  li > :global(.dot),
  .mark {
    justify-self: center;
    margin-top: 6px;
  }
  .mark {
    margin-top: 0;
    color: var(--t4);
    font-size: var(--fs-13);
    line-height: 18px;
  }
  .body {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
  .what {
    font-size: var(--fs-13);
    line-height: 18px;
    color: var(--reject);
  }
  .handled .what {
    color: var(--t2);
  }
  .meta {
    font-size: var(--fs-12);
    line-height: 16px;
    color: var(--t4);
  }
  .buttons {
    display: flex;
    gap: 6px;
  }
</style>
