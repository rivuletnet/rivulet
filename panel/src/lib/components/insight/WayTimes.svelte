<script lang="ts">
  import { tr } from '../../locale';

  // The parts of the way to a site, now above what they usually take.
  import type { InsightLeg, InsightSiteOutbound } from '../../api/schema.gen';
  import { ms, msParts } from '../../format';
  import { legName } from '../../insight/problems';
  import Figure from './Figure.svelte';

  interface Props {
    way: InsightSiteOutbound;
    slowIn?: InsightLeg | null;
  }
  let { way, slowIn = null }: Props = $props();

  const COLORS: Record<InsightLeg, string> = {
    router: 'var(--leg-local)',
    broadband: 'var(--leg-local)',
    node: 'var(--leg-node)',
    site: 'var(--leg-site)',
    processing: 'var(--t4)',
    dns: 'var(--leg-local)',
  };
  let parts = $derived(way.segments ?? []);
  const sum = (of: 'now_ms' | 'usual_ms') => parts.reduce((n, p) => n + (p[of] ?? 0), 0);
  let usual = $derived(sum('usual_ms'));
  let scale = $derived(Math.max(1, sum('now_ms'), usual));
  const color = (leg: InsightLeg) => (leg === slowIn ? 'var(--reject)' : COLORS[leg]);
</script>

<div class="times">
  <span class="name">{tr('现在', 'Now', 'Сейчас')}</span>
  <span class="bars">
    {#each parts as p (p.leg)}
      {#if p.now_ms}
        <span
          style:flex-basis="{(p.now_ms / scale) * 100}%"
          style:background={color(p.leg)}
          title="{legName(p.leg)} {ms(p.now_ms)}"
        ></span>
      {/if}
    {/each}
  </span>
  <span class="total"><Figure value={way.response.now_ms} weight={600} /></span>
  {#if usual > 0}
    <span class="name">{tr('平时', 'Usual', 'Обычно')}</span>
    <span class="bars usual">
      {#each parts as p (p.leg)}
        {#if p.usual_ms}
          <span
            style:flex-basis="{(p.usual_ms / scale) * 100}%"
            style:background={COLORS[p.leg]}
            title="{legName(p.leg)} {ms(p.usual_ms)}"
          ></span>
        {/if}
      {/each}
    </span>
    <span class="total"><Figure value={way.response.usual_ms} weight={400} /></span>
  {/if}
</div>
<ul>
  {#each parts as p (p.leg)}
    <li>
      <span class="dot" style:background={color(p.leg)}></span>{legName(p.leg)}
      <span class="num value">{msParts(p.now_ms).value}</span>
    </li>
  {/each}
</ul>

<style>
  .times {
    display: grid;
    grid-template-columns: auto minmax(0, 1fr) minmax(56px, auto);
    align-items: center;
    column-gap: 10px;
    row-gap: 7px;
  }
  .name {
    color: var(--t3);
  }
  .bars {
    display: flex;
    gap: 2px;
    height: 18px;
  }
  .bars > span {
    flex: 0 1 auto;
    min-width: 3px;
    border-radius: 3px;
  }
  .usual {
    height: 8px;
    opacity: 0.5;
  }
  .total {
    text-align: right;
  }
  ul {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 12px;
    margin: 10px 0 0;
    padding: 0;
    list-style: none;
    font-size: 11.5px;
    line-height: 16px;
    color: var(--t3);
  }
  li {
    white-space: nowrap;
  }
  .dot {
    display: inline-block;
    width: 6px;
    height: 6px;
    margin-right: 5px;
    border-radius: 50%;
    vertical-align: 1px;
  }
  .value {
    color: var(--t2);
  }
</style>
