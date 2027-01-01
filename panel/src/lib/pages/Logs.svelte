<script lang="ts">
  import { tr } from '../locale';

  import { tick } from 'svelte';
  import { SvelteSet } from 'svelte/reactivity';
  import type { LogEntry, LogLevel } from '../api/schema.gen';
  import type { LogEvent } from '../log-events';
  import Button from '../components/Button.svelte';
  import Icon from '../components/Icon.svelte';
  import Menu from '../components/Menu.svelte';
  import PageHeader from '../components/PageHeader.svelte';
  import Segmented from '../components/Segmented.svelte';
  import { count, timeOfDay } from '../format';
  import {
    KINDS,
    LEVELS,
    copyText,
    dayRows,
    dayTitle,
    detailFields,
    eventText,
    fold,
    lineLast,
    linkHref,
    logEvent,
    rawLine,
    type LogLine,
  } from '../log-events';
  import { useApp } from '../stores/context';
  import { ui } from '../stores/ui.svelte';

  const app = useApp();

  const LABELS = LEVELS;
  const compact: Record<LogLevel, string> = {
    error: LABELS.error,
    warn: tr(LABELS.warn, 'Warn', 'Предупр.'),
    info: tr(LABELS.info, 'Info', 'Инфо'),
    debug: LABELS.debug,
    trace: tr(LABELS.trace, 'Trace', 'Трасс.'),
  };
  /** Kernel lines an opened row shows at most. */
  const RAW_SHOWN = 12;
  const LOG_LEVELS: LogLevel[] = ['error', 'warn', 'info', 'debug', 'trace'];
  const SHOWN = 2000;

  // Only levels the daemon keeps can be chosen; `null` follows what it keeps.
  let chosen = $state<LogLevel | null>(null);
  let kept = $derived(LOG_LEVELS.slice(0, LOG_LEVELS.indexOf(app.logLevel) + 1));
  let level = $derived<LogLevel>(chosen && kept.includes(chosen) ? chosen : app.logLevel);
  let loadingOlder = $state(false);

  let keepItems = $derived([
    ...LOG_LEVELS.map((l) => ({
      value: l,
      label: tr('$1及更严重的', '$1 and higher', '$1 и выше', LABELS[l]),
      detail:
        app.logDefault === l
          ? tr('启动时的级别', 'Startup level', 'Исходный уровень')
          : l === 'debug'
            ? tr('每条连接一行', 'One line per connection', 'Строка на подключение')
            : undefined,
      selected: app.logLevel === l,
    })),
    {
      value: 'default',
      label: tr('回到启动时的级别', 'Restore startup level', 'Вернуть исходный уровень'),
      detail: app.logDefault ? LABELS[app.logDefault] : undefined,
    },
  ]);

  async function changeKept(v: string) {
    await app.run(
      () => app.setLogLevel(v === 'default' ? null : (v as LogLevel)),
      tr('改日志级别失败', 'Could not change log level', 'Не удалось изменить уровень журнала'),
    );
  }

  async function older() {
    loadingOlder = true;
    await app.run(
      () => app.loadOlderLogs(),
      tr('读取更早的日志失败', 'Could not load earlier logs', 'Не удалось загрузить предыдущие записи'),
    );
    loadingOlder = false;
  }
  let filter = $state('');
  let paused = $state(false);
  let frozen = $state<typeof app.logs | null>(null);
  let follow = $state(true);
  let scroller: HTMLElement | undefined = $state();

  let source = $derived(frozen ?? app.logs);
  let q = $derived(filter.trim().toLowerCase());
  /** The kernel's lines as they are, one per line; otherwise each event as a sentence. */
  let raw = $state(false);
  let visible = $derived.by(() => {
    const max = LOG_LEVELS.indexOf(level);
    const out: [LogEntry, LogEvent][] = [];
    for (const e of source) {
      if (LOG_LEVELS.indexOf(e.level) > max) continue;
      const event = app.namedNetworks(logEvent(e));
      if (q && !e.message.toLowerCase().includes(q) && !eventText(event).toLowerCase().includes(q)) continue;
      out.push([e, event]);
      if (out.length >= SHOWN) break;
    }
    return out.reverse();
  });
  let rows = $derived(raw ? [] : dayRows(fold(visible), app.now));
  /** Opened rows, by their first entry. */
  const opened = new SvelteSet<number>();
  function toggle(line: LogLine) {
    const id = line.entries[0]?.seq ?? 0;
    if (!opened.delete(id)) opened.add(id);
  }
  async function copy(line: LogLine) {
    try {
      await navigator.clipboard.writeText(copyText(line));
      app.toast(tr('已复制', 'Copied', 'Скопировано'));
    } catch {
      app.toast(
        tr(
          '浏览器不允许复制，请手动选中',
          'The browser blocked copying. Select the text manually.',
          'Браузер заблокировал копирование. Выделите текст вручную.',
        ),
        'danger',
      );
    }
  }
  let newest = $derived(visible.at(-1)?.[0].seq ?? 0);
  let unseen = $state(0);
  let lastSeen = 0;

  // Keep the newest line in view unless the reader scrolled up.
  $effect(() => {
    const n = newest;
    if (!scroller) return;
    if (follow) {
      lastSeen = n;
      unseen = 0;
      void tick().then(() => scroller && (scroller.scrollTop = scroller.scrollHeight));
    } else {
      unseen = visible.filter(([e]) => e.seq > lastSeen).length;
    }
  });

  function onscroll() {
    if (!scroller) return;
    const atBottom = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 24;
    if (atBottom !== follow) follow = atBottom;
    if (atBottom) {
      lastSeen = newest;
      unseen = 0;
    }
  }

  function jump() {
    follow = true;
    if (scroller) scroller.scrollTop = scroller.scrollHeight;
  }

  function togglePause() {
    paused = !paused;
    frozen = paused ? [...app.logs] : null;
  }
</script>

{#snippet eventRow(line: LogLine)}
  {@const last = lineLast(line)}
  {@const first = line.entries[0] ?? last}
  {@const open = opened.has(first.seq)}
  <div class="ev {last.level}" class:open class:other={line.event.kind === 'other'}>
    <div
      class="ev-main"
      role="button"
      tabindex="0"
      aria-expanded={open}
      onclick={() => toggle(line)}
      onkeydown={(e) => {
        if (e.key === 'Enter' || e.key === ' ') {
          e.preventDefault();
          toggle(line);
        }
      }}
    >
      <span class="t num">{timeOfDay(last.time_ms)}</span>
      <span class="mark" title={KINDS[line.event.kind].title}>
        <Icon name={KINDS[line.event.kind].icon} size={14} />
      </span>
      <span class="sentence">
        {#each line.event.parts as part, i (i)}
          {#if typeof part === 'string'}{part}{:else}
            {@const to = linkHref(part.link)}
            {#if to}<a href={to} onclick={(e) => e.stopPropagation()}>{part.text}</a>{:else}<span
                class="name"
              >
                {part.text}
              </span>{/if}
          {/if}
        {/each}
        {#if line.entries.length > 1}
          <span
            class="times num"
            title={tr(
              '从 $1 起 $2 次',
              '$2 occurrences since $1',
              'С $1, повторов: $2',
              timeOfDay(first.time_ms),
              line.entries.length,
            )}
          >
            ×{line.entries.length}
          </span>
        {/if}
      </span>
      <span class="chev"><Icon name="chevron-right" size={12} /></span>
    </div>
    {#if open}
      <div class="detail">
        <div class="raw mono">
          {#if line.entries.length > RAW_SHOWN}
            <div class="earlier">
              {tr(
                '还有 $1 条更早的',
                'Earlier entries: $1',
                'Предыдущих записей: $1',
                line.entries.length - RAW_SHOWN,
              )}
            </div>
          {/if}
          {#each line.entries.slice(-RAW_SHOWN) as e (e.seq)}<div>{rawLine(e)}</div>{/each}
        </div>
        <dl class="fields">
          {#each detailFields(line) as x, i (i)}
            <dt>{x.label}</dt>
            <dd>{x.value}</dd>
          {/each}
        </dl>
        <Button size="sm" variant="ghost" icon="copy" onclick={() => void copy(line)}>
          {tr('拷贝', 'Copy', 'Копировать')}
        </Button>
      </div>
    {/if}
  </div>
{/snippet}

<div class="page">
  <PageHeader title={tr('日志', 'Logs', 'Журнал')}>
    {#snippet actions()}
      {#if kept.length > 1}
        <Segmented
          label={tr('最低级别', 'Minimum level', 'Мин. уровень')}
          value={level}
          full={ui.phone}
          options={kept.map((l) => ({
            value: l,
            label: ui.phone ? compact[l] : LABELS[l],
            accessible: LABELS[l],
          }))}
          onchange={(l) => (chosen = l)}
        />
      {/if}
      <label class="filter">
        <Icon name="search" />
        <span class="sr-only">{tr('筛选日志', 'Filter logs', 'Фильтр журнала')}</span>
        <input
          type="search"
          bind:value={filter}
          placeholder={tr('筛选内容', 'Filter text', 'Текст фильтра')}
        />
      </label>
      <button type="button" class="raw-toggle" aria-pressed={raw} onclick={() => (raw = !raw)}>
        {tr('原始', 'Raw', 'Исходный')}
      </button>
      <Button icon={paused ? 'play' : 'pause'} onclick={togglePause}>
        {paused ? tr('继续', 'Resume', 'Продолжить') : tr('暂停', 'Pause', 'Пауза')}
      </Button>
    {/snippet}
  </PageHeader>

  <section class="log-card" aria-label={tr('日志', 'Logs', 'Журнал')}>
    <div class="log-head num">
      <span>
        {tr(
          '$1 条$2',
          '$1$2',
          '$1$2',
          count(visible.length),
          visible.length >= SHOWN
            ? tr('（最近 $1 条）', ' (latest $1)', ' (последние $1)', count(SHOWN))
            : '',
        )}
      </span>
      <Menu
        label={tr('内核保留的日志级别', 'Log level retained by the core', 'Уровень записей в ядре')}
        heading={tr(
          '内核保留哪些日志（重启后回到启动时的级别）',
          'Logs retained by the core (resets to startup level on restart)',
          'Уровень записей в ядре (сбрасывается при перезапуске)',
        )}
        items={keepItems}
        onselect={(v) => void changeKept(v)}
      >
        {#snippet trigger({ toggle, open, id })}
          <button
            type="button"
            class="keep"
            onclick={toggle}
            aria-haspopup="menu"
            aria-expanded={open}
            aria-controls={id}
            disabled={!app.can('logs.set_level')}
            title={app.can('logs.set_level')
              ? undefined
              : tr(
                  '这个账号不能改日志级别',
                  'This account cannot change the log level',
                  'Нет прав на смену уровня журнала',
                )}
          >
            {tr('内核保留：$1', 'Core retains: $1', 'Хранить: $1', LABELS[app.logLevel])}<Icon
              name="chevron-up-down"
            />
          </button>
        {/snippet}
      </Menu>
    </div>
    <div
      class="scroller"
      class:mono={raw}
      bind:this={scroller}
      {onscroll}
      role="log"
      aria-live={paused ? 'off' : 'polite'}
    >
      {#if app.olderLogs && !paused && visible.length}
        <div class="older">
          <Button size="sm" variant="ghost" onclick={older} disabled={loadingOlder}>
            {loadingOlder
              ? tr('正在读取…', 'Loading…', 'Загрузка…')
              : tr('读取更早的', 'Load earlier', 'Загрузить ещё')}
          </Button>
        </div>
      {/if}
      {#if raw}
        {#each visible as [e] (e.seq)}
          <div class="line {e.level}">
            <span class="t num">{timeOfDay(e.time_ms, true)}</span>
            <span class="lv">{LABELS[e.level]}</span>
            <span class="msg">{e.message}</span>
          </div>
        {/each}
      {:else}
        {#each rows as row (row.kind === 'day' ? `d${row.day}` : `l${row.line.entries[0]?.seq}`)}
          {#if row.kind === 'day'}
            <div class="day">{dayTitle(row.day, app.now)}</div>
          {:else}
            {@render eventRow(row.line)}
          {/if}
        {/each}
      {/if}
      {#if !visible.length}
        <p class="none">
          {q
            ? tr('没有符合筛选的日志', 'No matching logs', 'Нет записей по фильтру')
            : tr('还没有日志', 'No logs yet', 'Записей пока нет')}
        </p>
      {/if}
    </div>
    {#if !follow && unseen > 0}
      <button type="button" class="jump num" onclick={jump}>
        <Icon name="arrow-down" />{tr('$1 条新日志', 'New entries: $1', 'Новых записей: $1', unseen)}
      </button>
    {/if}
  </section>
</div>

<style>
  .page {
    display: flex;
    flex-direction: column;
    gap: 16px;
    height: calc(100vh - 52px);
    height: calc(100dvh - 52px);
  }
  .filter {
    display: flex;
    align-items: center;
    gap: 8px;
    height: var(--h-button);
    padding: 0 10px;
    border-radius: var(--r-control);
    border: 1px solid var(--panel-border);
    background: var(--panel-card);
    color: var(--t3);
  }
  .filter:focus-within {
    border-color: var(--accent);
  }
  .filter input {
    width: 140px;
    border: 0;
    outline: 0;
    background: transparent;
    color: var(--t1);
    font-size: var(--fs-12);
  }
  .filter input::placeholder {
    color: var(--t4);
  }
  .log-card {
    position: relative;
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
    border-radius: var(--r-card);
    background: var(--panel-card);
    border: 1px solid var(--line);
    overflow: hidden;
  }
  .log-head {
    display: flex;
    justify-content: space-between;
    align-items: center;
    height: 40px;
    padding: 0 16px;
    border-bottom: 1px solid var(--line);
    font-size: var(--fs-12);
    color: var(--t4);
  }
  .scroller {
    flex: 1;
    min-height: 0;
    overflow: auto;
    padding: 6px 0;
    font-size: var(--fs-12);
    line-height: 18px;
  }
  .line {
    display: grid;
    grid-template-columns: 96px max-content minmax(0, 1fr);
    column-gap: 12px;
    align-items: start;
    min-height: 24px;
    padding: 3px 16px;
  }
  .line:hover {
    background: var(--panel-hover);
  }
  .t {
    color: var(--t4);
  }
  .lv {
    font-family: var(--font);
    color: var(--t3);
  }
  .keep {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    height: var(--h-small);
    padding: 0 6px 0 8px;
    border: 0;
    border-radius: var(--r-small);
    background: var(--panel-raised2);
    color: var(--t2);
    font-size: var(--fs-12);
  }
  .keep:hover:not(:disabled) {
    background: var(--panel-selected);
    color: var(--t1);
  }
  .keep:disabled {
    opacity: 0.45;
  }
  .older {
    display: flex;
    justify-content: center;
    padding: 2px 0 6px;
    font-family: var(--font);
  }
  .msg {
    color: var(--t2);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .error .lv,
  .error .msg {
    color: var(--danger);
  }
  .warn .lv {
    color: var(--reject);
  }
  .debug .msg,
  .trace .msg {
    color: var(--t3);
  }
  .debug .lv,
  .trace .lv {
    color: var(--t4);
  }
  .error {
    background: var(--danger-tint-weak);
  }
  .day {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 10px 16px 4px;
    font-size: var(--fs-11);
    font-weight: 600;
    color: var(--t3);
  }
  .day::after {
    content: '';
    flex: 1;
    height: 1px;
    background: var(--line);
  }
  .ev.open {
    background: var(--panel-hover);
  }
  .ev-main {
    display: grid;
    grid-template-columns: 58px 16px minmax(0, 1fr) 12px;
    column-gap: 10px;
    align-items: baseline;
    padding: 4px 16px;
    font-size: var(--fs-13);
    line-height: 20px;
    cursor: pointer;
    outline-offset: -2px;
  }
  .ev-main:hover {
    background: var(--panel-hover);
  }
  .ev .t {
    font-size: var(--fs-12);
  }
  /* On the first line of a sentence that wraps. */
  .mark {
    display: inline-flex;
    align-self: start;
    align-items: center;
    height: 20px;
    justify-content: center;
    color: var(--t4);
  }
  .error .mark {
    color: var(--danger);
  }
  .warn .mark {
    color: var(--reject);
  }
  .sentence {
    min-width: 0;
    color: var(--t1);
    overflow-wrap: anywhere;
  }
  .other .sentence {
    color: var(--t3);
  }
  .sentence a {
    color: var(--accent-text);
    text-decoration: none;
  }
  .sentence a:hover {
    text-decoration: underline;
  }
  .times {
    display: inline-block;
    margin-left: 8px;
    padding: 0 6px;
    border-radius: 8px;
    background: var(--fill);
    font-size: var(--fs-11);
    line-height: 16px;
    font-weight: 500;
    color: var(--t3);
  }
  .chev {
    display: inline-flex;
    align-self: start;
    align-items: center;
    height: 20px;
    color: var(--t4);
    opacity: 0;
    transition: transform 0.12s;
  }
  .ev-main:hover .chev,
  .open .chev {
    opacity: 1;
  }
  .open .chev {
    transform: rotate(90deg);
  }
  .detail {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 8px;
    padding: 2px 16px 10px 110px;
  }
  .raw {
    align-self: stretch;
    padding: 8px;
    border-radius: var(--r-small);
    background: var(--panel-raised);
    font-size: var(--fs-11);
    line-height: 17px;
    color: var(--t2);
    overflow-wrap: anywhere;
    user-select: text;
  }
  .raw > div {
    white-space: pre-wrap;
  }
  .earlier {
    color: var(--t4);
  }
  .fields {
    display: grid;
    grid-template-columns: auto minmax(0, 1fr);
    gap: 3px 14px;
    margin: 0;
    font-size: var(--fs-12);
  }
  .fields dt {
    color: var(--t3);
  }
  .fields dd {
    margin: 0;
    color: var(--t1);
    overflow-wrap: anywhere;
    user-select: text;
  }
  .raw-toggle {
    height: var(--h-button);
    padding: 0 12px;
    border-radius: var(--r-control);
    border: 1px solid var(--panel-border);
    background: var(--panel-card);
    color: var(--t3);
    font-size: var(--fs-12);
  }
  .raw-toggle:hover {
    color: var(--t1);
  }
  .raw-toggle[aria-pressed='true'] {
    background: var(--accent-tint);
    border-color: var(--accent-border);
    color: var(--accent-text);
    font-weight: 500;
  }
  .none {
    margin: 0;
    padding: 16px;
    font-family: var(--font);
    font-size: var(--fs-13);
    color: var(--t4);
  }
  .jump {
    position: absolute;
    left: 50%;
    bottom: 16px;
    transform: translateX(-50%);
    display: inline-flex;
    align-items: center;
    gap: 6px;
    height: var(--h-button);
    padding: 0 12px;
    border: 1px solid var(--panel-line-strong);
    border-radius: 14px;
    background: var(--panel-raised2);
    color: var(--t1);
    font-size: var(--fs-12);
    box-shadow: var(--shadow-pop);
  }
  @media (max-width: 760px) {
    .page {
      height: calc(100dvh - 108px - env(safe-area-inset-bottom) - env(safe-area-inset-top));
    }
    .filter {
      flex: 1;
      height: 36px;
    }
    .filter input {
      flex: 1;
      width: auto;
      font-size: var(--fs-14);
    }
    .ev-main {
      grid-template-columns: 58px 16px minmax(0, 1fr) 12px;
      column-gap: 8px;
      padding: 6px 16px;
    }
    .chev {
      opacity: 1;
    }
    .detail {
      padding: 2px 16px 12px;
    }
    .raw-toggle {
      height: 36px;
    }
    .line {
      grid-template-columns: auto auto minmax(0, 1fr);
      row-gap: 2px;
      padding: 6px 16px;
    }
    .msg {
      grid-column: 1 / -1;
    }
  }
</style>
