<script lang="ts">
  import { tr } from '../../locale';

  // Changes all that goes through a group, or takes that back.
  import { useApp } from '../../stores/context';
  import Button from '../Button.svelte';

  interface Props {
    group: string;
    from: string;
    to: string;
    back?: boolean;
  }
  let { group, from, to, back = false }: Props = $props();
  const app = useApp();
  let name = $derived(/^[\x20-\x7e]/.test(group) ? ` ${group}` : group);
</script>

<Button
  size="sm"
  title="{group} {back
    ? tr('换回', 'Switch back', 'Вернуть')
    : tr('换到', 'Switch to', 'Перейти на')} {app.outbound(to)}"
  disabled={!app.can('selector.select')}
  onclick={() => void app.insight.report.switchGroup(group, from, to)}
>
  {back
    ? tr('$1 换回 $2', 'Switch $1 back to $2', 'Вернуть $1 на $2', group, app.outbound(to))
    : tr('换整个$1', 'Switch all of $1', 'Переключить всю группу $1', name)}
</Button>
