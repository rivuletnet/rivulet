<script lang="ts">
  // How long something takes on a scale it shares with its neighbours, and a mark where it
  // usually ends.
  import type { InsightMeasure } from '../../api/schema.gen';
  import { usually } from '../../insight/problems';

  interface Props {
    time: Pick<InsightMeasure, 'now_ms' | 'usual_ms'>;
    scale: number;
    slow?: boolean;
  }
  let { time, scale, slow = false }: Props = $props();
  const part = (v: number) => `${Math.min(1, v / scale) * 100}%`;
</script>

<span class="meter" title={usually(time)} aria-hidden="true">
  {#if time.now_ms != null}
    <span class="now" class:slow style:width="max(4px, {part(time.now_ms)})"></span>
  {/if}
  {#if time.usual_ms != null}<span class="usual" style:left={part(time.usual_ms)}></span>{/if}
</span>

<style>
  .meter {
    position: relative;
    display: block;
    width: 100%;
    height: 5px;
    margin: 4px 0;
    border-radius: 2px;
    background: var(--fill);
  }
  .now {
    position: absolute;
    inset: 0 auto 0 0;
    border-radius: 2px;
    background: var(--leg-node);
  }
  .slow {
    background: var(--reject);
  }
  .usual {
    position: absolute;
    top: -3.5px;
    width: 2px;
    height: 12px;
    margin-left: -1px;
    border-radius: 1px;
    background: var(--t1);
  }
</style>
