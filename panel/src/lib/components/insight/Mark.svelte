<script lang="ts" module>
  export type MarkShape = 'failing' | 'slow' | 'refused' | 'switched' | 'portal' | 'note';

  import type { InsightProblem } from '../../api/schema.gen';
  import { toneOf } from '../../insight/problems';

  export function shapeOf(p: InsightProblem): MarkShape {
    if (p.kind === 'failing') return 'failing';
    if (p.kind === 'switched') return 'switched';
    if (p.kind === 'captive_portal') return 'portal';
    return toneOf(p) === 'note' ? 'note' : 'slow';
  }
</script>

<script lang="ts">
  // A small sign for something wrong, or worth knowing.
  import Icon from '../Icon.svelte';

  interface Props {
    shape: MarkShape;
    size?: number;
    label?: string;
    /** Of no weight of its own, such as a switch that went well. */
    quiet?: boolean;
  }
  let { shape, size = 13, label, quiet = shape === 'note' || shape === 'switched' }: Props = $props();
</script>

<span class="mark {shape}" class:quiet title={label} role={label ? 'img' : undefined} aria-label={label}>
  {#if shape === 'failing' || shape === 'refused' || shape === 'slow'}
    <svg width={size} height={size} viewBox="0 0 16 16" aria-hidden="true">
      {#if shape === 'slow'}
        <path
          d="M8 2.6 14.2 13.4H1.8z"
          fill="currentColor"
          stroke="currentColor"
          stroke-width="2"
          stroke-linejoin="round"
        />
        <path class="ink" d="M8 6v3.6M8 12h.01" />
      {:else}
        <circle cx="8" cy="8" r="7" fill="currentColor" />
        <path class="ink" d={shape === 'failing' ? 'M5.6 5.6l4.8 4.8M10.4 5.6l-4.8 4.8' : 'M4.8 8h6.4'} />
      {/if}
    </svg>
  {:else}
    <Icon
      name={shape === 'switched' ? 'swap' : shape === 'portal' ? 'logout' : 'ban'}
      size={Math.round(size * 1.25)}
    />
  {/if}
</span>

<style>
  .mark {
    display: inline-flex;
    flex: none;
    color: var(--reject);
  }
  .failing {
    color: var(--danger);
  }
  .quiet {
    color: var(--t3);
  }
  .ink {
    fill: none;
    stroke: var(--on-accent);
    stroke-width: 1.6;
    stroke-linecap: round;
  }
</style>
