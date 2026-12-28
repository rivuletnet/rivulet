<script lang="ts">
  import { useApp } from '../stores/context';
  import { WORDS } from '../words';
  import Dot from './Dot.svelte';

  const app = useApp();
  let text = $derived(
    app.status === 'open'
      ? WORDS.running
      : app.status === 'unauthorized'
        ? '登录已失效'
        : app.ready
          ? `连接断开，正在重连${app.attempts > 1 ? `（第 ${app.attempts} 次）` : ''}`
          : '正在连接内核',
  );
</script>

<span class="status num" role="status">
  <Dot tone={app.status === 'open' ? 'ok' : app.status === 'unauthorized' ? 'danger' : 'reject'} />
  {text}
</span>

<style>
  .status {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    font-size: var(--fs-12);
    line-height: 16px;
    color: var(--t3);
    white-space: nowrap;
  }
</style>
