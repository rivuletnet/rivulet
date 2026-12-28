<script lang="ts">
  import PhoneInsight from '../components/insight/PhoneInsight.svelte';
  import TestDialog from '../components/insight/TestDialog.svelte';
  import WideInsight from '../components/insight/WideInsight.svelte';
  import { untrack } from 'svelte';
  import { discovering, placeOf } from '../insight/place';
  import { useApp } from '../stores/context';
  import { router } from '../stores/router.svelte';
  import { ui } from '../stores/ui.svelte';

  const app = useApp();
  const { insight } = app;
  let showing = $derived(discovering(placeOf(router.param)));

  // Whatever is due is read again; each part knows how long its answer stands.
  $effect(() => {
    void app.now;
    void app.status;
    const now = showing;
    untrack(() => void insight.discovery.refresh(now));
  });
  $effect(() => () => {
    insight.links.pointed = false;
    insight.links.pause(false);
    void insight.discovery.refresh(false);
  });
</script>

{#if ui.phone}<PhoneInsight />{:else}<WideInsight />{/if}
<TestDialog />
