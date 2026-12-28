<script lang="ts">
  import { countChanges, diffLines, hunks } from '../diff';

  interface Props {
    before: string;
    after: string;
    context?: number;
  }
  let { before, after, context = 3 }: Props = $props();

  let lines = $derived(diffLines(before, after));
  let parts = $derived(hunks(lines, context));
  let counts = $derived(countChanges(lines));
</script>

<div class="diff mono" role="region" aria-label="配置差异：新增 {counts.added} 行，删除 {counts.removed} 行">
  {#if parts.length === 0}
    <p class="none">配置文件的内容没有变化</p>
  {/if}
  {#each parts as h, hi (hi)}
    {#if h.skippedBefore > 0}
      <div class="skip num">⋯ {h.skippedBefore} 行未改动</div>
    {/if}
    {#each h.lines as l, li (li)}
      <div class="line {l.kind}">
        <span class="ln num" aria-hidden="true">{l.old ?? ''}</span>
        <span class="ln num" aria-hidden="true">{l.new ?? ''}</span>
        <span class="sign" aria-hidden="true">{l.kind === 'add' ? '+' : l.kind === 'del' ? '−' : ''}</span>
        <span class="sr-only">{l.kind === 'add' ? '新增：' : l.kind === 'del' ? '删除：' : ''}</span>
        <span class="code">{l.text}</span>
      </div>
    {/each}
  {/each}
</div>

<style>
  .diff {
    overflow-x: auto;
    padding: 8px 0;
    background: var(--panel-page);
    font-size: var(--fs-12);
    line-height: 20px;
    color: var(--t3);
  }
  .line {
    display: grid;
    grid-template-columns: 36px 36px 16px max-content;
    min-width: 100%;
    width: max-content;
  }
  .ln {
    padding-right: 8px;
    text-align: right;
    color: var(--t4);
    opacity: 0.7;
    user-select: none;
  }
  .sign {
    user-select: none;
  }
  .code {
    padding-right: 16px;
    white-space: pre;
  }
  .add {
    background: var(--ok-tint);
    color: var(--t1);
  }
  .add .sign {
    color: var(--ok);
  }
  .del {
    background: var(--danger-tint);
    color: var(--t2);
  }
  .del .sign {
    color: var(--danger);
  }
  .skip {
    padding: 2px 0 2px 88px;
    color: var(--t4);
    font-family: var(--font);
    font-size: var(--fs-11);
  }
  .none {
    margin: 0;
    padding: 4px 16px;
    font-family: var(--font);
    color: var(--t4);
  }
</style>
