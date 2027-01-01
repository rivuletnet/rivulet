<script lang="ts">
  import { tr } from '../locale';

  import { WORDS } from '../words';
  import { speed, speedParts } from '../format';

  interface Props {
    direction: 'down' | 'up';
    /** Current rate, bytes per second. */
    current: number;
    /** The range's fastest second. */
    peak?: number;
    compact?: boolean;
  }
  let { direction, current, peak, compact = false }: Props = $props();

  // Each number in its own unit: `100 KB/s`, never `0.10 MB/s`.
  let now = $derived(speedParts(current));
</script>

<div class="stat" class:compact>
  <span class="label">
    <i class="swatch {direction}"></i>{direction === 'down' ? WORDS.download : WORDS.upload}
  </span>
  <span class="value num">{now.value}<span class="unit">{now.unit}</span></span>
  {#if peak !== undefined && !compact}
    <span class="ref num">{tr('峰值', 'Peak', 'Пик')} <b>{peak > 0 ? speed(peak) : '—'}</b></span>
  {/if}
</div>

<style>
  .stat {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }
  .label {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-12);
    line-height: 16px;
    color: var(--t3);
  }
  .swatch {
    width: 8px;
    height: 8px;
    border-radius: 2px;
  }
  .swatch.down {
    background: var(--down);
  }
  .swatch.up {
    background: var(--up);
  }
  .value {
    font-size: var(--fs-28);
    line-height: 34px;
    font-weight: 600;
    letter-spacing: -0.4px;
    white-space: nowrap;
  }
  .unit {
    margin-left: 4px;
    font-size: var(--fs-14);
    font-weight: 500;
    letter-spacing: 0;
    color: var(--t3);
  }
  .ref {
    font-size: var(--fs-12);
    line-height: 16px;
    color: var(--t4);
    white-space: nowrap;
  }
  .ref b {
    font-weight: 400;
    color: var(--t2);
  }
</style>
