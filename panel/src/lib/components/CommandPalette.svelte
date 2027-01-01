<script lang="ts">
  import { plural, tr } from '../locale';

  import { bare, WORDS } from '../words';
  import { NAV_ICONS } from './nav';
  import { tick } from 'svelte';
  import { modeLabel, modes } from '../config-model';
  import { asDestination, explain, type Explanation } from '../explain';
  import { useApp } from '../stores/context';
  import { PAGE_LABELS, PAGES, router, type Page } from '../stores/router.svelte';
  import { ui } from '../stores/ui.svelte';
  import Icon, { type IconName } from './Icon.svelte';
  import { latencyText } from '../nodes';
  import RouteTrace from './RouteTrace.svelte';

  const app = useApp();

  interface Item {
    id: string;
    section: string;
    icon: IconName;
    label: string;
    detail?: string;
    aside?: string;
    disabled?: boolean;
    run: () => void | Promise<void>;
  }

  const PAGE_ICONS: Record<Page, IconName> = NAV_ICONS;

  let query = $state('');
  let active = $state(0);
  let input: HTMLInputElement | undefined = $state();
  let listEl: HTMLElement | undefined = $state();
  let preview = $state<Explanation | null>(null);
  let previewError = $state('');
  let dnsResult = $state<{ domain: string; text: string; detail: string } | null>(null);
  let explainTimer: ReturnType<typeof setTimeout> | null = null;
  let explainSeq = 0;

  $effect(() => {
    if (ui.palette) {
      query = ui.paletteQuery;
      active = 0;
      dnsResult = null;
      void tick().then(() => input?.focus());
    }
  });

  let destination = $derived(asDestination(query));

  $effect(() => {
    const d = destination;
    if (explainTimer) clearTimeout(explainTimer);
    if (!d || !ui.palette) {
      preview = null;
      previewError = '';
      return;
    }
    const seq = ++explainSeq;
    explainTimer = setTimeout(async () => {
      try {
        const r = await app.kernel.rpc.call('route.explain', { destination: d });
        if (seq === explainSeq) {
          preview = explain(r, app.config?.config);
          previewError = '';
        }
      } catch (e) {
        if (seq === explainSeq) {
          preview = null;
          previewError = e instanceof Error ? e.message : String(e);
        }
      }
    }, 180);
  });

  function close() {
    ui.palette = false;
  }

  function matches(text: string, q: string): boolean {
    return text.toLowerCase().includes(q.toLowerCase());
  }

  let resolving = $state(false);
  async function resolveOnce() {
    const d = destination;
    if (!d) return;
    resolving = true;
    const mine = ++explainSeq;
    const r = await app.run(
      () => app.kernel.rpc.call('route.explain', { destination: d, resolve: true }),
      bare('latency.resolve'),
    );
    resolving = false;
    if (r !== undefined && mine === explainSeq) preview = explain(r, app.config?.config);
  }

  async function runDns(domain: string) {
    const r = await app.run(
      () => app.kernel.rpc.call('dns.query', { domain }),
      tr('DNS 查询失败', 'DNS lookup failed', 'Сбой DNS-запроса'),
    );
    if (!r) return;
    const result = r.result;
    const selection = r.selection;
    const server = r.servers.find((s) => s.name === r.answer_server) ?? r.servers[0];
    dnsResult = {
      domain,
      text: result.error
        ? tr('失败：$1', 'Failed: $1', 'Сбой: $1', result.error)
        : result.addresses?.length
          ? result.addresses.join(tr('、', ', ', ', '))
          : tr(
              '没有地址（$1）',
              'No addresses ($1)',
              'Нет адресов ($1)',
              result.rcode ?? tr('无应答', 'No response', 'Нет ответа'),
            ),
      detail: [
        selection?.server
          ? tr('服务器 $1', 'Server $1', 'Сервер $1', selection.server)
          : selection?.action === 'reject'
            ? tr('被 DNS 规则拦截', 'Blocked by DNS rule', 'Заблокировано правилом DNS')
            : '',
        server
          ? server.encrypted
            ? tr('加密', 'Encrypted', 'Зашифровано')
            : tr('明文', 'Plaintext', 'Без шифрования')
          : '',
        server
          ? tr('经过 $1', 'Via $1', 'Через $1', server.egress === 'direct' ? WORDS.direct : server.egress)
          : '',
        r.cache === 'hit'
          ? tr('命中缓存', 'Cache hit', 'Из кеша')
          : typeof r.elapsed_ms === 'number'
            ? `${r.elapsed_ms} ${tr('ms', 'ms', 'мс')}`
            : '',
      ]
        .filter(Boolean)
        .join(' · '),
    };
  }

  let items = $derived.by<Item[]>(() => {
    const q = query.trim();
    const out: Item[] = [];
    if (destination) {
      const host = destination.replace(/:\d+$/, '').replace(/^\[|\]$/g, '');
      out.push({
        id: 'explain',
        section: tr('它会怎么走', 'Check route', 'Проверить маршрут'),
        icon: 'route',
        label: destination,
        detail: tr(
          '在洞察里查看完整解释',
          'See full explanation in Insights',
          'Подробности в разделе «Аналитика»',
        ),
        run: () => router.go('insight', `@${destination}`),
      });
      if (!/^[\d.:]+$/.test(host)) {
        out.push({
          id: 'dns',
          section: tr('它会怎么走', 'Check route', 'Проверить маршрут'),
          icon: 'dns',
          label: tr('DNS 查询 $1', 'DNS lookup for $1', 'DNS-запрос для $1', host),
          detail: app.can('dns.query')
            ? tr('会真的发出一次查询', 'Sends a real query', 'Будет отправлен реальный запрос')
            : tr(
                '这个账号不能发出测试流量',
                'This account cannot send test traffic',
                'Нет прав на отправку тестового трафика',
              ),
          disabled: !app.can('dns.query'),
          run: () => runDns(host),
        });
      }
    }
    for (const p of PAGES) {
      if (!q || matches(PAGE_LABELS[p], q) || matches(p, q)) {
        out.push({
          id: `page-${p}`,
          section: tr('页面', 'Pages', 'Страницы'),
          icon: PAGE_ICONS[p],
          label: PAGE_LABELS[p],
          run: () => router.go(p),
        });
      }
    }
    if (q) {
      const config = app.config?.config;
      const chosen = app.runtime?.selectors ?? {};
      for (const g of app.groups) {
        for (const m of g.members) {
          if (!matches(m, q) && !matches(g.name, q)) continue;
          const o = app.outbounds.find((x) => x.name === m);
          const flows = app.statsOf(m)?.active_flows ?? 0;
          out.push({
            id: `sel-${g.name}-${m}`,
            section: tr('切换节点', 'Switch node', 'Сменить узел'),
            icon: 'nodes',
            label: `${g.name} → ${m}`,
            detail: chosen[g.name] === m ? tr('正在使用', 'In use', 'Используется') : o ? o.label : undefined,
            aside: app.latency[m]
              ? latencyText(app.latency[m])
              : flows
                ? plural(
                    flows,
                    '条连接',
                    ['connection', 'connections'],
                    ['подключение', 'подключения', 'подключений'],
                  )
                : undefined,
            disabled: chosen[g.name] === m || !app.can('selector.select'),
            run: async () => {
              await app.run(
                () => app.kernel.rpc.call('selector.select', { group: g.name, member: m }),
                tr('切换失败', 'Could not switch', 'Не удалось переключить'),
              );
              close();
            },
          });
        }
      }
      // Latency tests: everything, or one group, by name or by asking for 测速.
      const wantsTest = [
        WORDS.latencyTest,
        tr('延迟', 'Latency', 'Задержка'),
        'latency',
        'speed',
        'ping',
      ].some((w) => matches(w, q) || matches(q, w));
      const canTest = app.can('outbounds.test');
      if (wantsTest) {
        out.push({
          id: 'test-all',
          section: WORDS.latencyTest,
          icon: 'bolt',
          label: tr(
            '测速：所有选择组的成员',
            'Test latency for all group members',
            'Проверить задержку всех участников групп',
          ),
          detail: canTest
            ? tr('结果在节点页', 'Results appear under Nodes', 'Результаты в разделе «Узлы»')
            : tr(
                '这个账号不能产生测试流量',
                'This account cannot generate test traffic',
                'Нет прав на создание тестового трафика',
              ),
          disabled: !canTest,
          run: () => {
            void app.run(
              () => app.testLatency([]),
              tr('测速失败', 'Latency test failed', 'Сбой проверки задержки'),
            );
            router.go('nodes');
          },
        });
      }
      for (const g of app.groups) {
        if (!wantsTest && !matches(g.name, q)) continue;
        out.push({
          id: `test-${g.name}`,
          section: WORDS.latencyTest,
          icon: 'bolt',
          label: tr('测速：$1', 'Test latency: $1', 'Проверить задержку: $1', g.name),
          detail: plural(
            g.members.length,
            '个成员',
            ['member', 'members'],
            ['участник', 'участника', 'участников'],
          ),
          disabled: !canTest,
          run: () => {
            void app.run(
              () => app.testLatency([g.name]),
              tr('测速失败', 'Latency test failed', 'Сбой проверки задержки'),
            );
            router.go('nodes', g.name);
          },
        });
      }
      for (const m of app.runtime?.modes ?? modes(config, app.runtime?.mode ?? null)) {
        const label = tr('切换到$1模式', 'Switch mode to $1', 'Выбрать режим «$1»', modeLabel(m));
        if (!matches(label, q) && !matches(m, q) && !matches(tr('模式', 'Mode', 'Режим'), q)) continue;
        out.push({
          id: `mode-${m}`,
          section: tr('模式', 'Mode', 'Режим'),
          icon: 'route',
          label,
          disabled: app.runtime?.mode === m || !app.can('mode.set'),
          run: async () => {
            await app.run(
              () => app.kernel.rpc.call('mode.set', { mode: m }),
              tr('切换模式失败', 'Could not switch modes', 'Не удалось сменить режим'),
            );
            const s = await app.kernel.rpc.state().catch(() => null);
            if (s) app.runtime = s;
            close();
          },
        });
      }
      let n = 0;
      for (const f of app.flows.open) {
        if (n >= 6) break;
        if (!matches(f.destination, q)) continue;
        n++;
        out.push({
          id: `flow-${f.id}`,
          section: tr('连接', 'Connections', 'Подключения'),
          icon: 'connections',
          label: f.destination,
          detail: `${f.route.outbound} · ${f.inbound}`,
          run: () => router.go('insight', f.id),
        });
      }
    }
    return out;
  });

  $effect(() => {
    if (active >= items.length) active = Math.max(0, items.length - 1);
  });

  async function activate(item: Item | undefined) {
    if (!item || item.disabled) return;
    await item.run();
    // A DNS query shows its answer in the palette; everything else is done.
    if (item.id !== 'dns') close();
  }

  function onkeydown(e: KeyboardEvent) {
    if (e.key === 'Escape') {
      e.preventDefault();
      close();
    } else if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      if (!items.length) return;
      active = (active + (e.key === 'ArrowDown' ? 1 : -1) + items.length) % items.length;
      void tick().then(() =>
        listEl?.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: 'nearest' }),
      );
    } else if (e.key === 'Enter') {
      e.preventDefault();
      void activate(items[active]);
    }
  }

  function globalKey(e: KeyboardEvent) {
    if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') {
      e.preventDefault();
      if (ui.palette) close();
      else ui.openPalette();
    }
  }
</script>

<svelte:window onkeydown={globalKey} />

{#if ui.palette}
  <div class="backdrop" role="presentation" onpointerdown={(e) => e.target === e.currentTarget && close()}>
    <div
      class="palette"
      role="dialog"
      aria-modal="true"
      aria-label={tr('命令面板', 'Command palette', 'Панель команд')}
    >
      <label class="search">
        <Icon name="search" />
        <span class="sr-only">{tr('搜索', 'Search', 'Поиск')}</span>
        <input
          bind:this={input}
          bind:value={query}
          {onkeydown}
          oninput={() => {
            active = 0;
            dnsResult = null;
          }}
          placeholder={tr(
            '搜索页面、节点、连接，或输入域名看它会怎么走',
            'Search pages, nodes or connections, or enter a domain to check its route',
            'Искать страницы, узлы и подключения или проверить маршрут домена',
          )}
          role="combobox"
          aria-expanded="true"
          aria-controls="palette-list"
          aria-activedescendant={items[active] ? `pi-${items[active]?.id}` : undefined}
          autocomplete="off"
          spellcheck="false"
        />
        <kbd>esc</kbd>
      </label>
      <div
        class="list"
        id="palette-list"
        role="listbox"
        aria-label={tr('结果', 'Results', 'Результаты')}
        bind:this={listEl}
      >
        {#each items as item, i (item.id)}
          {#if i === 0 || items[i - 1]?.section !== item.section}
            <div class="section" role="presentation">{item.section}</div>
          {/if}
          <div
            id="pi-{item.id}"
            class="item"
            class:disabled={item.disabled}
            role="option"
            aria-selected={i === active}
            aria-disabled={item.disabled}
            tabindex="-1"
            onpointermove={() => (active = i)}
            onclick={() => activate(item)}
            onkeydown={() => undefined}
          >
            <Icon name={item.icon} />
            <span class="label ellipsis">{item.label}</span>
            {#if item.detail}<span class="detail ellipsis">{item.detail}</span>{/if}
            {#if item.aside}<span class="aside num">{item.aside}</span>{/if}
          </div>
        {:else}
          <p class="empty">
            {tr(
              '没有结果。输入域名（比如 example.com）可以看它会怎么走。',
              'No results. Enter a domain such as example.com to check its route.',
              'Нет результатов. Для проверки маршрута введите домен, например example.com.',
            )}
          </p>
        {/each}
      </div>
      {#if destination}
        <div class="preview">
          {#if dnsResult}
            <div class="dns">
              <span class="dns-name">{dnsResult.domain}</span>
              <span class="num">{dnsResult.text}</span>
              <span class="dns-detail">{dnsResult.detail}</span>
            </div>
          {/if}
          <RouteTrace
            compact
            resolve={{ run: resolveOnce, allowed: app.levelAllows('test_traffic'), busy: resolving }}
            explanation={preview}
            outbounds={app.outbounds}
            placeholder={previewError
              ? tr(
                  '无法解释：$1',
                  'Cannot explain route: $1',
                  'Не удалось объяснить маршрут: $1',
                  previewError,
                )
              : tr('正在解释…', 'Checking route…', 'Проверка маршрута…')}
          />
        </div>
      {/if}
      <div class="hints" aria-hidden="true">
        <span><kbd>↑</kbd><kbd>↓</kbd> {tr('选择', 'Select', 'Выбор')}</span>
        <span><kbd>↵</kbd> {tr('执行', 'Run', 'Выполнить')}</span>
        <span><kbd>⌘</kbd><kbd>K</kbd> {tr('打开或关闭', 'Open or close', 'Открыть или закрыть')}</span>
      </div>
    </div>
  </div>
{/if}

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    z-index: 40;
    background: var(--panel-scrim);
    display: flex;
    justify-content: center;
    align-items: flex-start;
    padding: 12vh 16px 16px;
  }
  .palette {
    width: min(640px, 100%);
    max-height: 76vh;
    display: flex;
    flex-direction: column;
    border-radius: var(--r-card);
    background: var(--panel-card);
    border: 1px solid var(--panel-line-strong);
    box-shadow: var(--shadow-pop);
    overflow: hidden;
  }
  .search {
    display: flex;
    align-items: center;
    gap: 10px;
    height: 48px;
    padding: 0 16px;
    border-bottom: 1px solid var(--line);
    color: var(--t3);
  }
  input {
    flex: 1;
    min-width: 0;
    border: 0;
    outline: 0;
    background: transparent;
    color: var(--t1);
    font-size: var(--fs-14);
  }
  input::placeholder {
    color: var(--t4);
  }
  kbd {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    min-width: 18px;
    height: 18px;
    padding: 0 5px;
    border-radius: 4px;
    border: 1px solid var(--panel-line-strong);
    font-family: var(--font);
    font-size: var(--fs-11);
    color: var(--t3);
  }
  .list {
    overflow-y: auto;
    padding: 4px 8px 8px;
    min-height: 0;
    flex: 0 1 auto;
  }
  .section {
    padding: 10px 8px 4px;
    font-size: var(--fs-11);
    line-height: 14px;
    color: var(--t4);
  }
  .item {
    display: grid;
    grid-template-columns: 16px auto minmax(0, 1fr) auto;
    align-items: center;
    column-gap: 10px;
    height: 36px;
    padding: 0 8px;
    border-radius: var(--r-control);
    color: var(--t3);
    cursor: pointer;
  }
  .item[aria-selected='true'] {
    background: var(--panel-raised2);
    color: var(--t1);
  }
  .item.disabled {
    opacity: 0.5;
    cursor: default;
  }
  .label {
    font-size: var(--fs-13);
    color: var(--t1);
  }
  .detail {
    font-size: var(--fs-12);
    color: var(--t4);
  }
  .aside {
    font-size: var(--fs-12);
    color: var(--t3);
  }
  .empty {
    margin: 0;
    padding: 16px 8px;
    font-size: var(--fs-13);
    color: var(--t4);
  }
  .preview {
    display: flex;
    flex-direction: column;
    gap: 14px;
    padding: 14px 16px 16px;
    border-top: 1px solid var(--line);
    background: var(--panel-sidebar);
    overflow-y: auto;
    flex: 1 1 auto;
    min-height: 0;
  }
  .dns {
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding: 10px 12px;
    border-radius: 10px;
    background: var(--panel-raised);
    font-size: var(--fs-13);
  }
  .dns-name {
    font-size: var(--fs-12);
    color: var(--t3);
  }
  .dns-detail {
    font-size: var(--fs-12);
    color: var(--t4);
  }
  .hints {
    display: flex;
    gap: 16px;
    padding: 8px 16px;
    border-top: 1px solid var(--line);
    font-size: var(--fs-11);
    color: var(--t4);
  }
  .hints span {
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  @media (max-width: 760px) {
    .backdrop {
      padding: 8px;
    }
    .palette {
      max-height: calc(100dvh - 16px);
    }
    .item {
      height: 44px;
      grid-template-columns: 16px minmax(0, 1fr) auto;
    }
    .item .detail {
      display: none;
    }
    .hints {
      display: none;
    }
  }
</style>
