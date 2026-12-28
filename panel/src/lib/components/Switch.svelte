<script lang="ts">
  interface Props {
    checked: boolean;
    label: string;
    disabled?: boolean;
    controlled?: boolean;
    onchange?: (checked: boolean) => void;
  }
  let { checked = $bindable(), label, disabled = false, controlled = false, onchange }: Props = $props();
</script>

<button
  type="button"
  role="switch"
  class="switch"
  aria-checked={checked}
  aria-label={label}
  {disabled}
  onclick={() => {
    const next = !checked;
    if (!controlled) checked = next;
    onchange?.(next);
  }}
>
  <span class="knob"></span>
</button>

<style>
  .switch {
    position: relative;
    flex: none;
    width: 36px;
    height: 20px;
    padding: 0;
    border: 0;
    border-radius: 10px;
    background: var(--panel-selected);
    transition: background-color 0.15s;
  }
  .switch[aria-checked='true'] {
    background: var(--ok);
  }
  .knob {
    position: absolute;
    top: 2px;
    left: 2px;
    width: 16px;
    height: 16px;
    border-radius: 50%;
    background: var(--on-accent);
    box-shadow: var(--shadow-knob);
    transition: transform 0.15s;
  }
  .switch[aria-checked='true'] .knob {
    transform: translateX(16px);
  }
  .switch:disabled {
    opacity: 0.45;
  }
  @media (max-width: 760px) {
    .switch {
      width: 51px;
      height: 31px;
      border-radius: 16px;
    }
    .knob {
      width: 27px;
      height: 27px;
    }
    .switch[aria-checked='true'] .knob {
      transform: translateX(20px);
    }
  }
</style>
