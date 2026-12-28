<script lang="ts" module>
  /** How long a temporary modification lasts by default. */
  export const DEFAULT_EXPIRY = 3_600_000;

  const CHOICES: [number | null, string][] = [
    [30 * 60_000, '30 分钟'],
    [3_600_000, '1 小时'],
    [24 * 3_600_000, '1 天'],
    [null, '直到撤销'],
  ];

  /** `1 小时`, `直到撤销`: for buttons and messages. */
  export function expiryLabel(ms: number | null): string {
    return CHOICES.find(([v]) => v === ms)?.[1] ?? `${Math.round((ms ?? 0) / 60_000)} 分钟`;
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
  <span class="sr-only">临时应用多久</span>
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
