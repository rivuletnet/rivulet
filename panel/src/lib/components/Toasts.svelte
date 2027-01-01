<script lang="ts">
  import { tr } from '../locale';

  import { useApp } from '../stores/context';
  import { router } from '../stores/router.svelte';
  import Icon from './Icon.svelte';

  const app = useApp();
</script>

<div class="toasts" aria-live="polite">
  {#each app.toasts as t (t.id)}
    <div class="toast {t.tone}" role={t.tone === 'danger' ? 'alert' : 'status'}>
      {#if t.tone === 'danger'}<Icon name="warning" />{:else}<Icon name="check" />{/if}
      <span>{t.text}</span>
      {#if t.undo && app.can('config.rollback') && (app.config?.generation ?? 0) <= t.undo.made}
        <button
          type="button"
          onclick={() => {
            if (!router.guard?.(() => void app.undo(t))) void app.undo(t);
          }}
        >
          {tr('撤销', 'Undo', 'Отменить')}
        </button>
      {/if}
    </div>
  {/each}
</div>

<style>
  .toasts {
    position: fixed;
    right: 20px;
    bottom: 20px;
    z-index: 60;
    display: flex;
    flex-direction: column;
    gap: 8px;
    max-width: min(420px, calc(100vw - 32px));
    pointer-events: none;
  }
  .toast {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    padding: 10px 12px;
    border-radius: 10px;
    background: var(--panel-raised2);
    border: 1px solid var(--panel-line-strong);
    box-shadow: var(--shadow-pop);
    font-size: var(--fs-13);
    line-height: 18px;
    pointer-events: auto;
  }
  button {
    background: none;
    color: var(--accent-text);
    font: inherit;
    cursor: pointer;
    padding: 0 4px;
    white-space: nowrap;
    border: 0;
  }
  .toast :global(svg) {
    margin-top: 1px;
    color: var(--ok);
  }
  .toast.danger :global(svg) {
    color: var(--danger);
  }
  @media (max-width: 760px) {
    .toasts {
      left: 16px;
      right: 16px;
      bottom: calc(76px + env(safe-area-inset-bottom));
    }
  }
</style>
