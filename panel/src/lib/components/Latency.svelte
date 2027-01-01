<script lang="ts">
  import { tr } from '../locale';

  import type { LatencyResult } from '../api/schema.gen';
  import { latencyText, latencyTitle, latencyTone } from '../nodes';
  import Dot from './Dot.svelte';

  interface Props {
    result: LatencyResult | undefined;
    testing?: boolean;
    now: number;
    /** Retest on click; without it the value is plain text. */
    ontest?: () => void;
    disabled?: boolean;
    /** Name of the outbound, for the button's label. */
    tag?: string;
    /** In running text: no fixed width, aligned to the start. */
    inline?: boolean;
  }
  let { result, testing = false, now, ontest, disabled = false, tag = '', inline = false }: Props = $props();

  let title = $derived(
    testing ? tr('正在测速', 'Testing latency', 'Проверка задержки') : latencyTitle(result, now),
  );
  let failed = $derived(!!result?.error);
</script>

{#snippet value()}
  {#if testing}
    <span class="pulse" aria-hidden="true"></span><span class="muted">
      {tr('测量中', 'Measuring', 'Измерение')}
    </span>
  {:else}
    <Dot tone={latencyTone(result)} />
    <span class:muted={!result} class:failed>{latencyText(result)}</span>
  {/if}
{/snippet}

{#if ontest}
  <button
    type="button"
    class="latency num"
    {title}
    aria-label={tr(
      '$1：$2，点按重新测速',
      '$1: $2. Tap to retest',
      '$1: $2. Нажмите для повторного замера',
      tag,
      testing ? tr('正在测速', 'Testing latency', 'Проверка задержки') : latencyText(result),
    )}
    disabled={disabled || testing}
    onclick={(e) => {
      e.stopPropagation();
      ontest();
    }}
  >
    {@render value()}
  </button>
{:else}
  <span class="latency num" class:inline {title}>{@render value()}</span>
{/if}

<style>
  /* A fixed width so the column does not move while values change. */
  .latency {
    display: inline-flex;
    align-items: center;
    justify-content: flex-end;
    gap: 6px;
    min-width: 72px;
    height: var(--h-small);
    padding: 0 6px;
    border: 0;
    border-radius: var(--r-small);
    background: transparent;
    color: var(--t2);
    font-size: var(--fs-12);
    white-space: nowrap;
  }
  .latency.inline {
    min-width: 0;
    height: auto;
    padding: 0;
    justify-content: flex-start;
  }
  button.latency:hover:not(:disabled) {
    background: var(--panel-raised2);
  }
  button.latency:disabled {
    cursor: default;
  }
  .muted {
    color: var(--t4);
  }
  .failed {
    color: var(--danger);
  }
  .pulse {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--t4);
    animation: pulse 1.2s ease-in-out infinite;
  }
  @keyframes pulse {
    0%,
    100% {
      opacity: 0.25;
    }
    50% {
      opacity: 1;
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .pulse {
      animation: none;
      opacity: 0.6;
    }
  }
</style>
