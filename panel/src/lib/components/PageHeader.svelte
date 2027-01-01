<script lang="ts">
  import type { Snippet } from 'svelte';
  import StatusLine from './StatusLine.svelte';

  interface Props {
    title: string;
    /** Small text beside the title, such as the file name and version. */
    meta?: string;
    /** Items beside the title on desktop, above it on phones. */
    badges?: Snippet;
    actions?: Snippet;
  }
  let { title, meta, badges, actions }: Props = $props();
</script>

<header class="header">
  <div class="top">
    <StatusLine />
    {#if badges}{@render badges()}{/if}
  </div>
  <div class="main">
    <h1>{title}</h1>
    {#if meta}<span class="meta num">{meta}</span>{/if}
    <span class="badges">
      {#if badges}{@render badges()}{/if}
    </span>
    {#if actions}<div class="actions">{@render actions()}</div>{/if}
  </div>
</header>

<style>
  .header {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .top {
    display: none;
  }
  .main {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 12px;
    min-height: 32px;
  }
  h1 {
    margin: 0;
    font-size: var(--fs-20);
    line-height: 28px;
    font-weight: 600;
  }
  .meta {
    font-size: var(--fs-12);
    color: var(--t4);
  }
  .badges {
    display: contents;
  }
  .actions {
    margin-left: auto;
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }
  @media (max-width: 760px) {
    .top {
      display: flex;
      flex-wrap: wrap;
      align-items: center;
      justify-content: space-between;
      gap: 8px;
      min-height: 24px;
      padding: 0 4px;
    }
    .badges {
      display: none;
    }
    .main {
      padding: 0 4px;
      gap: 8px;
    }
    h1 {
      font-size: var(--fs-32);
      line-height: 40px;
      font-weight: 700;
    }
    .meta {
      flex-basis: 100%;
      order: 3;
      margin-top: -4px;
    }
    .actions {
      flex-basis: 100%;
      order: 4;
      margin-left: 0;
    }
  }
</style>
