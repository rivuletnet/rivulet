<script lang="ts">
  import { tr } from '../../locale';

  // `换到 香港 01 [换整个节点选择]` for a node in trouble, for the groups that use it; and the
  // way back once it was done here.
  import { useApp } from '../../stores/context';
  import SwitchGroup from './SwitchGroup.svelte';

  interface Props {
    from: string;
  }
  let { from }: Props = $props();
  const app = useApp();
  const { report, discovery } = app.insight;

  let ways = $derived.by(() => {
    if (!discovery.trouble(from)) return [];
    const out: { to: string; groups: string[] }[] = [];
    for (const group of report.groups(from).slice(0, 2)) {
      const to = report.betterNode(from, group);
      if (to === null) continue;
      const same = out.find((w) => w.to === to);
      if (same) same.groups.push(group);
      else out.push({ to, groups: [group] });
    }
    return out;
  });
</script>

{#each report.standing.filter((c) => c.from === from || c.to === from) as c (c.group)}
  <SwitchGroup group={c.group} from={c.to} to={c.from} back />
{/each}
{#each ways as w (w.to)}
  <span class="to">{tr('换到 $1', 'Switch to $1', 'Перейти на $1', app.outbound(w.to))}</span>
  {#each w.groups as g (g)}<SwitchGroup group={g} {from} to={w.to} />{/each}
{/each}

<style>
  .to {
    padding-left: 4px;
    color: var(--t3);
    white-space: nowrap;
  }
</style>
