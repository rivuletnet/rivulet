<script lang="ts" module>
  import { tr } from '../../locale';

  import type { InsightBar, InsightProblem } from '../../api/schema.gen';
  import { timeOfDay } from '../../format';
  import { dayOf } from '../../insight/problems';

  /** `昨天 21:49–22:19`. */
  export function barSpan(bar: InsightBar, now: number): string {
    const clock = (t: number) => timeOfDay(t).slice(0, 5);
    const day = dayOf(bar.start_ms, now);
    return `${day === tr('今天', 'Today', 'Сегодня') ? '' : `${day} `}${clock(bar.start_ms)}–${clock(bar.start_ms + bar.duration_ms)}`;
  }

  /** The problems that were there during a bar. */
  export const during = (problems: readonly InsightProblem[], bar: InsightBar): InsightProblem[] =>
    problems.filter(
      (p) => p.started_ms < bar.start_ms + bar.duration_ms && (p.ended_ms ?? Infinity) >= bar.start_ms,
    );
</script>

<script lang="ts">
  // The outbounds a bar's bytes went through.
  import { useApp } from '../../stores/context';
  import { openPoint } from '../../stores/insight-nav';
  import Flow from './Flow.svelte';

  interface Props {
    bar: InsightBar;
    most?: number;
    phone?: boolean;
  }
  let { bar, most = Infinity, phone = false }: Props = $props();
  const app = useApp();
  let all = $derived(
    [...(bar.outbounds ?? [])].sort(
      (a, b) => b.downloaded_bytes + b.uploaded_bytes - a.downloaded_bytes - a.uploaded_bytes,
    ),
  );
  let shown = $derived(all.slice(0, most));
</script>

{#if all.length === 0}<p>{tr('没有流量', 'No traffic', 'Нет трафика')}</p>{/if}
<ul class:phone>
  {#each shown as o (o.outbound)}
    <li>
      <button
        type="button"
        title={app.outbound(o.outbound)}
        onclick={() => openPoint(app, { axis: 'exit', key: o.outbound, title: app.outbound(o.outbound) })}
      >
        <span class="ellipsis">{app.outbound(o.outbound)}</span>
        <Flow value={o.downloaded_bytes} tinted={phone} />
        <Flow up value={o.uploaded_bytes} tinted={phone} />
      </button>
    </li>
  {/each}
</ul>
{#if all.length > shown.length}<p class="num">
    {tr('其余 $1 个', 'Other ($1)', 'Остальные ($1)', all.length - shown.length)}
  </p>{/if}

<style>
  ul {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  p {
    margin: 0;
    padding: 4px 6px;
    color: var(--t3);
  }
  button {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 76px 76px;
    align-items: center;
    gap: 8px;
    width: 100%;
    height: 26px;
    padding: 0 6px;
    border: 0;
    border-radius: var(--r-small);
    background: none;
    font: inherit;
    text-align: left;
  }
  button :global(.flow) {
    text-align: right;
  }
  @media (hover: hover) {
    button:hover {
      background: var(--fill);
    }
  }
  .phone li + li {
    border-top: 1px solid var(--line);
  }
  .phone button {
    grid-template-columns: minmax(0, 1fr) auto auto;
    gap: 14px;
    height: 48px;
    padding: 0;
    border-radius: 0;
    font-size: 15px;
  }
  .phone :global(.flow) {
    font-size: var(--fs-13);
  }
</style>
