<script lang="ts">
  // `↓ 1.2 GB`, `↑ 45 KB/s`: a direction by its sign and colour, the number plain.
  import { size as bytes, speed } from '../../format';
  import { WORDS } from '../../words';

  interface Props {
    up?: boolean;
    value: number;
    rate?: boolean;
    /** The number in the direction's colour too, where it stands without a name. */
    tinted?: boolean;
  }
  let { up = false, value, rate = false, tinted = false }: Props = $props();
</script>

<span class="flow num" class:tinted class:up>
  <span class="sign" aria-hidden="true">{up ? '↑' : '↓'}</span><span class="sr-only">
    {up ? WORDS.upload : WORDS.download}
  </span>
  {rate ? speed(value) : bytes(value)}
</span>

<style>
  .flow {
    white-space: nowrap;
  }
  .sign,
  .tinted {
    color: var(--down-text);
  }
  .up .sign,
  .tinted.up {
    color: var(--up-text);
  }
</style>
