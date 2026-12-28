<script lang="ts">
  // What moved over the period, or during the bar that is chosen.
  import { sizeParts } from '../../format';
  import { WORDS } from '../../words';

  interface Props {
    down: number;
    up: number;
    phone?: boolean;
  }
  let { down, up, phone = false }: Props = $props();
  let parts = $derived([
    { id: 'down', sign: '↓', name: WORDS.download, ...sizeParts(down) },
    { id: 'up', sign: '↑', name: WORDS.upload, ...sizeParts(up) },
  ]);
</script>

<div class="totals num" class:phone>
  {#each parts as p (p.id)}
    <div>
      <span class="name {p.id}">{p.sign} {p.name}</span>
      <span class="value">{p.value}<small>{p.unit}</small></span>
    </div>
  {/each}
</div>

<style>
  .totals {
    display: flex;
    gap: 40px;
  }
  .totals > div {
    display: flex;
    flex-direction: column;
  }
  .name {
    font-size: 12.5px;
    line-height: 18px;
    font-weight: 500;
  }
  .down {
    color: var(--down-text);
  }
  .up {
    color: var(--up-text);
  }
  .value {
    font-size: 30px;
    line-height: 36px;
    font-weight: 600;
    letter-spacing: -0.01em;
    white-space: nowrap;
  }
  small {
    margin-left: 5px;
    font-size: var(--fs-13);
    font-weight: 400;
    letter-spacing: 0;
    color: var(--t3);
  }
  .phone {
    gap: 22px;
  }
  .phone .value {
    font-size: 26px;
    line-height: 32px;
  }
</style>
