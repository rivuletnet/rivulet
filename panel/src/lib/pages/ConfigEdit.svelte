<script lang="ts">
  import { plural, tr } from '../locale';

  import { WORDS, lineNumber } from '../words';
  // Editing the configuration file: as text (CodeMirror, loaded on demand) or as a form
  // over the same text. Changes are checked here at once and by the kernel after a pause.
  // Writing sends the whole text, written as typed; a temporary modification turns the edit
  // into patch operations instead. When the file changed underneath, the user chooses between
  // loading the new file and writing only their edit, as a patch.
  import { ErrorCode, RpcError } from '../api/rpc';
  import type { ConfigDiagnostic, Preview } from '../api/schema.gen';
  import Button from '../components/Button.svelte';
  import Card from '../components/Card.svelte';
  import ConfigDiff from '../components/ConfigDiff.svelte';
  import ConfigForm from '../components/ConfigForm.svelte';
  import Icon from '../components/Icon.svelte';
  import PageHeader from '../components/PageHeader.svelte';
  import Segmented from '../components/Segmented.svelte';
  import Tag from '../components/Tag.svelte';
  import { checkLocally, kernelProblems, type Problem } from '../config-check';
  import { endpoints } from '../config-model';
  import { noun as componentNoun } from '../history';
  import { parse, toValue } from '../jsonc';
  import { derivePatch } from '../patch';
  import ExpirySelect, { DEFAULT_EXPIRY, expiryLabel } from '../components/ExpirySelect.svelte';
  import { SchemaIndex } from '../schema';
  import { useApp } from '../stores/context';
  import { href, router } from '../stores/router.svelte';

  const app = useApp();
  /** What the kernel shows instead of a hidden value over HTTP. */
  const PLACEHOLDER = '(redacted)';

  let view = $derived<'text' | 'form'>(router.param === 'form' ? 'form' : 'text');
  type Source = { path: string; generation: number; text: string };
  let current = $derived.by((): Source | null => {
    const file = app.config?.file;
    if (!app.config || !file?.path || file.text == null) return null;
    return { path: file.path, generation: app.config.generation, text: file.text };
  });
  const same = (a: Source | null, b: Source | null) =>
    a?.path === b?.path && a?.generation === b?.generation && a?.text === b?.text;

  let base = $state.raw<Source | null>(null);
  let patchFor = $state.raw<Source | null>(null);
  let text = $state('');
  let dirty = $derived(base !== null && text !== base.text);
  let switched = $derived(dirty && base?.path !== current?.path);
  let stale = $derived(dirty && !same(base, current));
  let byPatch = $derived(stale && !switched && same(patchFor, current));
  let undecided = $derived(stale && !byPatch);
  let busy = $state(false);
  let failure = $state('');
  // Do not replace a confirmed save with the previous file while its update is in flight.
  let beforeSave = $state.raw<Source | null>(null);
  $effect(() => {
    if (patchFor && !same(patchFor, current)) patchFor = null;
    if (beforeSave && !same(beforeSave, current)) beforeSave = null;
    if (current && !busy && !dirty && !beforeSave && !same(base, current)) reload();
  });
  function reload() {
    if (busy || !current) return;
    patchFor = null;
    failure = '';
    base = current;
    text = current.text;
  }

  let schema = $state<SchemaIndex | null>(null);
  $effect(() => {
    app.schema().then(
      (s) => (schema = new SchemaIndex(s as Record<string, unknown>)),
      () => (schema = null),
    );
  });

  let local = $derived(checkLocally(text, schema));
  let baseValue = $derived(base === null ? undefined : toValue(parse(base.text).root));
  let patchPlan = $derived(local.value !== undefined && dirty ? derivePatch(baseValue, local.value) : null);
  let expires = $state<number | null>(DEFAULT_EXPIRY);
  let placeholders = $derived(text.includes(PLACEHOLDER));

  // The kernel's check and the file it would write, after a pause in typing.
  let kernel = $state<{
    text: string;
    preview: Preview | null;
    problems: Problem[];
    file: string | null;
    failure: string;
  } | null>(null);
  let checking = $state(false);
  $effect(() => {
    const t = text;
    const target = current;
    const ok = !local.problems.length && dirty && !undecided && !beforeSave;
    const ops = patchPlan?.ops ?? [];
    const patchOnly = byPatch;
    kernel = null;
    if (!ok || !target) {
      checking = false;
      return;
    }
    checking = true;
    let cancelled = false;
    const timer = setTimeout(async () => {
      const { rpc } = app.kernel;
      let preview: Preview | null = null;
      let problems: Problem[] = [];
      let file: string | null = null;
      let failure = '';
      // What will be written, checked as the kernel will write it: the whole text, or the
      // edit as a patch onto the file as it is now.
      try {
        preview = await rpc.call(
          'config.plan',
          patchOnly
            ? { patch: JSON.stringify(ops), target: 'write', file: true }
            : { config: t, target: 'write' },
        );
        file = preview.file ?? (patchOnly ? null : t);
      } catch (e) {
        if (e instanceof RpcError && e.code === ErrorCode.InvalidConfig) {
          problems = kernelProblems(
            t,
            (e.data as { diagnostics?: ConfigDiagnostic[] } | undefined)?.diagnostics ?? [],
            patchOnly,
          );
          if (!problems.length) failure = e.message;
        } else failure = e instanceof Error ? e.message : String(e);
      }
      if (cancelled || t !== text || !same(target, current) || patchOnly !== byPatch) return;
      if (preview && preview.base_generation !== target.generation) {
        failure = tr(
          '检查期间版本已变，请等待最新配置再试',
          'Version changed during validation. Wait for the latest configuration and retry.',
          'Во время проверки версия изменилась. Дождитесь обновления и повторите попытку.',
        );
        preview = null;
        file = null;
      }
      kernel = { text: t, preview, problems, file, failure };
      checking = false;
    }, 700);
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  });

  let problems = $derived([...local.problems, ...(kernel?.text === text ? kernel.problems : [])]);
  let preview = $derived(kernel?.text === text ? kernel.preview : null);
  let blocked = $derived(
    problems.length > 0 ||
      !dirty ||
      checking ||
      !preview ||
      undecided ||
      !!beforeSave ||
      preview.base_generation !== current?.generation,
  );
  function writeOnlyEdit() {
    if (!switched && !busy) patchFor = current;
  }
  /** Why the edit cannot be a temporary modification, which only takes a patch. */
  let noOverlay = $derived(
    patchPlan?.unsupported.length
      ? tr(
          '$1 的改动只能写进文件，不能临时应用',
          'Changes to $1 must be saved to the file and cannot be temporary',
          'Изменения в $1 нужно записать в файл. Их нельзя применить временно',
          patchPlan.unsupported.join(tr('、', ', ', ', ')),
        )
      : '',
  );
  /** Why a write after the file changed cannot carry the whole edit. */
  let noPatchWrite = $derived(
    byPatch && patchPlan?.unsupported.length
      ? tr(
          '文件已经变了，$1 的改动没法只写改动部分；先载入最新的再改',
          'The file changed and edits to $1 cannot be applied separately. Load the latest version and edit again.',
          'Файл изменился, а правки в $1 нельзя внести отдельно. Загрузите последнюю версию и повторите правку.',
          patchPlan.unsupported.join(tr('、', ', ', ', ')),
        )
      : '',
  );
  let canWrite = $derived(!!app.config?.file.path && app.config.file.from_file);

  let reveal = $state<{ offset: number } | null>(null);

  type Named = { name?: string; type?: string };
  const typeOf = (config: unknown, name: string) => {
    const c = config as { nodes?: Named[]; groups?: Named[]; endpoints?: Named[] } | undefined;
    if (c?.groups?.some((g) => g.name === name))
      return c.groups.find((g) => g.name === name)?.type ?? 'selector';
    return [...(c?.nodes ?? []), ...(c?.endpoints ?? [])].find((o) => o.name === name)?.type;
  };
  const noun = (kind: string, name: string): string =>
    componentNoun(kind, typeOf(local.value, name) ?? typeOf(app.config?.config, name), app.catalog);
  let groups = $derived.by(() => {
    const out: Record<'added' | 'modified' | 'removed', string[]> = { added: [], modified: [], removed: [] };
    for (const c of preview?.diff.components ?? []) {
      out[c.change].push(`${noun(c.kind, c.name)} ${c.name}`);
    }
    const d = preview?.diff;
    if (d?.route_rules_changed) out.modified.push(tr('路由规则', 'Routing rules', 'Правила маршрутизации'));
    if (d?.route_settings_changed)
      out.modified.push(tr('路由设置', 'Routing settings', 'Настройки маршрутизации'));
    if (d?.dns_rules_changed) out.modified.push(tr('DNS 规则', 'DNS rules', 'Правила DNS'));
    if (d?.dns_settings_changed) out.modified.push(tr('DNS 设置', 'DNS settings', 'Настройки DNS'));
    return out;
  });

  async function apply(how: 'write' | 'overlay') {
    const source = byPatch ? patchFor : base;
    if (busy || blocked || !patchPlan || !source || !same(source, current)) return;
    if (how === 'write' ? !canWrite || noPatchWrite : noOverlay) return;
    const submitted = text;
    const written = kernel?.file;
    busy = true;
    failure = '';
    const patch = JSON.stringify(patchPlan.ops);
    const generation = source.generation;
    try {
      const { rpc } = app.kernel;
      const r =
        how === 'overlay'
          ? await rpc.call('overlay.add', {
              patch,
              note: tr('在配置文本里的修改', 'Configuration text edits', 'Правки текста конфигурации'),
              expires_in_ms: expires,
              base_generation: generation,
            })
          : byPatch
            ? await rpc.call('config.write', { patch, base_generation: generation, base_path: source.path })
            : await rpc.call('config.write', {
                config: submitted,
                base_generation: generation,
                base_path: source.path,
              });
      app.toast(
        how === 'write'
          ? tr(
              '已写进配置文件并应用',
              'Saved to the configuration file and applied',
              'Записано в файл конфигурации и применено',
            )
          : tr('已临时应用$1', 'Applied temporarily: $1', 'Применено временно: $1', expiryLabel(expires)),
      );
      patchFor = null;
      if (how === 'write' && written != null) {
        beforeSave = same(source, current) && r.generation !== generation ? source : null;
        base = { path: source.path, generation: r.generation, text: written };
        if (text === submitted) text = written;
      } else if (text === submitted && base) {
        text = base.text;
      }
    } catch (e) {
      if (e instanceof RpcError && [-32600, -32602, ErrorCode.Unsupported].includes(e.code)) {
        failure = tr(
          '内核不支持安全写入，请复制草稿，升级内核后重新载入。',
          'This core cannot save safely. Copy the draft, upgrade the core, then reload.',
          'Ядро не поддерживает безопасную запись. Скопируйте черновик, обновите ядро и перезагрузите страницу.',
        );
        return;
      }
      failure =
        e instanceof RpcError && e.code === ErrorCode.FileChanged
          ? tr(
              '配置文件在读入之后被别处改过，先在配置页重新读入',
              'The file changed on disk. Reload it under Configuration first.',
              'Файл изменился на диске. Перечитайте его в разделе «Конфигурация».',
            )
          : e instanceof RpcError && e.code === ErrorCode.GenerationConflict
            ? tr(
                '配置在你编辑时被改过了，先载入最新的再改',
                'Configuration changed during editing. Load the latest version and edit again.',
                'Конфигурация изменилась во время правки. Загрузите последнюю версию и повторите правку.',
              )
            : e instanceof RpcError && e.code === ErrorCode.InvalidConfig
              ? tr(
                  '内核检查没有通过，看左边标出的错误',
                  'The core rejected the changes. Check the highlighted errors.',
                  'Ядро отклонило изменения. Проверьте отмеченные ошибки.',
                )
              : e instanceof Error
                ? e.message
                : String(e);
    } finally {
      busy = false;
    }
  }

  let tags = $derived({
    outbounds: [...app.outbounds, ...endpoints(app.config?.config, app.catalog)].map((o) => o.name),
    ruleSets: app.ruleSets.map((r) => r.name),
    inbounds: (app.info?.listeners ?? []).map((l) => l.name),
  });
  const Editor = import('../editor/ConfigEditor.svelte');
  let firstLine = $derived(problems[0]?.line ?? null);
  // Written as a patch, the changed parts take the kernel's layout.
  let reformatted = $derived(
    byPatch &&
      !!kernel?.file &&
      local.value !== undefined &&
      kernel.file.replace(/\s+/g, '') !== text.replace(/\s+/g, ''),
  );
</script>

<div class="page">
  <PageHeader
    title={tr('配置', 'Configuration', 'Конфигурация')}
    meta={dirty ? tr('已修改', 'Modified', 'Изменено') : ''}
  >
    {#snippet badges()}
      <Segmented
        label={tr('编辑方式', 'Editor mode', 'Режим редактора')}
        size="sm"
        value={view}
        onchange={(v) => router.go('config', v === 'form' ? 'form' : 'edit')}
        options={[
          { value: 'text', label: tr('文本', 'Text', 'Текст') },
          { value: 'form', label: tr('表单', 'Form', 'Форма') },
        ]}
      />
    {/snippet}
    {#snippet actions()}
      {#if dirty}<Button variant="ghost" onclick={reload} disabled={busy || !current}>
          {tr('还原', 'Reset', 'Сбросить')}
        </Button>{/if}
      <Button href={href('config')} variant="secondary" icon="chevron-left">
        {tr('返回', 'Back', 'Назад')}
      </Button>
    {/snippet}
  </PageHeader>

  {#if !current && !dirty}
    <Card>
      <p class="empty">
        {tr(
          '内核没有从文件读配置，没有可以编辑的配置文件。',
          'The core did not load a configuration file. No file is available to edit.',
          'Ядро запущено без файла конфигурации. Нет файла для правки.',
        )}
      </p>
    </Card>
  {:else}
    {#if switched}
      <div class="stale" role="alert">
        <Icon name="warning" />
        <span class="stale-text">
          {tr(
            '当前配置已变。草稿属于 $1，不能将它应用到另一份配置。',
            'The active configuration changed. This draft belongs to $1 and cannot be applied to another configuration.',
            'Текущая конфигурация изменилась. Черновик относится к $1 и неприменим к другой конфигурации.',
            base?.path,
          )}
        </span>
        {#if current}
          <Button size="sm" onclick={reload} disabled={busy}>
            {tr(
              '放弃草稿并载入当前配置',
              'Discard draft and load current configuration',
              'Отбросить черновик и загрузить текущую конфигурацию',
            )}
          </Button>
        {/if}
      </div>
    {:else if undecided}
      <div class="stale" role="alert">
        <Icon name="warning" />
        <span class="stale-text">
          {tr(
            '配置文件或版本在你编辑时变了。整份写入会盖掉那边的修改，先选一种做法：',
            'The file or version changed during editing. Saving the full file would overwrite those changes. Choose how to proceed.',
            'Файл или версия изменились во время правки. Полная запись затрёт чужие изменения. Выберите действие.',
          )}
        </span>
        <span class="stale-actions">
          <Button size="sm" onclick={reload}>
            {tr('载入最新的内容', 'Load latest version', 'Загрузить последнюю версию')}
          </Button>
          <Button size="sm" onclick={writeOnlyEdit} disabled={!!patchPlan?.unsupported.length}>
            {tr('只写入自己的改动', 'Save only my edits', 'Записать только мои изменения')}
          </Button>
        </span>
        <span class="stale-hint">
          {tr(
            '载入最新的内容会放弃你的修改。只写入自己的改动是把你改的部分写到最新的文件上，改动部分按内核的格式写。$1',
            'Loading the latest version discards your edits. Saving only your edits applies them to the latest file using the core’s formatting.$1',
            'Загрузка последней версии отменит ваши изменения. При записи только ваших изменений ядро внесёт их в последний файл в своём формате.$1',
            patchPlan?.unsupported.length
              ? tr(
                  '$1 的改动没法只写改动部分，只能载入最新的再改。',
                  'Changes to $1 cannot be saved separately. Load the latest version and edit again.',
                  'Изменения в $1 нельзя записать отдельно. Загрузите последнюю версию и повторите правку.',
                  patchPlan.unsupported.join(tr('、', ', ', ', ')),
                )
              : '',
          )}
        </span>
      </div>
    {:else if byPatch && dirty}
      <p class="stale stale-chosen" role="status">
        <Icon name="warning" />
        {tr(
          '配置文件在你编辑时变了，写进文件时只写你改的部分。',
          'The configuration file changed while you were editing. Only your edits will be written.',
          'Файл конфигурации изменился во время правки. Запишутся только ваши изменения.',
        )}
        <button type="button" onclick={reload}>
          {tr('放弃修改，载入最新的', 'Discard edits and load latest', 'Отбросить изменения и обновить')}
        </button>
      </p>
    {/if}
    <div class="split">
      <Card flush label={tr('配置文件', 'Configuration file', 'Файл конфигурации')}>
        <div class="etabs">
          <span class="path mono ellipsis">{base?.path ?? ''}</span>
          <span class="grow"></span>
          {#if problems.length}
            <Tag tone="reject" size="xs">
              {plural(problems.length, '个错误', ['error', 'errors'], ['ошибка', 'ошибки', 'ошибок'])}
            </Tag>
          {:else if checking}
            <Tag size="xs">{tr('正在检查', 'Checking', 'Проверка')}</Tag>
          {:else if dirty && preview}
            <Tag tone="ok" size="xs">{tr('检查通过', 'Checks passed', 'Проверка пройдена')}</Tag>
          {/if}
        </div>
        {#if view === 'text'}
          {#await Editor}
            <p class="empty">{tr('正在载入编辑器…', 'Loading editor…', 'Загрузка редактора…')}</p>
          {:then mod}
            <mod.default {text} {problems} {schema} {tags} {reveal} onchange={(t: string) => (text = t)} />
          {:catch}
            <p class="empty">
              {tr(
                '编辑器载入失败，刷新页面再试',
                'Could not load the editor. Refresh to retry.',
                'Не удалось загрузить редактор. Обновите страницу.',
              )}
            </p>
          {/await}
        {:else}
          <ConfigForm bind:text {schema} catalog={app.catalog} {problems} />
        {/if}
      </Card>

      <Card label={tr('应用之前', 'Before applying', 'Перед применением')}>
        <div class="check">
          <h2>{tr('应用之前', 'Before applying', 'Перед применением')}</h2>
          <dl class="kv num">
            <dt>{tr('检查', 'Check', 'Проверка')}</dt>
            <dd>
              {#if !dirty}
                <span class="muted">{tr('还没有修改', 'No changes yet', 'Изменений пока нет')}</span>
              {:else if problems.length}
                <button
                  type="button"
                  class="bad"
                  onclick={() => (reveal = { offset: problems[0]?.from ?? 0 })}
                >
                  {tr(
                    '$1 个错误，第 $2 行',
                    'Errors: $1, line $2',
                    'Ошибок: $1, строка $2',
                    problems.length,
                    firstLine,
                  )}
                </button>
              {:else if undecided}
                <span class="muted">
                  {tr(
                    '请先确认当前配置',
                    'Confirm the current configuration first',
                    'Сначала подтвердите текущую конфигурацию',
                  )}
                </span>
              {:else if checking || !preview}
                <span class="muted">
                  {kernel?.failure
                    ? tr('检查失败：$1', 'Check failed: $1', 'Ошибка проверки: $1', kernel.failure)
                    : tr('正在请内核检查…', 'Checking with the core…', 'Проверка в ядре…')}
                </span>
              {:else}
                <span class="ok">{tr('通过', 'Passed', 'Успешно')}</span>
              {/if}
            </dd>
            {#if preview}
              <dt>{WORDS.added}</dt>
              <dd>{groups.added.join(tr('、', ', ', ', ')) || tr('无', 'None', 'Нет')}</dd>
              <dt>{tr('修改', 'Edit', 'Изменить')}</dt>
              <dd>{groups.modified.join(tr('、', ', ', ', ')) || tr('无', 'None', 'Нет')}</dd>
              {#if groups.removed.length}
                <dt>{tr('删除', 'Delete', 'Удалить')}</dt>
                <dd>{groups.removed.join(tr('、', ', ', ', '))}</dd>
              {/if}
              <dt>{tr('需要重建', 'Rebuild required', 'Нужно пересоздать')}</dt>
              <dd>
                {preview.rebuilt?.length
                  ? preview.rebuilt.map((r) => r.name).join(tr('、', ', ', ', '))
                  : tr('无', 'None', 'Нет')}
              </dd>
              <dt>{tr('受影响的连接', 'Affected connections', 'Затронутые подключения')}</dt>
              <dd>
                {preview.affected_flows
                  ? tr('$1 条', '$1', '$1', preview.affected_flows)
                  : tr('无', 'None', 'Нет')}
              </dd>
            {/if}
          </dl>
          {#if problems.length}
            <ul class="problems">
              {#each problems.slice(0, 6) as p, i (i)}
                <li>
                  <button type="button" onclick={() => (reveal = { offset: p.from })}>
                    <span class="num">{lineNumber(p.line)}</span>
                    {p.source === 'kernel' ? tr('内核：$1', 'Core: $1', 'Ядро: $1', p.message) : p.message}
                    {#if p.message.includes(PLACEHOLDER)}
                      <span class="explain">
                        {tr(
                          '这个隐去的值在当前配置里找不到原来的值（改了用户名、规则集的 tag 或地址，或者是新加的）：要写真实的值，密码哈希用',
                          'The original value is unavailable. The username, rule set tag or address changed, or this is a new field. Enter the actual value. Generate a password hash with',
                          'Исходное значение скрытого поля недоступно. Изменилось имя пользователя, тег или адрес набора правил либо поле новое. Введите настоящее значение. Для хеша пароля используйте',
                        )}
                        <code>rivulet passwd</code>
                        {tr('生成。', '.', '.')}
                      </span>
                    {/if}
                  </button>
                </li>
              {/each}
            </ul>
          {/if}
          {#if placeholders}
            <p class="note">
              {tr('文本里的', 'In this text,', 'В тексте')} <code>"(redacted)"</code>
              {tr('和', 'and', 'и')} <code>?(redacted)</code>
              {tr(
                '是内核隐去的值（账号的密码哈希、规则集地址里的参数）。原样留着，写入时内核会换回原来的值；改了账号的用户名、规则集的 tag 或地址时，原来的值对不上，要写真实的值。',
                'are redacted password hashes and rule set URL parameters. Leave them unchanged to restore the originals when saving. If you change the username, rule set tag or URL, enter the actual values.',
                'скрывают хеши паролей и параметры адресов наборов правил. Оставьте их как есть, чтобы при записи восстановить исходные значения. При смене имени пользователя, тега или адреса набора правил введите настоящие значения.',
              )}
            </p>
          {/if}
          {#if dirty && (noOverlay || noPatchWrite)}
            <p class="warn">{noPatchWrite || noOverlay}</p>
          {/if}
          {#if dirty && !undecided && kernel?.file != null && base !== null}
            <ConfigDiff before={current?.text ?? base.text} after={kernel.file} context={2} />
            {#if reformatted}
              <p class="hint">
                {tr(
                  '改动的部分按内核的格式写回：你在改动的组件或规则里新写的注释不会保留。',
                  'The core formats changed sections. New comments inside modified components or rules will be lost.',
                  'Ядро форматирует изменённые разделы. Новые комментарии в изменённых компонентах и правилах не сохранятся.',
                )}
              </p>
            {/if}
          {/if}
          {#if failure}<p class="warn" role="alert">{failure}</p>{/if}
          <div class="actions">
            <Button
              onclick={() => apply('overlay')}
              disabled={busy || blocked || !!noOverlay || !app.can('overlay.add')}
            >
              {tr('临时应用', 'Apply temporarily', 'Применить временно')}
            </Button>
            <ExpirySelect bind:value={expires} disabled={busy || blocked || !!noOverlay} />
            <span class="grow"></span>
            <Button
              variant="primary"
              onclick={() => apply('write')}
              disabled={busy ||
                blocked ||
                undecided ||
                !!noPatchWrite ||
                !canWrite ||
                !app.can('config.write')}
            >
              {tr('写进配置文件并应用', 'Save to file and apply', 'Записать в файл и применить')}
            </Button>
          </div>
          <span class="hint">
            {tr(
              '写进文件时文本原样保存，注释、缩进和字段顺序都是你写的样子。临时应用不写进文件，到时间自动撤销。$1',
              'Saving to the file preserves all text, comments, indentation and field order. Temporary changes do not modify the file and expire automatically.$1',
              'При записи сохраняются текст, комментарии, отступы и порядок полей. Временные изменения не затрагивают файл и отменяются автоматически.$1',
              problems.length
                ? tr(
                    '修好错误之后才能应用。',
                    'Fix the errors before applying.',
                    'Перед применением исправьте ошибки.',
                  )
                : '',
            )}
          </span>
        </div>
      </Card>
    </div>
  {/if}
</div>

<style>
  .page {
    display: flex;
    flex-direction: column;
    gap: 16px;
  }
  .split {
    display: grid;
    grid-template-columns: minmax(0, 1.35fr) minmax(0, 1fr);
    gap: 16px;
    align-items: start;
  }
  .split > :global(:last-child) {
    position: sticky;
    top: 16px;
  }
  .etabs {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 12px;
    border-bottom: 1px solid var(--line);
    min-width: 0;
  }
  .path {
    font-size: var(--fs-12);
    color: var(--t3);
  }
  .grow {
    flex: 1;
  }
  .empty {
    margin: 0;
    padding: 24px 16px;
    color: var(--t3);
    font-size: var(--fs-13);
  }
  .check {
    padding: 14px 0;
    display: flex;
    flex-direction: column;
    gap: 12px;
    min-width: 0;
  }
  .check h2 {
    margin: 0;
    font-size: var(--fs-14);
    font-weight: 600;
  }
  .kv {
    margin: 0;
    display: grid;
    grid-template-columns: auto minmax(0, 1fr);
    gap: 6px 12px;
    font-size: var(--fs-12);
  }
  .kv dt {
    color: var(--t3);
  }
  .kv dd {
    margin: 0;
    text-align: right;
    color: var(--t2);
    overflow-wrap: anywhere;
  }
  .muted {
    color: var(--t4);
  }
  .ok {
    color: var(--ok);
  }
  .bad {
    border: 0;
    background: none;
    padding: 0;
    color: var(--danger);
    font: inherit;
    cursor: pointer;
  }
  .problems {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .problems button {
    width: 100%;
    text-align: left;
    border: 0;
    border-left: 2px solid var(--danger);
    background: var(--danger-tint);
    color: var(--danger-text);
    font: inherit;
    font-size: var(--fs-12);
    padding: 4px 10px;
    cursor: pointer;
  }
  .problems .num {
    color: var(--t3);
    margin-right: 6px;
  }
  .warn {
    margin: 0;
    font-size: var(--fs-12);
    line-height: 18px;
    color: var(--reject);
  }
  .stale {
    margin: 0;
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
    padding: 8px 12px;
    border-radius: var(--r-control);
    background: var(--reject-tint);
    color: var(--reject);
    font-size: var(--fs-12);
  }
  .stale-text {
    flex: 1 1 280px;
  }
  .stale-actions {
    display: flex;
    gap: 8px;
  }
  .stale-hint {
    flex-basis: 100%;
    color: var(--t3);
  }
  .stale-chosen {
    background: var(--panel-raised);
    color: var(--t2);
  }
  .stale button {
    border: 0;
    background: none;
    padding: 0;
    color: var(--accent-text);
    font: inherit;
    cursor: pointer;
  }
  .note {
    margin: 0;
    font-size: var(--fs-12);
    line-height: 18px;
    color: var(--t3);
  }
  .note code,
  .explain code {
    font-family: var(--mono);
    font-size: var(--fs-11);
    color: var(--t2);
  }
  .explain {
    display: block;
    margin-top: 2px;
    color: var(--t2);
  }
  .actions {
    display: flex;
    gap: 8px;
    flex-wrap: wrap;
  }
  .hint {
    font-size: var(--fs-11);
    line-height: 16px;
    color: var(--t4);
  }
  @media (max-width: 900px) {
    .split {
      grid-template-columns: minmax(0, 1fr);
    }
    .split > :global(:last-child) {
      position: static;
    }
  }
</style>
