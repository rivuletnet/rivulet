<script lang="ts">
  import { tr } from '../locale';

  import { useApp } from '../stores/context';
  import { PAGE_LABELS, PAGES, href, router } from '../stores/router.svelte';
  import { ui } from '../stores/ui.svelte';
  import Dot from './Dot.svelte';
  import Icon from './Icon.svelte';
  import { NAV_ICONS } from './nav';
  import { dotTone, summarize } from '../tailscale';
  import StatusLine from './StatusLine.svelte';

  interface Props {
    onlogout: () => void;
  }
  let { onlogout }: Props = $props();
  const app = useApp();
  let tailnet = $derived(summarize(app.tailscale));

  const LEVELS = {
    read_only: tr('只读', 'Read only', 'Только чтение'),
    test_traffic: tr('可测试', 'Can test', 'Тестирование'),
    modify_state: tr('可修改', 'Can modify', 'Изменение'),
    destructive: tr('完全控制', 'Full control', 'Полный доступ'),
  } as const;
</script>

<nav class="sidebar" aria-label={tr('主导航', 'Main navigation', 'Основная навигация')}>
  <div class="brand">
    <Icon name="logo" size={18} />
    <span>Rivulet</span>
  </div>
  <button type="button" class="search" onclick={() => ui.openPalette()}>
    <Icon name="search" />
    <span class="grow">{tr('搜索或输入域名', 'Search or enter a domain', 'Поиск или домен')}</span>
    <kbd>⌘K</kbd>
  </button>
  <ul>
    {#each PAGES as p (p)}
      <li>
        <a href={href(p)} aria-current={router.page === p ? 'page' : undefined}>
          <Icon name={NAV_ICONS[p]} />
          <span class="grow">{PAGE_LABELS[p]}</span>
          {#if p === 'insight'}
            <span class="count num">{app.flows.size}</span>
          {:else if p === 'config' && app.overlays.length}
            <Dot
              tone="overlay"
              label={tr('有临时修改', 'Temporary changes active', 'Есть временные изменения')}
            />
          {:else if p === 'tailscale' && tailnet && tailnet.tone !== 'ok' && tailnet.tone !== 'neutral'}
            <Dot tone={dotTone(tailnet.tone)} label={tailnet.label} />
          {/if}
        </a>
      </li>
    {/each}
  </ul>
  <div class="foot">
    <StatusLine />
    <div class="user">
      <span class="who">
        <span class="ellipsis">{app.session?.username ?? ''}</span>
        <span class="level">{app.session ? LEVELS[app.session.level] : ''}</span>
      </span>
      <button
        type="button"
        class="logout"
        onclick={onlogout}
        aria-label={tr('退出登录', 'Sign out', 'Выйти')}
        title={tr('退出登录', 'Sign out', 'Выйти')}
      >
        <Icon name="logout" />
      </button>
    </div>
  </div>
</nav>

<style>
  .sidebar {
    position: sticky;
    top: 0;
    height: 100vh;
    height: 100dvh;
    overflow-y: auto;
    width: 224px;
    flex: none;
    display: flex;
    flex-direction: column;
    gap: 16px;
    padding: 16px 10px 12px;
    background: var(--panel-sidebar);
    border-right: 1px solid var(--line);
  }
  .brand {
    display: flex;
    align-items: center;
    gap: 8px;
    height: 28px;
    padding: 0 8px;
    font-size: var(--fs-14);
    font-weight: 600;
  }
  .search {
    display: flex;
    align-items: center;
    gap: 8px;
    min-height: 30px;
    padding: 0 8px 0 10px;
    border-radius: var(--r-control);
    border: 1px solid var(--panel-border);
    background: var(--panel-raised);
    color: var(--t3);
    font-size: var(--fs-13);
    text-align: left;
  }
  .search:hover {
    color: var(--t2);
  }
  kbd {
    display: inline-flex;
    align-items: center;
    height: 18px;
    padding: 0 5px;
    border-radius: 4px;
    border: 1px solid var(--panel-line-strong);
    font-family: var(--font);
    font-size: var(--fs-11);
    color: var(--t3);
  }
  .grow {
    flex: 1;
    min-width: 0;
  }
  ul {
    margin: 0;
    padding: 0;
    list-style: none;
    display: flex;
    flex-direction: column;
    gap: 1px;
  }
  a {
    display: flex;
    align-items: center;
    gap: 10px;
    min-height: 30px;
    padding: 0 10px;
    border-radius: 7px;
    color: var(--t2);
    font-size: var(--fs-13);
    text-decoration: none;
  }
  a :global(svg) {
    color: var(--t3);
  }
  a:hover {
    background: var(--panel-hover);
    text-decoration: none;
  }
  a[aria-current='page'] {
    background: var(--panel-raised2);
    color: var(--t1);
    font-weight: 500;
  }
  a[aria-current='page'] :global(svg) {
    color: var(--accent-text);
  }
  .count {
    font-size: var(--fs-12);
    font-weight: 400;
    color: var(--t4);
  }
  .foot {
    margin-top: auto;
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 0 8px;
  }
  .user {
    display: flex;
    align-items: center;
    gap: 8px;
    padding-top: 10px;
    border-top: 1px solid var(--line);
  }
  .who {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    font-size: var(--fs-13);
    line-height: 18px;
  }
  .level {
    font-size: var(--fs-11);
    line-height: 14px;
    color: var(--t4);
  }
  .logout {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: var(--h-small);
    height: var(--h-small);
    border: 0;
    border-radius: var(--r-small);
    background: transparent;
    color: var(--t3);
  }
  .logout:hover {
    background: var(--panel-raised2);
    color: var(--t1);
  }
</style>
