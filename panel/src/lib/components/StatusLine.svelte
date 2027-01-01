<script lang="ts">
  import { tr } from '../locale';

  import { useApp } from '../stores/context';
  import { WORDS } from '../words';
  import Dot from './Dot.svelte';

  const app = useApp();
  let text = $derived(
    app.status === 'open'
      ? WORDS.running
      : app.status === 'unauthorized'
        ? tr('登录已失效', 'Session expired', 'Сеанс истёк')
        : app.ready
          ? tr(
              '连接断开，正在重连$1',
              'Disconnected, reconnecting$1',
              'Связь прервана, повторное подключение$1',
              app.attempts > 1 ? tr('（第 $1 次）', ' (attempt $1)', ' (попытка $1)', app.attempts) : '',
            )
          : tr('正在连接内核', 'Connecting to the core', 'Подключение к ядру'),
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
