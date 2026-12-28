<script lang="ts">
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
  title="{group} {back ? '换回' : '换到'} {app.outbound(to)}"
  disabled={!app.can('selector.select')}
  onclick={() => void app.insight.report.switchGroup(group, from, to)}
>
  {back ? `${group} 换回 ${app.outbound(to)}` : `换整个${name}`}
</Button>
