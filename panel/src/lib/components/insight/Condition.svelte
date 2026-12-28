<script lang="ts">
  // How something in a list is doing: a sign for the problem it is caught in, else `✕ 3` for its hosts in trouble; nothing when it does well.
  import type { InsightCondition } from '../../api/schema.gen';
  import { said } from '../../insight/problems';
  import { troubledWords, type Troubled } from '../../insight/reach';
  import type { Axis } from '../../insight/rows';
  import Mark from './Mark.svelte';

  interface Props {
    axis: Axis;
    troubled?: Troubled | null | undefined;
    condition?: InsightCondition | undefined;
    /** What to say of the condition, where a word for the axis does not do. */
    label?: string | undefined;
    size?: number;
  }
  let { axis, troubled, condition = 'fine', label, size = 12 }: Props = $props();
</script>

{#if condition !== 'fine'}
  <Mark shape={condition === 'failing' ? 'failing' : 'slow'} {size} label={label ?? said(condition, axis)} />
{:else if troubled && troubled.hosts.length > 0}
  <span class="troubled num" title={troubledWords(troubled.hosts)}>
    <Mark shape="failing" quiet {size} />{troubled.hosts.length}
  </span>
{/if}

<style>
  .troubled {
    display: inline-flex;
    align-items: center;
    flex: none;
    gap: 4px;
    color: var(--t3);
    font-size: 11.5px;
  }
</style>
