<script lang="ts">
  import { tr } from '../../locale';

  // An app's day by the hour.
  import type { InsightAppPoint } from '../../api/schema.gen';
  import { timeOfDay } from '../../format';
  import Flow from './Flow.svelte';

  interface Props {
    hours: readonly InsightAppPoint[];
    height?: number;
  }
  let { hours, height = 92 }: Props = $props();
  let hover = $state<number | null>(null);
  let most = $derived(Math.max(1, ...hours.map((h) => h.counts.downloaded_bytes + h.counts.uploaded_bytes)));
  let read = $derived(hover === null ? undefined : hours[hover]);
  const clock = (t: number) => timeOfDay(t).slice(0, 5);

  function point(e: PointerEvent & { currentTarget: HTMLElement }) {
    const box = e.currentTarget.getBoundingClientRect();
    hover = Math.min(
      hours.length - 1,
      Math.max(0, Math.floor(((e.clientX - box.left) / box.width) * hours.length)),
    );
  }
</script>

<h3>
  {tr('24 小时流量', 'Traffic over 24 hours', 'Трафик за 24 часа')}
  {#if read}
    <span class="num">{clock(read.start_ms)}</span>
    <Flow value={read.counts.downloaded_bytes} />
    <Flow up value={read.counts.uploaded_bytes} />
  {/if}
</h3>
{#if hours.length}
  <div
    class="bars"
    style:height="{height}px"
    role="presentation"
    onpointermove={point}
    onpointerdown={point}
    onpointerleave={() => (hover = null)}
  >
    {#each hours as h, i (h.start_ms)}
      <span class:quiet={hover !== null && hover !== i}>
        <i class="up" style:height="{(h.counts.uploaded_bytes / most) * 100}%"></i>
        <i
          class="down"
          style:height="max({h.counts.downloaded_bytes ? 2 : 1}px, {(h.counts.downloaded_bytes / most) *
            100}%)"
        ></i>
      </span>
    {/each}
  </div>
  <div class="when num">
    <span>{clock(hours[0]?.start_ms ?? 0)}</span><span>{tr('现在', 'Now', 'Сейчас')}</span>
  </div>
{/if}

<style>
  h3 {
    display: flex;
    gap: 10px;
    white-space: nowrap;
    overflow: hidden;
  }
  h3 :global(span) {
    font-weight: 400;
  }
  .bars {
    display: flex;
    touch-action: pan-y;
  }
  .bars > span {
    flex: 1;
    display: flex;
    flex-direction: column;
    justify-content: flex-end;
    align-items: center;
    gap: 1px;
    min-width: 0;
    opacity: 0.9;
  }
  .bars > .quiet {
    opacity: 0.45;
  }
  i {
    width: min(14px, calc(100% - 2px));
    border-radius: 2px;
  }
  .down {
    background: var(--down-bar);
  }
  .up {
    background: var(--up-bar);
  }
  .when {
    display: flex;
    justify-content: space-between;
    margin-top: 4px;
    font-size: var(--fs-11);
    line-height: 14px;
    color: var(--t3);
  }
</style>
