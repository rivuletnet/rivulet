<script lang="ts">
  import Language from '../components/Language.svelte';
  import { plural, tr } from '../locale';

  import { WORDS } from '../words';
  import { isAuto } from '../groups';
  import Card from '../components/Card.svelte';
  import Dot from '../components/Dot.svelte';
  import DotLine from '../components/DotLine.svelte';
  import Icon from '../components/Icon.svelte';
  import Menu from '../components/Menu.svelte';
  import PageHeader from '../components/PageHeader.svelte';
  import CaptureButtons from '../components/CaptureButtons.svelte';
  import Segmented from '../components/Segmented.svelte';
  import Tag from '../components/Tag.svelte';
  import TrafficCard from '../components/TrafficCard.svelte';
  import { modeLabel, modes } from '../config-model';
  import { ago, size, span } from '../format';
  import { buttonText, detail, headline, line, panelPlaces } from '../conclusions';
  import { conclusionTarget, runButton } from '../conclusion-actions';
  import { level as levelWords } from '../text.gen';
  import Latency from '../components/Latency.svelte';
  import { networkIcon } from '../networks';
  import { flowsPerGroup } from '../nodes';
  import { dotTone, summarize } from '../tailscale';
  import { useApp } from '../stores/context';
  import { href, router } from '../stores/router.svelte';
  import { ui } from '../stores/ui.svelte';

  const app = useApp();

  let groups = $derived(app.groups);
  /** The member a group uses now: an automatic group's TCP member, a manual group's choice. */
  function current(g: (typeof groups)[number]): { member: string; auto: boolean; shown: string } {
    const status = app.runtime?.groups?.[g.name];
    const auto = isAuto(status);
    const member = app.runtime?.selectors[g.name] ?? (status ? status.tcp : g.default) ?? '';
    return { member, auto, shown: app.memberName(member) || '—' };
  }
  let tailnet = $derived(summarize(app.tailscale));
  let perGroup = $derived(flowsPerGroup(app.flows.open));
  // The kernel lists the modes it can switch to; older kernels did not.
  let modeList = $derived(app.runtime?.modes ?? modes(app.config?.config, app.runtime?.mode ?? null));
  let mode = $derived(app.runtime?.mode ?? '');

  let nextExpiry = $derived(
    app.overlays.reduce<number | null>(
      (m, o) => (o.expires_at_ms && (m === null || o.expires_at_ms < m) ? o.expires_at_ms : m),
      null,
    ),
  );

  async function setMode(m: string) {
    const ok = await app.run(
      () => app.kernel.rpc.call('mode.set', { mode: m }),
      tr('切换模式失败', 'Could not switch modes', 'Не удалось сменить режим'),
    );
    if (ok) app.runtime = await app.kernel.rpc.state();
  }

  function select(group: string, member: string) {
    void app.run(
      () => app.kernel.rpc.call('selector.select', { group, member }),
      tr('切换节点失败', 'Could not switch nodes', 'Не удалось сменить узел'),
    );
  }

  function memberItems(g: (typeof groups)[number]) {
    const current = app.runtime?.selectors[g.name];
    return g.members.map((m) => {
      const o = app.outbounds.find((x) => x.name === m);
      const flows = app.statsOf(m)?.active_flows ?? 0;
      return {
        value: m,
        label: m,
        detail: o ? o.label : undefined,
        aside: flows
          ? plural(
              flows,
              '条连接',
              ['connection', 'connections'],
              ['подключение', 'подключения', 'подключений'],
            )
          : undefined,
        asideTone: 'muted' as const,
        selected: m === current,
      };
    });
  }

  let needsYou = $derived(app.conclusions.filter((c) => panelPlaces(c).includes('attention')));
  let reasons = $derived(app.conclusions.filter((c) => panelPlaces(c).includes('reasons')));
  let handled = $derived(app.conclusions.filter((c) => panelPlaces(c).includes('handled')));
  let attentionItems = $derived(
    needsYou.map((c) => ({
      value: c.key,
      label: headline(c, app.names),
      detail: detail(c, app.names) || undefined,
      aside: c.buttons?.[0] ? buttonText(c.buttons[0]) : undefined,
    })),
  );

  /** Does what an item's main button says, or opens what it is about. */
  function openAttention(key: string) {
    const c = app.conclusions.find((x) => x.key === key);
    if (!c) return;
    const button = c.buttons?.[0];
    if (button) return void runButton(app, c, button);
    const to = conclusionTarget(app, c);
    if (to) router.go(to.page, to.param);
  }

  const TONES = {
    accent: 'accent',
    overlay: 'overlay',
    reject: 'reject',
    danger: 'danger',
    muted: 'muted',
  } as const;
</script>

{#snippet overlayChip()}
  {#if app.networkLabel}
    <Tag
      size="md"
      icon={networkIcon(app.info?.network?.kind)}
      title={tr('当前网络', 'Current network', 'Текущая сеть')}
    >
      {app.networkLabel}
    </Tag>
  {/if}
  {#if needsYou.length}
    <Menu
      label={WORDS.attention}
      heading={WORDS.attention}
      align="start"
      items={attentionItems}
      onselect={openAttention}
    >
      {#snippet trigger({ toggle, open, id })}
        <button
          type="button"
          class="chip-button"
          onclick={toggle}
          aria-haspopup="menu"
          aria-expanded={open}
          aria-controls={id}
          aria-label={tr('待处理 $1 项', 'Needs attention: $1', 'Требуют внимания: $1', needsYou.length)}
        >
          <Tag tone="reject" size="md" icon="warning">
            {ui.phone
              ? needsYou.length
              : tr('待处理 $1', 'Needs attention: $1', 'Требуют внимания: $1', needsYou.length)}
          </Tag>
        </button>
      {/snippet}
    </Menu>
  {/if}
  {#if app.overlays.length}
    <a class="chip-link" href={href('config')}>
      <Tag tone="overlay" size="md" icon="clock">
        {tr(
          '$1 条临时修改$2',
          'Temporary changes: $1$2',
          'Временные изменения: $1$2',
          app.overlays.length,
          nextExpiry && !ui.phone
            ? tr(' · $1后到期', ' · expires in $1', ' · истекает через $1', span(nextExpiry - app.now))
            : '',
        )}
      </Tag>
    </a>
  {/if}
{/snippet}

{#snippet finding(c: (typeof app.conclusions)[number], level: string)}
  {#if level === 'handled'}
    <span class="mark" aria-hidden="true">↳</span>
  {:else}
    <Dot tone="reject" />
  {/if}
  <DotLine text={line(c, app.names)} />
{/snippet}

{#snippet controls()}
  <div class="controls">
    <CaptureButtons size={ui.phone ? 'lg' : 'md'} />
    {#if modeList.length > 1}
      <div class="mode">
        <Segmented
          label={tr('模式', 'Mode', 'Режим')}
          options={modeList.map((m) => ({ value: m, label: modeLabel(m) }))}
          value={mode}
          size={ui.phone ? 'lg' : 'md'}
          full={ui.phone}
          disabled={!app.can('mode.set')}
          onchange={setMode}
        />
      </div>
    {/if}
  </div>
{/snippet}

<div class="page">
  <PageHeader
    title={tr('概览', 'Overview', 'Обзор')}
    badges={overlayChip}
    actions={ui.phone ? undefined : controls}
  />
  {#if ui.phone}{@render controls()}{/if}

  <TrafficCard />

  {#if reasons.length || handled.length}
    <div class="findings">
      {#each [{ level: 'tells_why', items: reasons }, { level: 'handled', items: handled }] as group (group.level)}
        {#if group.items.length}
          <Card title={levelWords[group.level]}>
            <ul class="finding-list">
              {#each group.items as c (c.key)}
                {@const to = conclusionTarget(app, c)}
                <li class:muted={group.level === 'handled'}>
                  {#if to}
                    <a class="finding" href={href(to.page, to.param)}>
                      {@render finding(c, group.level)}
                      <Icon name="chevron-right" />
                    </a>
                  {:else}
                    <span class="finding">{@render finding(c, group.level)}</span>
                  {/if}
                </li>
              {/each}
            </ul>
          </Card>
        {/if}
      {/each}
    </div>
  {/if}

  {#if ui.phone}
    <section class="phone-list" aria-label={tr('出口', 'Outbounds', 'Выходы')}>
      {#each groups as g (g.name)}
        {@const { member, shown } = current(g)}
        {@const o = app.outbounds.find((x) => x.name === member)}
        <a class="phone-row" href={href('nodes', g.name)}>
          <span class="phone-text">
            <span class="phone-label">{g.name}</span>
            <span class="phone-value">
              {shown}
              {#if o}<span class="phone-proto">· {o.label}</span>{/if}
            </span>
          </span>
          {#if app.latency[member] || app.testing.has(member)}
            <Latency result={app.latency[member]} testing={app.testing.has(member)} now={app.now} inline />
          {:else}
            <span class="latency num">
              {plural(
                perGroup[g.name] ?? 0,
                '条连接',
                ['connection', 'connections'],
                ['подключение', 'подключения', 'подключений'],
              )}
            </span>
          {/if}
          <Icon name="chevron-right" />
        </a>
      {/each}
      {#if tailnet}
        <a class="phone-row" href={href('tailscale')}>
          <span class="phone-text">
            <span class="phone-label">Tailscale</span>
            <span class="phone-value ts-value"><Dot tone={dotTone(tailnet.tone)} />{tailnet.label}</span>
          </span>
          <!-- An empty cell keeps the chevron in its column. -->
          <span class="latency num">
            {tailnet.running ? tr('$1 个在线', '$1 online', 'В сети: $1', tailnet.online) : ''}
          </span>
          <Icon name="chevron-right" />
        </a>
      {/if}
    </section>
  {:else}
    <div class="tiles">
      {#each groups as g (g.name)}
        {@const { member, auto, shown } = current(g)}
        {@const o = app.outbounds.find((x) => x.name === member)}
        {@const stats = app.statsOf(member)}
        <Card label={g.name}>
          <div class="tile">
            <div class="row-head">
              <h2>{g.name}</h2>
              {#if auto}
                <Tag size="xs">{g.label}</Tag>
              {:else}
                <Menu
                  label={tr('$1的成员', 'Members of $1', 'Участники группы «$1»', g.name)}
                  heading={g.name}
                  items={memberItems(g)}
                  onselect={(m) => select(g.name, m)}
                >
                  {#snippet trigger({ toggle, open, id })}
                    <button
                      type="button"
                      class="switch-btn"
                      onclick={toggle}
                      aria-haspopup="menu"
                      aria-expanded={open}
                      aria-controls={id}
                      aria-label={tr(
                        '切换$1的节点',
                        'Switch node for $1',
                        'Сменить узел группы «$1»',
                        g.name,
                      )}
                      disabled={!app.can('selector.select')}
                    >
                      {tr('切换', 'Switch', 'Сменить')}<Icon name="chevron-up-down" />
                    </button>
                  {/snippet}
                </Menu>
              {/if}
            </div>
            <div class="node">
              <span class="node-name ellipsis">{shown}</span>
              <span class="node-proto ellipsis">
                {o ? o.label : ''}{o?.address ? ` · ${o.address}` : ''}
              </span>
            </div>
            <div class="node-meta num">
              {#if o && o.role !== 'direct' && o.role !== 'block'}
                <Latency
                  result={app.latency[member]}
                  testing={app.testing.has(member)}
                  now={app.now}
                  inline
                />
              {/if}
              <span>
                {plural(
                  perGroup[g.name] ?? 0,
                  '条连接',
                  ['connection', 'connections'],
                  ['подключение', 'подключения', 'подключений'],
                )}
              </span>
              {#if stats}
                <span
                  title={tr(
                    '$1 累计的下载和上传',
                    'Total downloaded and uploaded via $1',
                    'Всего загружено и отправлено через $1',
                    member,
                  )}
                >
                  {tr('累计', 'Total', 'Всего')} <b>{size(stats.downloaded_bytes + stats.uploaded_bytes)}</b>
                </span>
              {/if}
            </div>
          </div>
        </Card>
      {/each}
      {#if tailnet}
        {@const first = app.tailscale[0]}
        <a
          class="ts-link"
          href={href('tailscale')}
          aria-label={tr(
            'Tailscale：$1$2',
            'Tailscale: $1$2',
            'Tailscale: $1$2',
            tailnet.label,
            tailnet.running
              ? tr('，$1 个对端在线', ', peers online: $1', ', пиров в сети: $1', tailnet.online)
              : '',
          )}
        >
          <Card label="Tailscale">
            <div class="tile">
              <div class="row-head">
                <h2>
                  Tailscale{tailnet.endpoints > 1
                    ? tr(' · $1 个端点', ' · endpoints: $1', ' · точек подключения: $1', tailnet.endpoints)
                    : ''}
                </h2>
                <span class="go"><Icon name="chevron-right" /></span>
              </div>
              <div class="node">
                <span class="node-name ts-value"><Dot tone={dotTone(tailnet.tone)} />{tailnet.label}</span>
                <span class="node-proto ellipsis">
                  {first?.node?.name ??
                    (first?.state === 'needs_login'
                      ? tr(
                          '打开查看登录链接',
                          'Open to see the sign-in link',
                          'Откройте для просмотра ссылки для входа',
                        )
                      : first?.state === 'needs_approval'
                        ? tr(
                            '在管理后台批准这台设备',
                            'Approve this device in the admin console',
                            'Одобрите устройство в консоли администратора',
                          )
                        : first?.name)}
                </span>
              </div>
              <div class="node-meta num">
                {#if tailnet.running}<span>
                    <b>{tailnet.online}</b>
                    {tr('/ $1 在线', '/ $1 online', '/ $1 в сети', tailnet.peers)}
                  </span>{/if}
                {#if first?.home_relay}<span>DERP <b>{first.home_relay}</b></span>{/if}
              </div>
            </div>
          </Card>
        </a>
      {/if}
    </div>
  {/if}

  <Card title={tr('最近', 'Recent activity', 'Недавние события')}>
    {#snippet header()}
      <a class="all" href={href('config')}>
        {ui.phone ? tr('全部', 'All', 'Все') : tr('全部时间线', 'Full timeline', 'Вся история')}
      </a>
    {/snippet}
    <ul class="events">
      {#each app.activity.slice(0, ui.phone ? 3 : 5) as a (a.key)}
        <li class:why={a.span && a.tone === 'reject'} class:done={a.span && a.tone === 'muted'}>
          <Dot tone={TONES[a.tone]} />
          {#if ui.phone}
            <span class="ev-text">
              <span class="ellipsis">{a.text}</span>
              <span class="ev-who num">{a.who}</span>
            </span>
          {:else}
            <span class="ellipsis">{a.text}</span>
            <Tag size="xs">{a.who}</Tag>
          {/if}
          <span class="when num">{a.span ?? ago(a.t, app.now)}</span>
        </li>
      {:else}
        <li class="none">{tr('还没有动态', 'No activity yet', 'Событий пока нет')}</li>
      {/each}
    </ul>
  </Card>
  <Language />
</div>

<style>
  .controls {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }
  .page {
    display: flex;
    flex-direction: column;
    gap: 16px;
  }
  .row-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    height: 24px;
  }
  h2 {
    margin: 0;
    min-width: 0;
    font-size: var(--fs-12);
    line-height: 16px;
    font-weight: 400;
    color: var(--t3);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .tiles {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(240px, 1fr));
    gap: 12px;
  }
  .tile {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 14px 0 16px;
  }
  .switch-btn {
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
  .switch-btn:hover:not(:disabled) {
    background: var(--panel-selected);
    color: var(--t1);
  }
  .switch-btn:disabled {
    opacity: 0.45;
  }
  .node {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }
  .node-name {
    font-size: var(--fs-17);
    line-height: 22px;
    font-weight: 600;
  }
  .node-proto {
    font-size: var(--fs-12);
    line-height: 16px;
    color: var(--t4);
  }
  .node-meta {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 4px 14px;
    font-size: var(--fs-12);
    line-height: 16px;
    color: var(--t3);
  }
  .node-meta > :global(*) {
    white-space: nowrap;
  }
  .node-meta b {
    font-weight: 400;
    color: var(--t1);
  }
  .latency {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
  .all {
    font-size: var(--fs-12);
  }
  .findings {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(320px, 100%), 1fr));
    gap: 12px;
  }
  .finding-list {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .finding-list li {
    border-top: 1px solid var(--line);
  }
  .finding {
    display: grid;
    grid-template-columns: 16px minmax(0, 1fr) auto;
    column-gap: 10px;
    align-items: center;
    min-height: 40px;
    padding: 8px 0;
    font-size: var(--fs-13);
    line-height: 18px;
    color: var(--reject);
  }
  a.finding:hover {
    text-decoration: none;
  }
  a.finding > :global(svg) {
    color: var(--t4);
  }
  .muted .finding {
    color: var(--t3);
  }
  .finding :global(.dot) {
    justify-self: center;
  }
  .mark {
    justify-self: center;
    color: var(--t4);
  }
  .events {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .events li {
    display: grid;
    grid-template-columns: 16px minmax(0, 1fr) auto 76px;
    column-gap: 10px;
    align-items: center;
    min-height: 40px;
    border-top: 1px solid var(--line);
    font-size: var(--fs-13);
  }
  .events li :global(.dot) {
    justify-self: center;
  }
  /* A conclusion: orange while it tells why, gray once handled or ended. */
  .events .why .ellipsis {
    color: var(--reject);
  }
  .events .done .ellipsis {
    color: var(--t3);
  }
  .events .none {
    display: block;
    padding: 10px 0;
    color: var(--t4);
  }
  .when {
    text-align: right;
    font-size: var(--fs-12);
    color: var(--t4);
  }
  .chip-link:hover {
    text-decoration: none;
  }
  .chip-button {
    display: inline-flex;
    padding: 0;
    border: 0;
    background: none;
    cursor: pointer;
  }

  /* Phone */
  .ts-link {
    display: flex;
    min-width: 0;
    color: inherit;
    border-radius: var(--r-card);
  }
  .ts-link > :global(.card) {
    flex: 1;
  }
  .ts-link:hover {
    text-decoration: none;
  }
  .ts-link:hover :global(.card) {
    border-color: var(--panel-line-hover);
  }
  .go {
    display: inline-flex;
    color: var(--t4);
  }
  .ts-value {
    display: inline-flex;
    align-items: center;
    gap: 8px;
  }
  .phone-list {
    border-radius: var(--r-card);
    background: var(--panel-card);
    border: 1px solid var(--line);
    overflow: hidden;
  }
  .phone-row {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto auto;
    column-gap: 8px;
    align-items: center;
    min-height: 56px;
    padding: 0 14px 0 16px;
    color: var(--t1);
    text-decoration: none;
  }
  .phone-row + .phone-row {
    border-top: 1px solid var(--line);
  }
  .phone-row:hover {
    text-decoration: none;
  }
  .phone-row > :global(svg) {
    color: var(--t4);
  }
  .phone-text {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
  .phone-label {
    font-size: var(--fs-12);
    line-height: 16px;
    color: var(--t3);
  }
  .phone-value {
    font-size: var(--fs-14);
    line-height: 20px;
    font-weight: 500;
  }
  .phone-proto {
    font-weight: 400;
    font-size: var(--fs-13);
    color: var(--t4);
  }
  .phone-row .latency {
    font-size: var(--fs-13);
    color: var(--t2);
  }
  @media (max-width: 760px) {
    .page {
      gap: 14px;
    }
    .mode {
      flex: 1 1 180px;
      min-width: 0;
    }
    .events li {
      grid-template-columns: 12px minmax(0, 1fr) auto;
      min-height: 48px;
    }
    .ev-text {
      display: flex;
      flex-direction: column;
      min-width: 0;
      font-size: var(--fs-14);
      line-height: 19px;
    }
    .ev-who {
      font-size: var(--fs-12);
      line-height: 16px;
      color: var(--t4);
    }
  }
</style>
