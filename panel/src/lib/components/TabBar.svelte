<script lang="ts">
  import { useApp } from '../stores/context';
  import { PAGE_LABELS, TAB_PAGES, href, router, tabFor } from '../stores/router.svelte';
  import Icon from './Icon.svelte';
  import { NAV_ICONS } from './nav';

  const app = useApp();
</script>

<nav class="tabbar" aria-label="主导航">
  {#each TAB_PAGES as p (p)}
    <a href={href(p)} aria-current={tabFor(router.page) === p ? 'page' : undefined}>
      <span class="icon">
        <Icon name={NAV_ICONS[p]} size={24} />
        {#if p === 'config' && app.overlays.length}<span class="badge" aria-label="有临时修改"></span>{/if}
      </span>
      {PAGE_LABELS[p]}
    </a>
  {/each}
</nav>

<style>
  .tabbar {
    position: fixed;
    left: 0;
    right: 0;
    bottom: 0;
    z-index: 20;
    display: grid;
    grid-template-columns: repeat(5, minmax(0, 1fr));
    padding: 6px 8px calc(6px + env(safe-area-inset-bottom));
    background: var(--panel-bar);
    backdrop-filter: blur(20px);
    -webkit-backdrop-filter: blur(20px);
    border-top: 1px solid var(--panel-border);
  }
  a {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 2px;
    height: 49px;
    padding-top: 2px;
    color: var(--t4);
    font-size: var(--fs-11);
    line-height: 14px;
    text-decoration: none;
  }
  a[aria-current='page'] {
    color: var(--accent-text);
  }
  .icon {
    position: relative;
  }
  .badge {
    position: absolute;
    top: 0;
    right: -4px;
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--temporary);
  }
</style>
