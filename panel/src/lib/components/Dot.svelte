<script lang="ts">
  export type DotTone = 'ok' | 'overlay' | 'reject' | 'danger' | 'accent' | 'muted';
  interface Props {
    tone?: DotTone;
    label?: string;
  }
  let { tone = 'ok', label }: Props = $props();
</script>

<span
  class="dot {tone}"
  role={label ? 'img' : undefined}
  aria-label={label}
  aria-hidden={label ? undefined : 'true'}
></span>

<style>
  .dot {
    display: inline-block;
    flex: none;
    width: 6px;
    height: 6px;
    border-radius: 50%;
  }
  .ok {
    background: var(--ok);
  }
  .overlay {
    background: var(--temporary);
  }
  .reject {
    background: var(--reject);
  }
  .danger {
    background: var(--danger);
  }
  .accent {
    background: var(--accent);
  }
  .muted {
    background: var(--t4);
  }
</style>
