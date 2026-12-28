<script lang="ts">
  import type { Snippet } from 'svelte';

  interface Props {
    title?: string;
    label?: string;
    highlight?: boolean;
    /** No inner padding: the content draws its own rows edge to edge. */
    flush?: boolean;
    header?: Snippet;
    children: Snippet;
  }
  let { title, label, highlight = false, flush = false, header, children }: Props = $props();
</script>

<section class="card" class:highlight class:flush aria-label={label ?? title}>
  {#if title || header}
    <div class="head">
      {#if title}<h2>{title}</h2>{/if}
      {#if header}{@render header()}{/if}
    </div>
  {/if}
  {@render children()}
</section>

<style>
  .card {
    min-width: 0;
    border-radius: var(--r-card);
    background: var(--panel-card);
    border: 1px solid var(--line);
    padding: 0 16px;
  }
  .flush {
    padding: 0;
    overflow: hidden;
  }
  .highlight {
    border-color: var(--accent-border);
  }
  .head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0 8px;
    min-height: 40px;
  }
  .flush .head {
    padding: 0 16px;
  }
  h2 {
    margin: 0;
    flex: 1;
    min-width: 0;
    font-size: var(--fs-12);
    line-height: 16px;
    font-weight: 400;
    color: var(--t3);
  }
</style>
