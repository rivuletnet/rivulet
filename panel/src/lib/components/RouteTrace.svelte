<script lang="ts">
  import { tr } from '../locale';

  import type { OutboundView } from '../config-model';
  import type { Explanation } from '../explain';
  import Button from './Button.svelte';
  import Icon from './Icon.svelte';

  interface Props {
    explanation: Explanation | null;
    outbounds: OutboundView[];
    /** Text while the explanation loads or when it failed. */
    placeholder?: string;
    /** Show the outcome first and fold the rules that did not match. */
    compact?: boolean;
    /**
     * Offered when the explanation stops at a rule that needs the destination's
     * addresses: explaining again with `resolve` sends a real DNS query.
     */
    resolve?: { run: () => void; allowed: boolean; busy: boolean };
  }
  let { explanation, outbounds, placeholder = '', compact = false, resolve }: Props = $props();

  let expanded = $state(false);
  let folded = $derived(
    compact && !expanded
      ? (explanation?.rows.filter((r) => r.result === 'missed' || r.result === 'skipped').length ?? 0)
      : 0,
  );
  let rows = $derived(
    folded
      ? (explanation?.rows.filter((r) => r.result === 'matched' || r.result === 'pending') ?? [])
      : (explanation?.rows ?? []),
  );

  let byTag = $derived(new Map(outbounds.map((o) => [o.name, o])));

  function leafLabel(tag: string): string {
    const o = byTag.get(tag);
    if (!o || o.role === 'direct' || o.role === 'block') return tag;
    return `${tag} · ${o.label}`;
  }

  let dnsNote = $derived.by(() => {
    const e = explanation;
    if (!e) return '';
    if (e.resolution) return e.resolution;
    if (e.verdict?.kind !== 'route') return '';
    const leaf = byTag.get(e.verdict.outbound);
    const host = e.destination.replace(/:\d+$/, '').replace(/^\[|\]$/g, '');
    const isName = !/^[\d.]+$/.test(host) && !host.includes(':');
    if (!isName || !leaf) return '';
    if (leaf.role === 'direct')
      return tr(
        '直连：由本机按 DNS 规则解析域名后连接',
        'Direct: this device resolves the domain using DNS rules before connecting',
        'Напрямую: перед подключением устройство разрешает домен по правилам DNS',
      );
    if (leaf.role === 'block') return '';
    return tr(
      '域名交给节点解析，本地没有发出 DNS 查询',
      'The node resolves the domain. No local DNS query was sent.',
      'Домен разрешает узел. Локальный DNS-запрос не отправлялся.',
    );
  });
</script>

{#snippet trace()}
  <div class="block">
    <h3>{tr('为什么走这里', 'Why this route', 'Почему выбран этот маршрут')}</h3>
    {#if explanation && explanation.rows.length}
      {#if folded}
        <button type="button" class="unfold num" onclick={() => (expanded = true)}>
          <Icon name="chevron-down" />{tr(
            '前面 $1 条规则没有命中，展开',
            'Show earlier rules that did not match ($1)',
            'Показать предыдущие правила без совпадения ($1)',
            folded,
          )}
        </button>
      {/if}
      <ol class="rules">
        {#each rows as row (row.index ?? 'final')}
          <li class={row.result}>
            <span class="mark">
              {#if row.result === 'matched'}
                <Icon name="check" />
              {:else if row.result === 'pending'}
                <Icon name="clock" />
              {:else}
                <Icon name="minus" />
              {/if}
            </span>
            <span class="text">
              <span class="name">{row.name}</span>
              <span class="why">{row.why}</span>
            </span>
            <span class="n num">
              {row.index === null
                ? row.inferred
                  ? tr('推导', 'Inferred', 'Вычислено')
                  : 'final'
                : `#${row.index + 1}`}
            </span>
          </li>
        {/each}
      </ol>
    {:else}
      <p class="empty">{placeholder}</p>
    {/if}
  </div>
{/snippet}

{#snippet exit()}
  {#if explanation?.verdict}
    <div class="block">
      <h3>{tr('出口', 'Outbounds', 'Выходы')}</h3>
      <div class="chain">
        {#if explanation.verdict.kind === 'route'}
          {@const chain = explanation.verdict.chain.length
            ? explanation.verdict.chain
            : [explanation.verdict.outbound]}
          <span class="chip">
            {explanation.matched?.index === null
              ? explanation.matched.name
              : tr('规则 $1', 'Rule $1', 'Правило $1', explanation.matched?.name ?? '')}
          </span>
          {#each chain as tag, i (i)}
            <span class="sep"><Icon name="chevron-right" /></span>
            <span class="chip" class:leaf={i === chain.length - 1}>
              {i === chain.length - 1 ? leafLabel(tag) : tag}
            </span>
          {/each}
        {:else if explanation.verdict.kind === 'reject'}
          <span class="chip">{tr('规则 $1', 'Rule $1', 'Правило $1', explanation.matched?.name ?? '')}</span>
          <span class="sep"><Icon name="chevron-right" /></span>
          <span class="chip reject">
            {explanation.verdict.method === 'drop'
              ? tr('静默丢弃', 'Drop silently', 'Отбросить без ответа')
              : tr('拦截', 'Block', 'Блокировать')}
          </span>
        {:else if explanation.verdict.kind === 'pending'}
          <span class="chip">
            {tr(
              '还没有结论：下一条规则要解析域名',
              'Undecided. The next rule needs DNS resolution.',
              'Решение не принято. Следующему правилу нужен DNS-запрос.',
            )}
          </span>
          {#if resolve}
            <span class="resolve">
              <Button
                size="sm"
                icon="dns"
                onclick={resolve.run}
                disabled={!resolve.allowed || resolve.busy}
                title={resolve.allowed
                  ? undefined
                  : tr(
                      '这个账号不能产生测试流量',
                      'This account cannot generate test traffic',
                      'Нет прав на создание тестового трафика',
                    )}
              >
                {resolve.busy
                  ? tr('正在解析…', 'Resolving…', 'Разрешение имени…')
                  : tr('真的解析一次', 'Run DNS lookup', 'Выполнить DNS-запрос')}
              </Button>
              <span class="note">
                {tr(
                  '会按 DNS 规则发出一次查询，算作测试流量',
                  'Sends one query using your DNS rules. This counts as test traffic.',
                  'Отправляет один запрос по правилам DNS. Это тестовый трафик.',
                )}
              </span>
            </span>
          {/if}
        {:else}
          <span class="chip reject">
            {tr(
              '出口不可用：$1',
              'Outbound unavailable: $1',
              'Выход недоступен: $1',
              explanation.verdict.message,
            )}
          </span>
        {/if}
      </div>
      {#if dnsNote}<p class="note">{dnsNote}</p>{/if}
    </div>
  {/if}
{/snippet}

{#if compact}
  {@render exit()}
  {@render trace()}
{:else}
  {@render trace()}
  {@render exit()}
{/if}

<style>
  .block {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  h3 {
    margin: 0;
    font-size: var(--fs-12);
    line-height: 16px;
    font-weight: 400;
    color: var(--t3);
  }
  .rules {
    margin: 0;
    padding: 0;
    list-style: none;
    border-radius: 10px;
    border: 1px solid var(--line);
    overflow: hidden;
  }
  li {
    display: grid;
    grid-template-columns: 16px minmax(0, 1fr) auto;
    column-gap: 10px;
    align-items: start;
    padding: 10px 12px;
    box-shadow: inset 0 -1px 0 var(--fill);
  }
  li:last-child {
    box-shadow: none;
  }
  .mark {
    margin-top: 1px;
    color: var(--t4);
  }
  .matched {
    background: var(--accent-tint-weak);
  }
  .matched .mark,
  .matched .name {
    color: var(--accent-text);
  }
  .pending .mark {
    color: var(--temporary);
  }
  .skipped .name {
    color: var(--t4);
  }
  .text {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }
  .name {
    font-size: var(--fs-13);
    line-height: 18px;
    color: var(--t2);
  }
  .why {
    font-size: var(--fs-12);
    line-height: 16px;
    color: var(--t4);
  }
  .n {
    font-size: var(--fs-11);
    line-height: 18px;
    color: var(--t4);
  }
  .chain {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-12);
  }
  .chip {
    height: 22px;
    line-height: 22px;
    padding: 0 8px;
    border-radius: var(--r-small);
    background: var(--panel-raised2);
    white-space: nowrap;
  }
  .chip.leaf {
    background: var(--accent-tint);
    color: var(--accent-text);
  }
  .chip.reject {
    background: var(--reject-tint);
    color: var(--reject);
    white-space: normal;
    height: auto;
  }
  .sep {
    color: var(--t4);
  }
  .resolve {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    flex-basis: 100%;
  }
  .unfold {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    align-self: flex-start;
    height: var(--h-small);
    padding: 0 8px 0 4px;
    border: 0;
    border-radius: var(--r-small);
    background: transparent;
    color: var(--t3);
    font-size: var(--fs-12);
  }
  .unfold:hover {
    background: var(--panel-raised2);
    color: var(--t1);
  }
  .note,
  .empty {
    margin: 0;
    font-size: var(--fs-12);
    line-height: 16px;
    color: var(--t4);
  }
  @media (max-width: 760px) {
    li {
      padding: 11px 16px;
      grid-template-columns: 16px minmax(0, 1fr) auto;
      column-gap: 12px;
    }
    .rules {
      border: 0;
      border-radius: var(--r-card);
      background: var(--panel-card);
    }
    .name {
      font-size: var(--fs-14);
      line-height: 20px;
      color: var(--t1);
    }
    .why {
      font-size: var(--fs-13);
      line-height: 18px;
    }
    .chip {
      height: 24px;
      line-height: 24px;
      font-size: var(--fs-13);
    }
  }
</style>
