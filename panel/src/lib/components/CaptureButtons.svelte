<script lang="ts">
  import { tr } from '../locale';

  import { WORDS } from '../words';
  // The device capture switches as two buttons that light up on their own, like the macOS
  // App's top bar: the system proxy and TUN. A dot marks the one the system disagrees
  // with; hovering it tells why.
  import { captureLook, type CaptureWay } from '../capture';
  import { useApp } from '../stores/context';
  import Dot from './Dot.svelte';

  interface Props {
    size?: 'md' | 'lg';
  }
  let { size = 'md' }: Props = $props();

  const app = useApp();
  const WAYS: { way: CaptureWay; label: string }[] = [
    { way: 'system_proxy', label: WORDS.systemProxy },
    { way: 'tun', label: 'TUN' },
  ];

  let look = $derived(app.capture ? captureLook(app.capture, app.captureExternal) : null);
  /** A button shows what was asked for, or what is being asked for right now. */
  const on = (way: CaptureWay) => app.capturePending.get(way) ?? look?.[way].on ?? false;

  function toggle(way: CaptureWay) {
    const next = !on(way);
    void app.run(
      () => app.setCapture(way, next),
      next
        ? tr('打开接管失败', 'Could not enable traffic capture', 'Не удалось включить перехват')
        : tr('关闭接管失败', 'Could not disable traffic capture', 'Не удалось отключить перехват'),
    );
  }
</script>

{#if look}
  <div class="caps {size}" role="group" aria-label={tr('接管', 'Traffic capture', 'Перехват трафика')}>
    {#each WAYS as w (w.way)}
      {@const drift = look.mismatched === w.way ? look.tag : null}
      <button
        type="button"
        class:on={on(w.way)}
        aria-pressed={on(w.way)}
        disabled={!app.can('capture.set') || look.locked || app.capturePending.has(w.way)}
        title={drift ? [drift, look.help].filter(Boolean).join('\n') : undefined}
        onclick={() => toggle(w.way)}
      >
        {w.label}
        {#if drift}<Dot tone="overlay" label={drift} />{/if}
      </button>
    {/each}
  </div>
{/if}

<style>
  .caps {
    display: inline-flex;
    flex: none;
    gap: 6px;
  }
  button {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    height: 30px;
    padding: 0 12px;
    border-radius: var(--r-control);
    border: 1px solid var(--line);
    background: var(--panel-raised);
    color: var(--t3);
    font-size: var(--fs-12);
    white-space: nowrap;
  }
  button:hover:not(:disabled) {
    color: var(--t1);
    border-color: var(--panel-line-hover);
  }
  button.on {
    background: var(--accent-tint);
    border-color: var(--accent-border);
    color: var(--accent-text);
    font-weight: 500;
  }
  button.on:hover:not(:disabled) {
    color: var(--accent-text);
    border-color: var(--accent-border);
  }
  button:disabled {
    opacity: 0.6;
  }
  .lg button {
    height: 36px;
    padding: 0 14px;
    font-size: var(--fs-13);
    border-radius: 9px;
  }
</style>
