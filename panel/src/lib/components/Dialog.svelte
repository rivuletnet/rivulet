<script lang="ts">
  import { tr } from '../locale';

  // Something short to answer over the page: the browser's own dialog, which keeps the focus.
  import type { Snippet } from 'svelte';
  import Button from './Button.svelte';

  interface Props {
    title: string;
    locked?: boolean;
    onclose: () => void;
    children: Snippet;
    actions?: Snippet;
  }
  let { title, onclose, children, actions, locked = false }: Props = $props();
  let box: HTMLDialogElement | undefined = $state();
  $effect(() => {
    if (box && !box.open) box.showModal();
  });
</script>

<dialog
  bind:this={box}
  aria-label={title}
  {onclose}
  oncancel={(e) => {
    if (locked) e.preventDefault();
  }}
  onclick={(e) => !locked && e.target === box && box?.close()}
>
  <div class="inside">
    <header>
      <h2 class="ellipsis">{title}</h2>
      <Button
        size="sm"
        variant="ghost"
        icon="close"
        label={tr('关闭', 'Close', 'Закрыть')}
        disabled={locked}
        onclick={() => box?.close()}
      />
    </header>
    {@render children()}
    {#if actions}<footer>{@render actions()}</footer>{/if}
  </div>
</dialog>

<style>
  dialog {
    width: min(440px, calc(100vw - 32px));
    max-height: calc(100dvh - 48px);
    padding: 0;
    border: 1px solid var(--panel-line-strong);
    border-radius: var(--r-card);
    background: var(--panel-raised);
    color: var(--t1);
    box-shadow: var(--shadow-pop);
  }
  dialog::backdrop {
    background: var(--panel-scrim);
  }
  .inside {
    padding: 16px 18px 18px;
  }
  header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    margin-bottom: 12px;
  }
  h2 {
    margin: 0;
    font-size: var(--fs-14);
    line-height: 20px;
    font-weight: 600;
  }
  footer {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
    margin-top: 16px;
  }
  /* From the bottom of a phone, where the thumb is. */
  @media (max-width: 760px) {
    dialog {
      width: 100%;
      max-width: none;
      max-height: 82dvh;
      margin: auto 0 0;
      border-width: 1px 0 0;
      border-radius: 16px 16px 0 0;
    }
    .inside {
      padding-bottom: calc(20px + env(safe-area-inset-bottom));
    }
    h2 {
      font-size: var(--fs-17);
      line-height: 24px;
    }
  }
</style>
