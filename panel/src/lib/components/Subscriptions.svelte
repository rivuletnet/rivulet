<script lang="ts">
  import { tr } from '../locale';

  import { WORDS } from '../words';
  // Node subscriptions: what each one brought and when, the provider's quota, updating it
  // now; a row opens its cleaning steps (`process`) with what each did, to edit, preview
  // against the last download (`subscription.preview`) and write into the file.
  import type { ProcessEffect, SubscriptionStatus } from '../api/schema.gen';
  import {
    STEP_KINDS,
    alignEffects,
    configuredSteps,
    effectText,
    host,
    newStep,
    renamed,
    stepOf,
    stepProblem,
    stepRow,
    subscriptionEntry,
    subscriptionView,
    type StepKind,
    type StepRow,
  } from '../sources';
  import type { PatchOp } from '../patch';
  import { useApp } from '../stores/context';
  import Button from './Button.svelte';
  import Card from './Card.svelte';
  import Icon from './Icon.svelte';
  import PatchReview from './PatchReview.svelte';
  import Tag from './Tag.svelte';

  const app = useApp();

  let open = $state<string | null>(null);
  let rows = $state<StepRow[]>([]);
  /** The steps last previewed and what they did. */
  let previewed = $state<{ steps: string; effects: ProcessEffect[] } | null>(null);
  let previewError = $state('');
  let previewing = $state(false);
  let writing = $state(false);
  /** The rename step whose before and after are listed. */
  let shownRenames = $state<number | null>(null);

  let file = $derived(app.config?.file.config ?? app.config?.config);
  let saved = $derived(open ? configuredSteps(app.config?.config, open) : []);
  let steps = $derived(rows.map(stepOf));
  let stepsText = $derived(JSON.stringify(steps));
  let changed = $derived(stepsText !== JSON.stringify(saved));
  let problems = $derived(rows.map(stepProblem));
  let status = $derived(app.subscriptions.find((s) => s.name === open));
  let effects = $derived<(ProcessEffect | null)[]>(
    previewed && previewed.steps === stepsText
      ? previewed.effects
      : alignEffects(saved, steps, status?.process ?? []),
  );
  let canWrite = $derived(app.can('config.write') && !app.managed && !!subscriptionEntry(file, open ?? ''));
  let ops = $derived<PatchOp[]>(
    open
      ? [
          {
            op: 'upsert',
            section: 'subscriptions',
            name: open,
            value: withSteps(subscriptionEntry(file, open) ?? {}),
          },
        ]
      : [],
  );

  function withSteps(entry: Record<string, unknown>): Record<string, unknown> {
    const { process: _old, ...rest } = entry;
    return steps.length ? { ...rest, process: steps } : rest;
  }

  function toggle(s: SubscriptionStatus) {
    if (open === s.name) {
      open = null;
      return;
    }
    open = s.name;
    rows = configuredSteps(app.config?.config, s.name).map(stepRow);
    previewed = null;
    previewError = '';
    writing = false;
    shownRenames = null;
  }

  function add(kind: StepKind) {
    rows = [...rows, newStep(kind)];
  }

  function move(i: number, by: number) {
    const j = i + by;
    if (j < 0 || j >= rows.length) return;
    const next = [...rows];
    [next[i], next[j]] = [next[j] as StepRow, next[i] as StepRow];
    rows = next;
  }

  async function preview() {
    if (!open || problems.some(Boolean)) return;
    previewing = true;
    previewError = '';
    const asked = stepsText;
    try {
      const r = await app.kernel.rpc.call('subscription.preview', { name: open, process: steps });
      previewed = { steps: asked, effects: r.process };
    } catch (e) {
      previewError = e instanceof Error ? e.message : String(e);
    } finally {
      previewing = false;
    }
  }

  function update(name: string) {
    void app.run(
      () => app.updateSubscription(name),
      tr('更新订阅失败', 'Could not update subscription', 'Не удалось обновить подписку'),
    );
  }
</script>

<Card flush label={WORDS.subscription}>
  {#snippet header()}
    <h2 class="card-title">{WORDS.subscription}</h2>
    <span class="count num">{tr('$1 个', '$1', '$1', app.subscriptions.length)}</span>
  {/snippet}
  <ul class="subs">
    {#each app.subscriptions as s (s.name)}
      {@const v = subscriptionView(s, app.now)}
      {@const entry = subscriptionEntry(app.config?.config, s.name)}
      {@const busy = app.subscriptionsUpdating.has(s.name)}
      <li class:open={open === s.name}>
        <div class="row">
          <button type="button" class="main" aria-expanded={open === s.name} onclick={() => toggle(s)}>
            <span class="name">
              <Icon name="chevron-right" size={14} />
              {s.name}<Tag size="xs" tone={s.type === 'remote' ? 'accent' : 'neutral'}>{v.kind}</Tag>
            </span>
            <span class="source mono ellipsis">
              {typeof entry?.url === 'string'
                ? host(entry.url)
                : typeof entry?.path === 'string'
                  ? entry.path
                  : ''}
            </span>
          </button>
          <span class="nodes num">
            <span>{v.nodes}</span>
            {#if v.skipped.length}
              <span class="skipped">
                {#each v.skipped as k (k.text)}<span title={k.example}>{k.text}</span>{/each}
              </span>
            {/if}
          </span>
          <span class="state num">
            <span class="result {v.tone}">
              {busy ? tr('正在更新…', 'Updating…', 'Обновление…') : v.status}
            </span>
            {#if v.next && !busy}<span class="next" title={v.interval}>{v.next}</span>{/if}
          </span>
          <span class="quota num">
            {#if v.quota}
              <span class="bar" class:low={v.quota.used > 0.9}>
                <span style:width="{Math.max(3, v.quota.used * 100)}%"></span>
              </span>
            {/if}
            {#if v.plan}<span class="quota-text">{v.plan}</span>{/if}
          </span>
          <span class="action">
            {#if s.type === 'remote'}
              <Button
                size="sm"
                variant="ghost"
                onclick={() => update(s.name)}
                disabled={!app.can('subscription.update') || busy}
              >
                {tr('更新', 'Update', 'Обновить')}
              </Button>
            {/if}
          </span>
        </div>
        {#if open === s.name}
          <div class="clean">
            <ol class="steps">
              {#each rows as r, i (i)}
                {@const effect = effects[i] ?? null}
                <li>
                  <div class="step">
                    <span class="idx num">{i + 1}</span>
                    <select
                      aria-label={tr('第 $1 步', 'Step $1', 'Шаг $1', i + 1)}
                      value={r.kind}
                      onchange={(e) => {
                        const kind = e.currentTarget.value as StepKind;
                        rows = rows.with(i, { ...newStep(kind), pattern: r.pattern });
                      }}
                    >
                      {#each STEP_KINDS as k (k.kind)}<option value={k.kind}>{k.label}</option>{/each}
                    </select>
                    <span class="args" class:pairs={r.kind === 'rename'}>
                      {#if r.kind === 'include' || r.kind === 'exclude'}
                        <input
                          class="mono"
                          aria-label={tr('正则', 'Regex', 'Регулярное выражение')}
                          placeholder={tr('正则', 'Regex', 'Регулярное выражение')}
                          value={r.pattern}
                          oninput={(e) => (rows = rows.with(i, { ...r, pattern: e.currentTarget.value }))}
                        />
                      {:else if r.kind === 'rename'}
                        {#each r.renames as x, j (j)}
                          <span class="pair">
                            <input
                              class="mono"
                              aria-label={tr('正则', 'Regex', 'Регулярное выражение')}
                              placeholder={tr('正则', 'Regex', 'Регулярное выражение')}
                              value={x.pattern}
                              oninput={(e) =>
                                (rows = rows.with(i, {
                                  ...r,
                                  renames: r.renames.with(j, { ...x, pattern: e.currentTarget.value }),
                                }))}
                            />
                            <Icon name="chevron-right" size={14} />
                            <input
                              class="mono"
                              aria-label={tr('替换为', 'Replace with', 'Заменить на')}
                              placeholder={tr('替换为', 'Replace with', 'Заменить на')}
                              value={x.replace}
                              oninput={(e) =>
                                (rows = rows.with(i, {
                                  ...r,
                                  renames: r.renames.with(j, { ...x, replace: e.currentTarget.value }),
                                }))}
                            />
                            <button
                              type="button"
                              class="icon"
                              aria-label={tr('删掉这条替换', 'Delete replacement', 'Удалить замену')}
                              disabled={r.renames.length < 2}
                              onclick={() =>
                                (rows = rows.with(i, { ...r, renames: r.renames.filter((_, k) => k !== j) }))}
                            >
                              <Icon name="minus" size={14} />
                            </button>
                            {#if j === r.renames.length - 1}
                              <button
                                type="button"
                                class="icon"
                                aria-label={tr('加一条替换', 'Add replacement', 'Добавить замену')}
                                onclick={() =>
                                  (rows = rows.with(i, {
                                    ...r,
                                    renames: [...r.renames, { pattern: '', replace: '' }],
                                  }))}
                              >
                                <Icon name="plus" size={14} />
                              </button>
                            {/if}
                          </span>
                        {/each}
                      {:else if r.kind === 'sort'}
                        <select
                          aria-label={tr('排序方式', 'Sort order', 'Сортировка')}
                          value={r.order}
                          onchange={(e) =>
                            (rows = rows.with(i, { ...r, order: e.currentTarget.value as StepRow['order'] }))}
                        >
                          <option value="name">{tr('按名字', 'By name', 'По имени')}</option>
                          <option value="original">
                            {tr('按订阅里的顺序', 'Subscription order', 'Как в подписке')}
                          </option>
                        </select>
                      {/if}
                    </span>
                    <span class="effect num">
                      {#if problems[i]}
                        <span class="problem">{problems[i]}</span>
                      {:else if effect}
                        {#if renamed(effect).length}
                          <button
                            type="button"
                            class="link"
                            aria-expanded={shownRenames === i}
                            onclick={() => (shownRenames = shownRenames === i ? null : i)}
                          >
                            {effectText(effect)}
                          </button>
                        {:else}
                          {effectText(effect)}
                        {/if}
                      {:else}
                        <span class="none">—</span>
                      {/if}
                    </span>
                    <span class="tools">
                      <button
                        type="button"
                        class="icon"
                        aria-label={tr('上移第 $1 步', 'Move step $1 up', 'Переместить шаг $1 вверх', i + 1)}
                        disabled={i === 0}
                        onclick={() => move(i, -1)}
                      >
                        <Icon name="chevron-up" size={14} />
                      </button>
                      <button
                        type="button"
                        class="icon"
                        aria-label={tr('删掉第 $1 步', 'Delete step $1', 'Удалить шаг $1', i + 1)}
                        onclick={() => (rows = rows.filter((_, k) => k !== i))}
                      >
                        <Icon name="close" size={14} />
                      </button>
                    </span>
                  </div>
                  {#if shownRenames === i && effect}
                    <ul class="renames mono">
                      {#each renamed(effect).slice(0, 20) as c, k (k)}
                        <li>
                          <span class="ellipsis">{c.before}</span><span class="arrow">→</span><span
                            class="ellipsis"
                          >
                            {c.after}
                          </span>
                        </li>
                      {/each}
                      {#if renamed(effect).length > 20}<li class="more num">
                          {tr('还有 $1 个', '$1 more', 'Ещё $1', renamed(effect).length - 20)}
                        </li>{/if}
                    </ul>
                  {/if}
                </li>
              {:else}
                <li class="none">{tr('没有清洗步骤', 'No cleanup steps', 'Нет этапов обработки')}</li>
              {/each}
            </ol>
            {#if writing}
              <PatchReview
                {ops}
                mode="write"
                note={tr(
                  '调整订阅 $1 的清洗',
                  'Edit cleanup for subscription $1',
                  'Настроить обработку подписки $1',
                  open,
                )}
                ondone={() => (writing = false)}
                oncancel={() => (writing = false)}
              />
            {:else}
              <div class="actions">
                <select
                  class="add"
                  aria-label={tr('添加步骤', 'Add step', 'Добавить шаг')}
                  value=""
                  onchange={(e) => {
                    if (e.currentTarget.value) add(e.currentTarget.value as StepKind);
                    e.currentTarget.value = '';
                  }}
                >
                  <option value="">{tr('添加步骤…', 'Add step…', 'Добавить шаг…')}</option>
                  {#each STEP_KINDS as k (k.kind)}<option value={k.kind}>{k.label}</option>{/each}
                </select>
                <span class="grow"></span>
                {#if previewError}<span class="problem">{previewError}</span>{/if}
                <Button
                  size="sm"
                  onclick={preview}
                  disabled={previewing || problems.some(Boolean) || previewed?.steps === stepsText}
                >
                  {previewing
                    ? tr('正在预览…', 'Previewing…', 'Подготовка…')
                    : tr('预览', 'Preview', 'Предпросмотр')}
                </Button>
                {#if changed}
                  <Button size="sm" variant="ghost" onclick={() => (rows = saved.map(stepRow))}>
                    {tr('还原', 'Reset', 'Сбросить')}
                  </Button>
                  <Button
                    size="sm"
                    variant="primary"
                    onclick={() => (writing = true)}
                    disabled={!canWrite || problems.some(Boolean)}
                    title={app.managed
                      ? tr(
                          '跟着订阅更新，先改成自定义',
                          'Managed by subscription. Switch to custom first.',
                          'Управляется подпиской. Сначала перейдите на ручную настройку.',
                        )
                      : undefined}
                  >
                    {tr('写进配置', 'Save to configuration', 'Записать в конфигурацию')}
                  </Button>
                {/if}
              </div>
            {/if}
          </div>
        {/if}
      </li>
    {:else}
      <li class="empty">
        {tr('配置里没有订阅', 'No subscriptions configured', 'Подписок в конфигурации нет')}
      </li>
    {/each}
  </ul>
</Card>

<style>
  .card-title {
    margin: 0;
    flex: 1;
    min-width: 0;
    font-size: var(--fs-12);
    line-height: 16px;
    font-weight: 400;
    color: var(--t3);
  }
  .count {
    font-size: var(--fs-12);
    color: var(--t4);
  }
  .subs {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .subs > li {
    border-top: 1px solid var(--line);
  }
  .subs > li.open {
    background: var(--panel-hover);
  }
  .row {
    display: grid;
    grid-template-columns: minmax(0, 1.2fr) minmax(0, 0.9fr) minmax(0, 1.1fr) minmax(0, 1.1fr) 56px;
    column-gap: 14px;
    align-items: center;
    min-height: 52px;
    padding: 6px 12px 6px 8px;
  }
  .main {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
    padding: 4px 8px;
    border: 0;
    border-radius: var(--r-small);
    background: none;
    color: var(--t1);
    text-align: left;
  }
  .main:hover {
    background: var(--panel-hover);
  }
  .name {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-13);
    line-height: 18px;
  }
  .name :global(svg) {
    color: var(--t4);
    transition: transform 0.15s;
  }
  .open .name :global(svg) {
    transform: rotate(90deg);
  }
  .source {
    padding-left: 20px;
    font-size: var(--fs-11);
    line-height: 14px;
    color: var(--t4);
  }
  .nodes,
  .state,
  .quota {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
    font-size: var(--fs-12);
    line-height: 16px;
    color: var(--t2);
  }
  .skipped {
    display: flex;
    flex-wrap: wrap;
    column-gap: 8px;
    font-size: var(--fs-11);
    line-height: 14px;
    color: var(--t4);
  }
  .skipped span {
    white-space: nowrap;
    cursor: help;
  }
  .result {
    color: var(--t3);
  }
  .result.ok {
    color: var(--t2);
  }
  .result.danger {
    color: var(--danger);
  }
  .next,
  .quota-text {
    font-size: var(--fs-11);
    line-height: 14px;
    color: var(--t4);
  }
  .bar {
    position: relative;
    width: 100%;
    max-width: 140px;
    height: 4px;
    margin: 5px 0 3px;
    border-radius: 2px;
    background: var(--panel-raised2);
    overflow: hidden;
  }
  .bar span {
    position: absolute;
    inset: 0 auto 0 0;
    border-radius: 2px;
    background: var(--accent);
  }
  .bar.low span {
    background: var(--reject);
  }
  .action {
    display: flex;
    justify-content: flex-end;
  }
  .empty {
    padding: 12px 16px;
    font-size: var(--fs-13);
    color: var(--t4);
    border-top: 1px solid var(--line);
  }

  .clean {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 2px 16px 14px 36px;
  }
  .steps {
    margin: 0;
    padding: 0;
    list-style: none;
    border-radius: var(--r-control);
    background: var(--panel-card);
    border: 1px solid var(--line);
  }
  .steps > li + li {
    border-top: 1px solid var(--line);
  }
  .steps > li.none {
    padding: 10px 12px;
    font-size: var(--fs-12);
    color: var(--t4);
  }
  .step {
    display: grid;
    grid-template-columns: 16px 72px minmax(0, 1fr) 112px 52px;
    column-gap: 10px;
    align-items: center;
    min-height: 40px;
    padding: 6px 10px;
  }
  .idx {
    font-size: var(--fs-11);
    color: var(--t4);
    text-align: right;
  }
  .args {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 8px;
    min-width: 0;
  }
  .args.pairs {
    flex-direction: column;
    align-items: stretch;
  }
  /* Pattern, arrow, replacement, then the remove and add buttons, in the same columns on every row. */
  .pair {
    display: grid;
    grid-template-columns: minmax(0, 160px) 14px minmax(0, 160px) 26px 26px;
    align-items: center;
    gap: 6px;
    color: var(--t4);
  }
  .pair input {
    width: 100%;
  }
  .pair .icon {
    width: 26px;
    height: 26px;
  }
  select,
  input {
    height: 26px;
    padding: 0 8px;
    border: 1px solid var(--panel-border);
    border-radius: var(--r-small);
    background: var(--panel-raised);
    color: var(--t1);
    font-size: var(--fs-12);
  }
  input {
    width: 160px;
    min-width: 0;
  }
  .args > input {
    width: 100%;
    max-width: 320px;
  }
  .effect {
    font-size: var(--fs-12);
    color: var(--t2);
    text-align: right;
  }
  .effect .none {
    color: var(--t4);
  }
  .problem {
    font-size: var(--fs-12);
    color: var(--danger);
  }
  /* A count like the others; the dotted underline says it opens the list of renames. */
  .link {
    padding: 0;
    border: 0;
    background: none;
    color: inherit;
    font: inherit;
    text-decoration: underline dotted var(--t4);
    text-underline-offset: 3px;
  }
  .link:hover,
  .link[aria-expanded='true'] {
    color: var(--t1);
    text-decoration-color: currentColor;
  }
  .tools {
    display: flex;
    justify-content: flex-end;
    gap: 2px;
  }
  .icon {
    display: grid;
    place-items: center;
    width: 22px;
    height: 22px;
    padding: 0;
    border: 0;
    border-radius: var(--r-small);
    background: none;
    color: var(--t4);
  }
  .icon:hover:not(:disabled) {
    background: var(--panel-raised2);
    color: var(--t1);
  }
  .icon:disabled {
    opacity: 0.35;
  }
  .renames {
    margin: 0 10px 10px 36px;
    padding: 6px 10px;
    list-style: none;
    border-radius: var(--r-small);
    background: var(--panel-raised);
    font-size: var(--fs-11);
    line-height: 18px;
    color: var(--t3);
  }
  .renames li {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 16px minmax(0, 1fr);
    gap: 6px;
  }
  .renames .arrow {
    color: var(--t4);
    text-align: center;
  }
  .renames .more {
    display: block;
    color: var(--t4);
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }
  .grow {
    flex: 1;
  }
  @media (max-width: 760px) {
    .row {
      grid-template-columns: minmax(0, 1fr) auto;
      row-gap: 6px;
    }
    .nodes {
      grid-column: 1;
      padding-left: 28px;
    }
    .state {
      grid-column: 1 / -1;
      padding-left: 28px;
    }
    .quota {
      grid-column: 1 / -1;
      padding-left: 28px;
    }
    .action {
      grid-column: 2;
      grid-row: 1;
    }
    .clean {
      padding: 2px 12px 12px;
    }
    .step {
      grid-template-columns: 16px 72px minmax(0, 1fr) 52px;
      row-gap: 6px;
    }
    .step .args {
      grid-column: 2 / -1;
      grid-row: 2;
    }
    .effect {
      grid-column: 3;
      grid-row: 1;
    }
    .args > input,
    input {
      width: 100%;
    }
    .pair {
      grid-template-columns: minmax(0, 1fr) 14px minmax(0, 1fr) 26px 26px;
    }
  }
</style>
