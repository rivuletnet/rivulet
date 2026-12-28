<script lang="ts">
  // A figure with its unit quieter than the number: `437 ms`, `16.1 GB`.
  import { msParts, sizeParts, speedParts } from '../../format';

  interface Props {
    /** Milliseconds, bytes, or bytes per second, by `of`. */
    value: number | null | undefined;
    of?: 'ms' | 'bytes' | 'rate';
    size?: number;
    weight?: number;
  }
  let { value, of = 'ms', size = 13, weight = 500 }: Props = $props();
  let parts = $derived(
    of === 'ms' || value == null ? msParts(value) : of === 'bytes' ? sizeParts(value) : speedParts(value),
  );
</script>

<span class="figure num" class:none={value == null} style:font-size="{size}px" style:font-weight={weight}>
  {parts.value}{#if parts.unit}<small style:font-size="{Math.max(10.5, size * 0.72)}px">
      {parts.unit}
    </small>{/if}
</span>

<style>
  .figure {
    display: inline-flex;
    align-items: baseline;
    flex: none;
    gap: 3px;
    line-height: 1.25;
    white-space: nowrap;
    color: var(--t1);
  }
  .none {
    color: var(--t4);
    font-weight: 400;
  }
  small {
    font-weight: 400;
    color: var(--t3);
  }
</style>
