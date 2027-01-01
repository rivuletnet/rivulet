<script lang="ts">
  import { tr } from './lib/locale';

  import { onMount } from 'svelte';
  import { currentSession, logout, socketUrl, type Session } from './lib/api/auth';
  import { createKernel } from './lib/api/kernel';
  import { EVENT_KINDS } from './lib/api/schema.gen';
  import CommandPalette from './lib/components/CommandPalette.svelte';
  import Sidebar from './lib/components/Sidebar.svelte';
  import TabBar from './lib/components/TabBar.svelte';
  import Toasts from './lib/components/Toasts.svelte';
  import Rules from './lib/pages/Rules.svelte';
  import Config from './lib/pages/Config.svelte';
  import ConfigEdit from './lib/pages/ConfigEdit.svelte';
  import Insight from './lib/pages/Insight.svelte';
  import Login from './lib/pages/Login.svelte';
  import Logs from './lib/pages/Logs.svelte';
  import Nodes from './lib/pages/Nodes.svelte';
  import Overview from './lib/pages/Overview.svelte';
  import Tailscale from './lib/pages/Tailscale.svelte';
  import Device from './lib/pages/Device.svelte';
  import { AppState } from './lib/stores/app.svelte';
  import { provideApp } from './lib/stores/context';
  import { PAGE_LABELS, router } from './lib/stores/router.svelte';
  import { ui } from './lib/stores/ui.svelte';

  // One state object for the lifetime of the page; a new sign-in restarts it.
  // Every kind, with `traffic` and every kept `log` entry named explicitly: the daemon
  // only sends those two to subscribers that ask for them.
  // Subscribe to capture changes when the capture controls are connected.
  const kinds = EVENT_KINDS.filter((k) => k !== 'capture_changed' && !k.startsWith('log_'));
  const app = new AppState(
    createKernel({
      url: socketUrl(),
      kinds,
      stillAuthorized: async () => (await currentSession().catch(() => ({}) as Session)) !== null,
    }),
  );
  provideApp(app);

  let phase = $state<'checking' | 'login' | 'app'>('checking');
  let notice = $state('');

  function enter(session: Session) {
    phase = 'app';
    app.start(session);
  }

  onMount(() => {
    currentSession().then(
      (s) => (s ? enter(s) : (phase = 'login')),
      () => {
        notice = tr(
          '连不上内核，确认它在运行后再登录',
          'Cannot reach the core. Check that it’s running before signing in.',
          'Нет связи с ядром. Перед входом убедитесь, что оно запущено.',
        );
        phase = 'login';
      },
    );
    return () => app.stop();
  });

  $effect(() => {
    if (app.status === 'unauthorized') {
      app.stop();
      notice = tr('登录已失效，请重新登录', 'Session expired. Sign in again.', 'Сеанс истёк. Войдите снова.');
      phase = 'login';
    }
  });

  async function signOut() {
    if (router.guard?.(signOut)) return;
    app.stop();
    await logout();
    // Start from a clean state rather than clearing every field by hand.
    window.location.reload();
  }

  $effect(() => {
    document.title = phase === 'app' ? `${PAGE_LABELS[router.page]} · Rivulet` : 'Rivulet';
  });
</script>

{#if phase === 'login'}
  <Login onlogin={enter} {notice} />
{:else if phase === 'app'}
  <div class="shell" class:phone={ui.phone}>
    {#if !ui.phone}<Sidebar onlogout={signOut} />{/if}
    <main class="content" class:wide={router.page === 'insight'}>
      {#if app.outdated}
        <button class="outdated" type="button" onclick={() => window.location.reload()}>
          {tr(
            '内核已更新，点此刷新页面',
            'The core was updated. Refresh this page',
            'Ядро обновлено. Обновить страницу',
          )}
        </button>
      {/if}
      {#if router.page === 'overview'}
        <Overview />
      {:else if router.page === 'nodes'}
        <Nodes />
      {:else if router.page === 'tailscale'}
        <Tailscale />
      {:else if router.page === 'insight'}
        <Insight />
      {:else if router.page === 'rules'}
        <Rules />
      {:else if router.page === 'device'}
        <Device />
      {:else if router.page === 'config' && (router.param === 'edit' || router.param === 'form')}
        <ConfigEdit />
      {:else if router.page === 'config'}
        <Config />
      {:else}
        <Logs />
      {/if}
    </main>
    {#if ui.phone}<TabBar />{/if}
  </div>
  <CommandPalette />
  <Toasts />
{/if}

<style>
  .shell {
    display: flex;
    min-height: 100vh;
    min-height: 100dvh;
  }
  .content {
    flex: 1;
    min-width: 0;
    padding: 20px var(--gutter) 32px;
    max-width: 1280px;
  }
  .outdated {
    display: block;
    width: 100%;
    margin: 0 0 16px;
    padding: 10px 14px;
    border-radius: var(--r-control);
    border: 0;
    background: var(--accent-tint);
    color: var(--accent-text);
    font: inherit;
    font-size: var(--fs-13);
    text-align: left;
    cursor: pointer;
  }
  .wide .outdated {
    width: auto;
    margin: 12px var(--gutter) 0;
  }
  .content.wide {
    max-width: none;
    padding: 0;
  }
  .phone .content {
    padding: calc(12px + env(safe-area-inset-top)) var(--gutter) calc(96px + env(safe-area-inset-bottom));
  }
  .phone .content.wide {
    padding: calc(12px + env(safe-area-inset-top)) 0 calc(84px + env(safe-area-inset-bottom));
  }
</style>
