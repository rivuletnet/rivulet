<script lang="ts">
  // A ` · `-joined line that breaks only at a `·`, which stays at the end of the part before it,
  // so a word or two is never left on a line of its own.
  interface Props {
    text: string;
  }
  let { text }: Props = $props();
  const parts = $derived.by(() => {
    const all = text.split(' · ');
    return all.map((p, i) => (i < all.length - 1 ? `${p} ·` : p));
  });
</script>

<span class="dot-line">
  {#each parts as part, i (i)}
    <span>{part}</span>
  {/each}
</span>

<style>
  .dot-line {
    display: flex;
    flex-wrap: wrap;
    column-gap: 0.3em;
    min-width: 0;
  }
  .dot-line > span {
    min-width: 0;
  }
</style>
