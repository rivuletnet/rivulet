<script lang="ts">
  import { tr } from '../../locale';

  // `测一下` for a node, along with those that could stand in for it when it is in trouble.
  import { useApp } from '../../stores/context';
  import Button from '../Button.svelte';

  interface Props {
    tags: string[];
  }
  let { tags }: Props = $props();
  const app = useApp();
  let testing = $derived(tags.some((t) => app.testing.has(t)));
</script>

<Button
  size="sm"
  disabled={testing || !app.can('outbounds.test') || app.status !== 'open'}
  onclick={() => void app.run(() => app.testLatency(tags), tr('测试失败', 'Test failed', 'Сбой проверки'))}
>
  {testing ? tr('测试中', 'Testing', 'Проверка') : tr('测一下', 'Test', 'Проверить')}
</Button>
