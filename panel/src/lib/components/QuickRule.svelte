<script lang="ts">
  import { tr } from '../locale';

  import { WORDS } from '../words';
  // "以后这个走直连 / 代理 / 拦截": a rule for exactly this domain (its address when it has no
  // name), which one click widens to the registrable domain (the kernel's, from the
  // public suffix list), inserted just before the rule that handles the flow now, so
  // nothing else changes. Temporary for an hour by default; written into the
  // configuration file on request, after its diff.
  import { uniqueRuleName } from '../config-model';
  import type { PatchOp } from '../patch';
  import { insertChange, isIpAddress, origins, quickRule } from '../rule-edit';
  import { useApp } from '../stores/context';
  import Button from './Button.svelte';
  import ExpirySelect, { DEFAULT_EXPIRY, expiryLabel } from './ExpirySelect.svelte';
  import PatchReview from './PatchReview.svelte';
  import RouteImpact from './RouteImpact.svelte';
  import Segmented from './Segmented.svelte';

  interface Props {
    host: string;
    /**
     * The position of the rule that handles this destination now, as `route.explain`
     * found it; null when `final` does; undefined while that is not known yet.
     */
    at: number | null | undefined;
    /** The rule's name, for the sentence. */
    atName?: string | null;
  }
  let { host, at, atName = null }: Props = $props();
  const app = useApp();

  type Choice = 'direct' | 'proxy' | 'reject';
  let choice = $state<Choice | null>(null);
  let value = $state('');
  let broad = $state(false);
  let how = $state<'overlay' | 'write'>('overlay');
  let expires = $state<number | null>(DEFAULT_EXPIRY);
  let reviewing = $state(false);
  let busy = $state(false);

  let ip = $derived(isIpAddress(host));
  // The registrable domain, as the kernel gives it; the host itself until it answers, and
  // when the host is an address or a public suffix (nothing to widen to).
  let wider = $state('');
  $effect(() => {
    const h = host;
    wider = h;
    if (isIpAddress(h)) return;
    app.kernel.rpc.call('domain.registrable', { names: [h] }).then(
      ([r]) => {
        if (host === h) wider = r?.registrable_domain ?? h;
      },
      () => {},
    );
  });
  let direct = $derived(app.outbounds.find((o) => o.role === 'direct')?.name ?? null);
  let final = $derived((app.config?.config as { final?: string } | undefined)?.final ?? null);
  /** Every selector group; without any, every outbound that is not direct or block. */
  let proxies = $derived.by(() => {
    const groups = app.outbounds.filter((o) => o.role === 'group');
    return groups.length ? groups : app.outbounds.filter((o) => o.role !== 'direct' && o.role !== 'block');
  });
  let proxy = $state('');
  $effect(() => {
    if (proxy && proxies.some((o) => o.name === proxy)) return;
    proxy = (final && proxies.some((o) => o.name === final) ? final : null) ?? proxies[0]?.name ?? '';
  });

  function pick(c: Choice) {
    choice = c;
    reviewing = false;
    broad = false;
    value = host;
  }
  function widen(on: boolean) {
    broad = on;
    value = on ? wider : host;
  }

  const LABELS = {
    direct: WORDS.direct,
    proxy: tr('代理', 'Proxy', 'Прокси'),
    reject: tr('拦截', 'Block', 'Блокировать'),
  } as const;
  let rule = $derived.by(() => {
    if (!choice || !/[^,，、\s]/.test(value) || !app.config) return null;
    const target =
      choice === 'reject' ? 'reject' : { outbound: choice === 'direct' ? (direct ?? '') : proxy };
    const name = uniqueRuleName(
      app.config.config,
      tr('$1 走$2', '$1 via $2', '$1 через $2', value.trim(), LABELS[choice]),
    );
    return quickRule(value.trim(), name, target as 'reject' | { outbound: string }, broad);
  });
  let change = $derived.by(() => {
    if (!rule || !app.config || at === undefined) return null;
    const list = origins(app.config.config, app.config.file.config, app.overlays, app.config.rule_blocks);
    const file = (app.config.file.config as { rules?: Record<string, unknown>[] } | null)?.rules;
    // Just before the rule that takes it now; after all of them when final does.
    return insertChange(list, file ?? [], at ?? list.length, rule);
  });

  async function add() {
    if (!change || !rule) return;
    if (how === 'write') {
      reviewing = true;
      return;
    }
    const note = `${value.trim()} → ${String(rule.to ?? rule.action)}`;
    busy = true;
    const r = await app.run(
      () =>
        app.kernel.rpc.call('overlay.add', {
          patch: JSON.stringify(change?.overlay),
          note,
          expires_in_ms: expires,
          base_generation: app.config?.generation ?? null,
          connection_policy: 'disconnect',
        }),
      tr('添加规则失败', 'Could not add rule', 'Не удалось добавить правило'),
    );
    busy = false;
    if (r) {
      app.toast(
        tr(
          '已添加临时规则（$1）：$2 走$3',
          'Temporary rule added ($1): $2 via $3',
          'Добавлено временное правило ($1): $2 через $3',
          expiryLabel(expires),
          value,
          LABELS[choice ?? 'direct'],
        ),
      );
      choice = null;
    }
  }

  let writeOps = $derived<PatchOp[]>(change?.write ?? []);
  let where = $derived(
    at === undefined
      ? tr('正在看它现在走哪条规则…', 'Checking the current rule…', 'Проверка текущего правила…')
      : at === null
        ? tr(
            '加在所有用户规则的最后',
            'Append after all user rules',
            'Добавить в конец пользовательских правил',
          )
        : tr(
            '插在第 $1 条$2前面，就是现在管它的那条，别的连接不受影响',
            'Insert before the current rule #$1$2. Other connections will be unaffected.',
            'Вставить перед текущим правилом №$1$2. Остальные подключения не изменятся.',
            at + 1,
            atName ? tr('「$1」', ' “$1”', ' «$1»', atName) : '',
          ),
  );
</script>

<div class="quick">
  <h3>{tr('以后这个走', 'Route this through', 'Маршрут для цели')}</h3>
  <div class="choices">
    <Button
      size="sm"
      variant={choice === 'direct' ? 'primary' : 'secondary'}
      onclick={() => pick('direct')}
      disabled={!direct}
    >
      {WORDS.direct}
    </Button>
    <Button
      size="sm"
      variant={choice === 'proxy' ? 'primary' : 'secondary'}
      onclick={() => pick('proxy')}
      disabled={!proxies.length}
    >
      {tr('代理', 'Proxy', 'Прокси')}
    </Button>
    <Button size="sm" variant={choice === 'reject' ? 'primary' : 'secondary'} onclick={() => pick('reject')}>
      {tr('拦截', 'Block', 'Блокировать')}
    </Button>
  </div>
  {#if choice}
    <div class="form">
      <label>
        <span>
          {ip
            ? 'IP'
            : broad
              ? tr('域名后缀', 'Domain suffix', 'Суффикс домена')
              : tr('域名', 'Domain', 'Домен')}
        </span>
        <input class="mono" bind:value autocapitalize="off" spellcheck="false" />
      </label>
      {#if !ip && wider !== host}
        <label class="check">
          <input type="checkbox" checked={broad} onchange={(e) => widen(e.currentTarget.checked)} />
          {tr(
            '放宽到 $1 和它的所有子域名',
            'Include $1 and all its subdomains',
            'Включить $1 и все поддомены',
            wider,
          )}
        </label>
      {/if}
      {#if choice === 'proxy'}
        <label>
          <span>{tr('出口', 'Outbounds', 'Выходы')}</span>
          <select bind:value={proxy}>
            {#each proxies as o (o.name)}<option value={o.name}>
                {o.name}{o.name === final
                  ? tr('（默认出口）', '(default outbound)', '(выход по умолчанию)')
                  : ''}
              </option>{/each}
          </select>
        </label>
      {/if}
      <p class="where">{where}</p>
      {#if reviewing}
        <PatchReview
          ops={writeOps}
          mode="write"
          ondone={() => (choice = null)}
          oncancel={() => (reviewing = false)}
        />
      {:else}
        {#if change}<RouteImpact
            ops={change.overlay}
            what={tr('加上这条规则后', 'With this rule', 'С этим правилом')}
          />{/if}
        <Segmented
          label={tr('保存方式', 'Save as', 'Способ сохранения')}
          size="sm"
          bind:value={how}
          options={[
            { value: 'overlay', label: tr('临时', 'Temporary', 'Временно') },
            { value: 'write', label: tr('写进配置', 'Save to configuration', 'Записать в конфигурацию') },
          ]}
        />
        <div class="actions">
          <Button
            variant="primary"
            onclick={add}
            disabled={busy || !change || !app.can(how === 'write' ? 'config.write' : 'overlay.add')}
          >
            {how === 'write'
              ? tr(
                  '看差异后写进配置',
                  'Review diff and save to configuration',
                  'Проверить изменения и записать в конфигурацию',
                )
              : tr('添加', 'Add', 'Добавить')}
          </Button>
          {#if how === 'overlay'}<ExpirySelect bind:value={expires} disabled={busy} />{/if}
          <Button variant="ghost" onclick={() => (choice = null)}>{tr('取消', 'Cancel', 'Отмена')}</Button>
        </div>
      {/if}
    </div>
  {/if}
</div>

<style>
  .quick {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  h3 {
    margin: 0;
    font-size: var(--fs-12);
    font-weight: 500;
    color: var(--t3);
  }
  .choices,
  .actions {
    display: flex;
    gap: 8px;
    flex-wrap: wrap;
  }
  .form {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 12px;
    border-radius: var(--r-control);
    background: var(--panel-raised);
  }
  .where {
    margin: 0;
    font-size: var(--fs-11);
    line-height: 16px;
    color: var(--t4);
  }
  label.check {
    display: flex;
    align-items: center;
    gap: 6px;
    color: var(--t2);
  }
  label {
    display: grid;
    grid-template-columns: 64px minmax(0, 1fr);
    align-items: center;
    gap: 8px;
    font-size: var(--fs-12);
    color: var(--t3);
  }
  input,
  select {
    height: 28px;
    min-width: 0;
    border-radius: var(--r-small);
    background: var(--panel-page);
    border: 1px solid var(--line);
    color: var(--t1);
    padding: 0 8px;
    font: inherit;
    font-size: var(--fs-12);
  }
  input.mono {
    font-family: var(--mono);
  }
</style>
