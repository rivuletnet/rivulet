<script lang="ts">
  import { tr } from '../locale';

  // What a change does before it is saved: `config.plan` for the patch, the lines of the
  // configuration file that change (when writing), the components rebuilt and the flows
  // affected. Confirming writes it into the file or adds it as a temporary modification.
  import { ErrorCode, RpcError } from '../api/rpc';
  import { said } from '../config-check';
  import type { ConfigDiagnostic, ConfigView, Preview } from '../api/schema.gen';
  import { describeOps, describePlan, kindLabel } from '../history';
  import { policyOf, type PatchOp } from '../patch';
  import { useApp } from '../stores/context';
  import Button from './Button.svelte';
  import ExpirySelect, { DEFAULT_EXPIRY, expiryLabel } from './ExpirySelect.svelte';
  import ConfigDiff from './ConfigDiff.svelte';
  import Icon from './Icon.svelte';

  interface Props {
    ops: PatchOp[];
    mode: 'write' | 'overlay';
    /** For a temporary modification: how long it lasts (null: until revoked). */
    expires?: number | null;
    note?: string;
    /** The temporary modifications that writing makes lasting: they end with it. */
    replaces?: number[];
    /** Called with the new generation once the change is in effect. */
    ondone?: (generation: number) => unknown;
    oncancel?: () => void;
    /** Pin an interactive edit to its original generation, also used for undo. */
    expected?: ConfigView | null;
    busy?: boolean;
    ondiscard?: () => void;
  }
  let {
    ops,
    mode,
    expires: initial = DEFAULT_EXPIRY,
    note = '',
    replaces = [],
    ondone,
    oncancel,
    expected,
    busy = $bindable(false),
    ondiscard,
  }: Props = $props();
  // svelte-ignore state_referenced_locally
  let expires = $state(initial);
  const app = useApp();

  let preview = $state<Preview | null>(null);
  let before = $state('');
  let problem = $state('');
  let diagnostics = $state<ConfigDiagnostic[]>([]);

  let patch = $derived(JSON.stringify(ops, null, 2));
  let connection_policy = $derived(policyOf(ops));

  function explainError(e: unknown) {
    diagnostics = [];
    if (e instanceof RpcError && e.code === ErrorCode.InvalidConfig) {
      diagnostics = (e.data as { diagnostics?: ConfigDiagnostic[] } | undefined)?.diagnostics ?? [];
      problem = tr('内核检查没有通过', 'The core rejected the changes', 'Ядро отклонило изменения');
    } else if (e instanceof RpcError && e.code === ErrorCode.GenerationConflict) {
      problem = tr(
        '配置刚被改过，已经按最新的配置重新预览',
        'The configuration changed. Preview refreshed with the latest version.',
        'Конфигурация изменилась. Предпросмотр обновлён по последней версии.',
      );
    } else if (e instanceof RpcError && e.code === ErrorCode.FileChanged) {
      problem = tr(
        '配置文件在读入之后被别处改过，先在配置页重新读入',
        'The file changed on disk. Reload it under Configuration first.',
        'Файл изменился на диске. Перечитайте его в разделе «Конфигурация».',
      );
    } else if (e instanceof RpcError && e.code === ErrorCode.Forbidden) {
      problem = tr(
        '这个账号的操作级别不够',
        'Your account lacks permission for this operation',
        'У вашей учётной записи недостаточно прав',
      );
    } else problem = e instanceof Error ? e.message : String(e);
  }

  let seq = 0;
  async function load() {
    const mine = ++seq;
    problem = '';
    diagnostics = [];
    preview = null;
    try {
      const p = await app.kernel.rpc.call('config.plan', { patch, target: mode, file: mode === 'write' });
      if (mine !== seq) return;
      if (
        expected &&
        (p.base_generation !== expected.generation || expected.file.path !== app.config?.file.path)
      ) {
        problem = tr(
          '配置已更改，请重新打开这条规则',
          'Configuration changed. Reopen this rule.',
          'Конфигурация изменилась. Снова откройте правило.',
        );
        return;
      }
      before = app.config?.file.text ?? '';
      preview = p;
    } catch (e) {
      if (mine === seq) explainError(e);
    }
  }

  $effect(() => {
    void patch;
    void mode;
    void load();
  });

  async function confirm() {
    if (!preview || busy) return;
    busy = true;
    try {
      const { rpc } = app.kernel;
      if (mode === 'write') {
        const restore = app.overlays.find((o) => replaces.includes(o.id));
        const r = await rpc.call('config.write', {
          patch,
          base_generation: preview.base_generation,
          connection_policy,
          replaces_overlays: replaces,
          ...(expected?.file.path && { base_path: expected.file.path }),
        });
        app.toast(
          tr(
            '已写进配置文件并应用',
            'Saved to the configuration file and applied',
            'Записано в файл конфигурации и применено',
          ),
          'info',
          !expected ? undefined : { before: expected.generation, made: r.generation, restore },
        );
        await ondone?.(r.generation);
      } else {
        const r = await rpc.call('overlay.add', {
          patch,
          base_generation: preview.base_generation,
          expires_in_ms: expires,
          note: note || null,
          connection_policy,
        });
        app.toast(
          tr('已临时应用$1', 'Applied temporarily: $1', 'Применено временно: $1', expiryLabel(expires)),
          'info',
          !expected ? undefined : { remove: r.id, made: r.generation },
        );
        await ondone?.(r.generation);
      }
    } catch (e) {
      explainError(e);
      if (e instanceof RpcError && e.code === ErrorCode.GenerationConflict) await load();
    } finally {
      busy = false;
    }
  }

  let changes = $derived(preview ? describePlan(preview.diff) || describeOps(ops) : '');
  let canWrite = $derived(!!app.config?.file.path && app.config.file.from_file);
</script>

<div class="review">
  {#if mode === 'write' && !canWrite}
    <p class="warn" role="alert">
      <Icon name="warning" />
      {app.config?.file.path
        ? tr(
            '生效的配置和文件不一致，先在配置页重新读入配置文件',
            'The active configuration differs from the file. Reload it under Configuration first.',
            'Действующая конфигурация отличается от файла. Сначала перечитайте файл в разделе «Конфигурация».',
          )
        : tr(
            '内核没有从文件读配置，没有可写的文件',
            'The core did not load a configuration file. No file is available to write.',
            'Ядро запущено без файла конфигурации. Запись недоступна.',
          )}
    </p>
  {:else if problem}
    <div class="warn" role="alert">
      <Icon name="warning" />
      <div>
        <p>{problem}</p>
        {#each diagnostics as d, i (i)}
          <p class="diag num" title={d.message}>
            {tr(
              '第 $1 行第 $2 列$3：$4',
              'Line $1, column $2$3: $4',
              'Строка $1, столбец $2$3: $4',
              d.line,
              d.column,
              d.path ? tr('（$1）', ' ($1)', ' ($1)', d.path) : '',
              said(d),
            )}
          </p>
        {/each}
      </div>
    </div>
  {:else if !preview}
    <p class="muted">{tr('正在检查…', 'Checking…', 'Проверка…')}</p>
  {:else}
    <p class="what">{changes || tr('没有实际变化', 'No effective changes', 'Изменений нет')}</p>
    {#if mode === 'write' && preview.file != null}
      <ConfigDiff {before} after={preview.file} context={2} />
    {/if}
    <dl class="impact num">
      <div>
        <dt>{tr('需要重建', 'Rebuild required', 'Нужно пересоздать')}</dt>
        <dd>
          {preview.rebuilt?.length
            ? preview.rebuilt.map((r) => `${kindLabel(r.kind)} ${r.name}`).join(tr('、', ', ', ', '))
            : tr('无', 'None', 'Нет')}
        </dd>
      </div>
      <div>
        <dt>{tr('受影响的连接', 'Affected connections', 'Затронутые подключения')}</dt>
        <dd>
          {preview.affected_flows ? tr('$1 条', '$1', '$1', preview.affected_flows) : tr('无', 'None', 'Нет')}
        </dd>
      </div>
    </dl>
    {#if preview.invalidated?.length}
      <p class="warn">
        <Icon name="warning" />
        {tr(
          '$1 条临时修改会因此失效：$2',
          'Temporary changes that will become invalid ($1): $2',
          'Временные изменения, которые утратят силу ($1): $2',
          preview.invalidated.length,
          preview.invalidated.map((i) => i.reason).join(tr('；', '; ', '; ')),
        )}
      </p>
    {/if}
  {/if}
  <div class="actions">
    {#if ondiscard}
      <Button variant="ghost" disabled={busy} onclick={ondiscard}>
        {tr('不保存', 'Don’t save', 'Не сохранять')}
      </Button>
      <Button disabled={busy} onclick={oncancel}>
        {tr('继续编辑', 'Keep editing', 'Продолжить правку')}
      </Button>
    {/if}
    <Button
      variant="primary"
      onclick={confirm}
      disabled={busy ||
        !preview ||
        (mode === 'write' ? !canWrite || !app.can('config.write') : !app.can('overlay.add'))}
    >
      {busy
        ? tr('正在应用…', 'Applying…', 'Применение…')
        : ondiscard && mode === 'write'
          ? tr('保存', 'Save', 'Сохранить')
          : mode === 'write'
            ? tr('确认写进配置文件', 'Confirm saving to file', 'Подтвердить запись в файл')
            : tr('确认临时应用', 'Confirm temporary change', 'Подтвердить временное изменение')}
    </Button>
    {#if mode === 'overlay'}<ExpirySelect bind:value={expires} disabled={busy} />{/if}
    {#if !ondiscard}<Button disabled={busy} variant="ghost" onclick={() => oncancel?.()}>
        {tr('返回', 'Back', 'Назад')}
      </Button>{/if}
  </div>
  {#if mode === 'write' && !ondiscard}
    <span class="hint">
      {tr(
        '只改这几行，别处的注释和格式不动。',
        'Only these lines will change. Other comments and formatting are preserved.',
        'Изменятся только эти строки. Остальные комментарии и форматирование сохранятся.',
      )}
    </span>
  {/if}
</div>

<style>
  .review {
    display: flex;
    flex-direction: column;
    gap: 10px;
    min-width: 0;
  }
  .what {
    margin: 0;
    font-size: var(--fs-13);
    color: var(--t1);
  }
  .muted,
  .hint {
    margin: 0;
    font-size: var(--fs-12);
    color: var(--t4);
  }
  .impact {
    margin: 0;
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto;
    gap: 6px 12px;
    font-size: var(--fs-12);
  }
  .impact div {
    display: contents;
  }
  .impact dt {
    color: var(--t3);
  }
  .impact dd {
    margin: 0;
    text-align: right;
    color: var(--t2);
  }
  .warn {
    margin: 0;
    display: flex;
    gap: 8px;
    align-items: flex-start;
    padding: 8px 10px;
    border-radius: var(--r-control);
    background: var(--reject-tint);
    color: var(--reject);
    font-size: var(--fs-12);
    line-height: 18px;
  }
  .warn p {
    margin: 0;
  }
  .diag {
    color: var(--t2);
  }
  .actions {
    display: flex;
    gap: 8px;
    flex-wrap: wrap;
  }
</style>
