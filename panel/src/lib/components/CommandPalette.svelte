<script lang="ts">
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
    const r = await app.run(() => app.kernel.rpc.call('dns.query', { domain }), 'DNS 查询失败');
    if (!r) return;
    const result = r.result;
    const selection = r.selection;
    const server = r.servers.find((s) => s.name === r.answer_server) ?? r.servers[0];
    dnsResult = {
      domain,
      text: result.error
        ? `失败：${result.error}`
        : result.addresses?.length
          ? result.addresses.join('、')
          : `没有地址（${result.rcode ?? '无应答'}）`,
      detail: [
        selection?.server
          ? `服务器 ${selection.server}`
          : selection?.action === 'reject'
            ? '被 DNS 规则拦截'
            : '',
        server ? (server.encrypted ? '加密' : '明文') : '',
        server ? `经过 ${server.egress === 'direct' ? WORDS.direct : server.egress}` : '',
        r.cache === 'hit' ? '命中缓存' : typeof r.elapsed_ms === 'number' ? `${r.elapsed_ms} ms` : '',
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
        section: '它会怎么走',
        icon: 'route',
        label: destination,
        detail: '在洞察里查看完整解释',
        run: () => router.go('insight', `@${destination}`),
      });
      if (!/^[\d.:]+$/.test(host)) {
        out.push({
          id: 'dns',
          section: '它会怎么走',
          icon: 'dns',
          label: `DNS 查询 ${host}`,
          detail: app.can('dns.query') ? '会真的发出一次查询' : '这个账号不能发出测试流量',
          disabled: !app.can('dns.query'),
          run: () => runDns(host),
        });
      }
    }
    for (const p of PAGES) {
      if (!q || matches(PAGE_LABELS[p], q) || matches(p, q)) {
        out.push({
          id: `page-${p}`,
          section: '页面',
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
            section: '切换节点',
            icon: 'nodes',
            label: `${g.name} → ${m}`,
            detail: chosen[g.name] === m ? '正在使用' : o ? o.label : undefined,
            aside: app.latency[m] ? latencyText(app.latency[m]) : flows ? `${flows} 条连接` : undefined,
            disabled: chosen[g.name] === m || !app.can('selector.select'),
            run: async () => {
              await app.run(
                () => app.kernel.rpc.call('selector.select', { group: g.name, member: m }),
                '切换失败',
              );
              close();
            },
          });
        }
      }
      // Latency tests: everything, or one group, by name or by asking for 测速.
      const wantsTest = [WORDS.latencyTest, '延迟', 'latency', 'speed', 'ping'].some(
        (w) => matches(w, q) || matches(q, w),
      );
      const canTest = app.can('outbounds.test');
      if (wantsTest) {
        out.push({
          id: 'test-all',
          section: WORDS.latencyTest,
          icon: 'bolt',
          label: '测速：所有选择组的成员',
          detail: canTest ? '结果在节点页' : '这个账号不能产生测试流量',
          disabled: !canTest,
          run: () => {
            void app.run(() => app.testLatency([]), '测速失败');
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
          label: `测速：${g.name}`,
          detail: `${g.members.length} 个成员`,
          disabled: !canTest,
          run: () => {
            void app.run(() => app.testLatency([g.name]), '测速失败');
            router.go('nodes', g.name);
          },
        });
      }
      for (const m of app.runtime?.modes ?? modes(config, app.runtime?.mode ?? null)) {
        const label = `切换到${modeLabel(m)}模式`;
        if (!matches(label, q) && !matches(m, q) && !matches('模式', q)) continue;
        out.push({
          id: `mode-${m}`,
          section: '模式',
          icon: 'route',
          label,
          disabled: app.runtime?.mode === m || !app.can('mode.set'),
          run: async () => {
            await app.run(() => app.kernel.rpc.call('mode.set', { mode: m }), '切换模式失败');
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
          section: '连接',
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
    <div class="palette" role="dialog" aria-modal="true" aria-label="命令面板">
      <label class="search">
        <Icon name="search" />
        <span class="sr-only">搜索</span>
        <input
          bind:this={input}
          bind:value={query}
          {onkeydown}
          oninput={() => {
            active = 0;
            dnsResult = null;
          }}
          placeholder="搜索页面、节点、连接，或输入域名看它会怎么走"
          role="combobox"
          aria-expanded="true"
          aria-controls="palette-list"
          aria-activedescendant={items[active] ? `pi-${items[active]?.id}` : undefined}
          autocomplete="off"
          spellcheck="false"
        />
        <kbd>esc</kbd>
      </label>
      <div class="list" id="palette-list" role="listbox" aria-label="结果" bind:this={listEl}>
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
          <p class="empty">没有结果。输入域名（比如 example.com）可以看它会怎么走。</p>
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
            placeholder={previewError ? `无法解释：${previewError}` : '正在解释…'}
          />
        </div>
      {/if}
      <div class="hints" aria-hidden="true">
        <span><kbd>↑</kbd><kbd>↓</kbd> 选择</span>
        <span><kbd>↵</kbd> 执行</span>
        <span><kbd>⌘</kbd><kbd>K</kbd> 打开或关闭</span>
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
