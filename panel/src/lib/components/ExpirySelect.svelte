<script lang="ts" module>
  import { tr } from '../locale';

  /** How long a temporary modification lasts by default. */
  export const DEFAULT_EXPIRY = 3_600_000;

  const CHOICES: [number | null, string][] = [
    [30 * 60_000, tr('30 分钟', '30 min', '30 мин')],
    [3_600_000, tr('1 小时', '1 hr', '1 ч')],
    [24 * 3_600_000, tr('1 天', '1 day', '1 день')],
    [null, tr('直到撤销', 'Until undone', 'До отмены')],
  ];

  /** `1 小时`, `直到撤销`: for buttons and messages. */
  export function expiryLabel(ms: number | null): string {
    return (
      CHOICES.find(([v]) => v === ms)?.[1] ??
      tr('$1 分钟', '$1 min', '$1 мин', Math.round((ms ?? 0) / 60_000))
    );
  }
</script>

<script lang="ts">
  // How long a temporary modification lasts, chosen beside the button that adds it.
  interface Props {
    value: number | null;
    disabled?: boolean;
  }
  let { value = $bindable(), disabled = false }: Props = $props();
</script>

<label class="expiry">
  <span class="sr-only">{tr('临时应用多久', 'Apply temporarily for', 'Срок действия')}</span>
  <select
    value={String(value)}
    {disabled}
    onchange={(e) => (value = e.currentTarget.value === 'null' ? null : Number(e.currentTarget.value))}
  >
    {#each CHOICES as [v, label] (String(v))}<option value={String(v)}>{label}</option>{/each}
  </select>
</label>

<style>
  .expiry {
    display: inline-flex;
  }
  select {
    height: var(--h-button);
    border-radius: var(--r-control);
    border: 1px solid var(--line);
    background: var(--panel-raised);
    color: var(--t2);
    padding: 0 6px;
    font: inherit;
    font-size: var(--fs-12);
  }
</style>
