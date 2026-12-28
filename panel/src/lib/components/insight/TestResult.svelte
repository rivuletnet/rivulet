<script lang="ts">
  // What a test since the page opened found. Last of the actions, so that none moves for it.
  import { untrack } from 'svelte';
  import { useApp } from '../../stores/context';
  import Latency from '../Latency.svelte';

  interface Props {
    tag: string;
  }
  let { tag }: Props = $props();
  const app = useApp();
  const opened = untrack(() => app.flows.now());
  let result = $derived(app.latency[tag]);
</script>

{#if result && result.tested_at_ms >= opened && !app.testing.has(tag)}
  <Latency {result} now={app.now} inline />
{/if}
