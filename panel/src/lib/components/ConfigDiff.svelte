<script lang="ts">
  import { tr } from '../locale';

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

<div
  class="diff mono"
  role="region"
  aria-label={tr(
    '配置差异：新增 $1 行，删除 $2 行',
    'Configuration diff: added lines: $1, removed lines: $2',
    'Изменения конфигурации: добавлено строк: $1, удалено: $2',
    counts.added,
    counts.removed,
  )}
>
  {#if parts.length === 0}
    <p class="none">
      {tr('配置文件的内容没有变化', 'Configuration file unchanged', 'Файл конфигурации не изменён')}
    </p>
  {/if}
  {#each parts as h, hi (hi)}
    {#if h.skippedBefore > 0}
      <div class="skip num">
        {tr('⋯ $1 行未改动', '⋯ Unchanged lines: $1', '⋯ Строк без изменений: $1', h.skippedBefore)}
      </div>
    {/if}
    {#each h.lines as l, li (li)}
      <div class="line {l.kind}">
        <span class="ln num" aria-hidden="true">{l.old ?? ''}</span>
        <span class="ln num" aria-hidden="true">{l.new ?? ''}</span>
        <span class="sign" aria-hidden="true">{l.kind === 'add' ? '+' : l.kind === 'del' ? '−' : ''}</span>
        <span class="sr-only">
          {l.kind === 'add'
            ? tr('新增：', 'Added: ', 'Добавлено: ')
            : l.kind === 'del'
              ? tr('删除：', 'Removed: ', 'Удалено: ')
              : ''}
        </span>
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
