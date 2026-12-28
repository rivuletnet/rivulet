<script lang="ts">
  import { tailscaleState, WORDS } from '../words';
  import type { TailscalePeer, TailscaleStatus } from '../api/schema.gen';
  import Button from '../components/Button.svelte';
  import Card from '../components/Card.svelte';
  import Dot from '../components/Dot.svelte';
  import Icon from '../components/Icon.svelte';
  import PageHeader from '../components/PageHeader.svelte';
  import Segmented from '../components/Segmented.svelte';
  import Tag from '../components/Tag.svelte';
  import { ago, span } from '../format';
  import { useApp } from '../stores/context';
  import { ui } from '../stores/ui.svelte';
  import {
    STATE_LABELS,
    dotTone,
    errorCategory,
    errorLabel,
    matchesPeer,
    pathLabel,
    peerTone,
    shortName,
    sortPeers,
    stateTone,
    taildropLine,
    wakeRelayLabel,
  } from '../tailscale';

  const app = useApp();

  let query = $state('');
  let show = $state<'all' | 'online'>('all');
  /** Expanded peer rows, by endpoint and peer name. */
  let open = $state<Record<string, boolean>>({});
  let busy = $state<string | null>(null);

  const canLogin = $derived(app.can('tailscale.login'));

  async function login(tag: string) {
    busy = tag;
    await app.run(() => app.tailscaleLogin(tag), '登录失败');
    busy = null;
  }

  async function copy(text: string) {
    try {
      await navigator.clipboard.writeText(text);
      app.toast('已复制');
    } catch {
      app.toast('浏览器不允许复制，请手动选中', 'danger');
    }
  }

  /** Only web links are rendered as links. */
  const safeUrl = (url: string | null | undefined) => (url && /^https?:\/\//i.test(url) ? url : null);

  function peers(s: TailscaleStatus): TailscalePeer[] {
    return sortPeers(s.peers ?? []).filter((p) => (show === 'all' || p.online) && matchesPeer(p, query));
  }

  function toggle(key: string) {
    open = { ...open, [key]: !open[key] };
  }

  function expiry(ms: number | null | undefined): string {
    if (!ms) return '不过期';
    return ms > app.now ? `${span(ms - app.now)}后` : WORDS.expired;
  }
</script>

{#snippet stateTag(s: TailscaleStatus)}
  <Tag tone={stateTone(s)} size="sm">{STATE_LABELS[s.state]}</Tag>
{/snippet}

<div class="page">
  <PageHeader
    title="Tailscale"
    meta={app.tailscale.length > 1 ? `${app.tailscale.length} 个端点` : undefined}
  />

  {#if app.ready && app.tailscale.length === 0}
    <Card label="没有 Tailscale 端点">
      <div class="empty">
        <Icon name="tailnet" size={24} />
        <p class="empty-title">配置里没有 Tailscale 端点</p>
        <p class="empty-text">
          在配置的 <code>endpoints</code> 里加一个 <code>"type": "tailscale"</code> 的端点，这里就会显示它的 tailnet
          状态和对端。写法见文档里的"Tailscale 端点"。
        </p>
      </div>
    </Card>
  {/if}

  {#each app.tailscale as s (s.name)}
    {@const url = safeUrl(s.login_url)}
    {@const all = s.peers ?? []}
    {@const list = peers(s)}
    {@const online = all.filter((p) => p.online).length}
    <Card flush label="端点 {s.name}">
      <div class="ep-head">
        <Dot tone={dotTone(stateTone(s))} />
        <span class="ep-tag">{s.name}</span>
        {@render stateTag(s)}
        {#if s.error}
          <Tag tone="danger" size="sm" title={s.error}>{errorLabel(s.error)}</Tag>
        {/if}
        {#if s.state === 'running'}
          <span class="ep-count num">{online} / {all.length} 在线</span>
        {/if}
      </div>

      {#if s.error}
        <p class="ep-error num">
          最近一次失败：<span class="mono">{s.error}</span>{#if errorCategory(s.error) === s.error}
            （这个账号只能看到类别）{/if}
        </p>
      {/if}

      {#if s.state === 'needs_login'}
        <div class="login">
          <div class="login-text">
            <span class="login-title">这台设备还没有加入 tailnet</span>
            <span class="login-sub">
              {#if url}
                打开登录链接，在控制服务器上批准它，批准后这里会自动变成「{tailscaleState(
                  'running',
                )}」。「{WORDS.login}」会马上重试，链接失效时换一个新的。
              {:else if canLogin}
                点「{WORDS.login}」取得登录链接。配置了 auth key 的话，登录会直接完成。
              {:else}
                这个账号看不到登录链接。请在运行内核的机器上执行
                <code>rivulet tailscale login {s.name}</code>。
              {/if}
            </span>
          </div>
          {#if url}
            <div class="link-row">
              <a class="link mono" href={url} target="_blank" rel="noopener noreferrer" title={url}>
                <span class="ellipsis">{url}</span>
                <Icon name="external" />
              </a>
              <Button
                size="md"
                icon="copy"
                label="复制登录链接"
                title="复制登录链接"
                onclick={() => copy(url)}
              />
            </div>
          {/if}
          {#if canLogin}
            <div class="login-actions">
              {#if url}
                <Button href={url} external variant="primary" size="lg" icon="external">打开登录链接</Button>
              {/if}
              <Button
                variant={url ? 'secondary' : 'primary'}
                size="lg"
                onclick={() => login(s.name)}
                disabled={busy === s.name}
              >
                {busy === s.name ? '正在登录…' : WORDS.login}
              </Button>
            </div>
          {/if}
        </div>
      {:else if s.state === 'needs_approval'}
        <div class="login">
          <div class="login-text">
            <span class="login-title">等待管理员批准</span>
            <span class="login-sub">
              这台设备已经登录，但 tailnet
              开了设备审批，需要管理员在控制服务器的管理后台批准它。批准后几秒内这里会自动变成「{tailscaleState(
                'running',
              )}」，不需要在这边做什么，也不用重启。
            </span>
          </div>
        </div>
      {:else if s.state === 'starting'}
        <p class="starting">正在连接控制服务器…</p>
      {/if}

      {#if s.node}
        <dl class="facts num">
          <div>
            <dt>{WORDS.device}</dt>
            <dd>
              <span>{s.node.hostname}</span>
              <span class="sub ellipsis" title={s.node.name}>{s.node.name}</span>
            </dd>
          </div>
          <div>
            <dt>tailnet 地址</dt>
            <dd class="mono addrs">
              {#each s.node.addresses as a (a)}<span class="ellipsis">{a}</span>{/each}
            </dd>
          </div>
          <div>
            <dt>MagicDNS 后缀</dt>
            <dd class="ellipsis">{s.magic_dns_suffix ?? '—'}</dd>
          </div>
          <div>
            <dt>主 DERP 区域</dt>
            <dd>{s.home_relay ?? '还没选定'}</dd>
          </div>
          {#if s.wake_relay}
            <div>
              <dt>唤醒后</dt>
              <dd>{wakeRelayLabel(s.wake_relay)}</dd>
            </div>
          {/if}
          <div>
            <dt>账号</dt>
            <dd class="ellipsis">{s.node.user ?? '—'}</dd>
          </div>
          <div>
            <dt>节点密钥</dt>
            <dd>{expiry(s.node.key_expiry_ms)}</dd>
          </div>
          {#if s.taildrop}
            <div>
              <dt>文件（Taildrop）</dt>
              <dd>{taildropLine(s.taildrop)}</dd>
            </div>
          {/if}
        </dl>
      {/if}
    </Card>

    {#if s.state === 'running' || all.length}
      <Card flush label="{s.name} 的对端">
        <div class="peers-head">
          <h2>对端</h2>
          <span class="count num">{all.length} 个</span>
          <span class="grow"></span>
          <Segmented
            label="显示哪些对端"
            size="sm"
            bind:value={show}
            options={[
              { value: 'all', label: '全部' },
              { value: 'online', label: '在线' },
            ]}
          />
          <label class="filter">
            <Icon name="search" />
            <span class="sr-only">搜索对端</span>
            <input type="search" bind:value={query} placeholder="名字、地址、子网、标签" />
          </label>
        </div>

        {#if !ui.phone}
          <div class="row cols" aria-hidden="true">
            <span></span>
            <span>名字</span>
            <span>地址</span>
            <span>连接方式</span>
            <span>子网</span>
            <span>标签</span>
            <span class="r">最近在线</span>
          </div>
        {/if}
        <ul class="peers">
          {#each list as p (p.name)}
            {@const key = `${s.name}/${p.name}`}
            {@const subnets = p.subnets ?? []}
            {@const tags = p.tags ?? []}
            <li>
              <button type="button" class="row" aria-expanded={!!open[key]} onclick={() => toggle(key)}>
                <Dot
                  tone={peerTone(p)}
                  label={p.online ? '在线' : p.online === false ? '离线' : '在线状态未知'}
                />
                <span class="name">
                  <span class="host ellipsis">
                    {p.hostname}{#if p.exit_node}<Tag size="xs">出口</Tag>{/if}
                  </span>
                  <span class="sub ellipsis">
                    {#if ui.phone}
                      {p.addresses[0] ?? ''}{subnets.length ? ` · ${subnets.length} 个子网` : ''}
                    {:else}
                      {[shortName(p.name, s.magic_dns_suffix), p.os]
                        .filter((x, i) => x && (i > 0 || x !== p.hostname))
                        .join(' · ')}
                    {/if}
                  </span>
                </span>
                {#if !ui.phone}
                  <span class="addr mono ellipsis">
                    {p.addresses[0] ?? '—'}{#if p.addresses.length > 1}<span class="more">
                        +{p.addresses.length - 1}
                      </span>{/if}
                  </span>
                {/if}
                <span class="path path-{p.path}">{pathLabel(p)}</span>
                {#if !ui.phone}
                  <span class="subnets ellipsis">
                    {#if subnets.length}
                      <span class="mono">{subnets[0]}</span>{#if subnets.length > 1}<span class="more">
                          +{subnets.length - 1}
                        </span>{/if}
                      <span class="accepted" class:no={!p.subnets_accepted}>
                        {p.subnets_accepted ? '已接受' : '未接受'}
                      </span>
                    {:else}
                      <span class="none">—</span>
                    {/if}
                  </span>
                  <span class="tags">
                    {#each tags.slice(0, 2) as t (t)}<Tag size="xs">{t.replace(/^tag:/, '')}</Tag>{/each}
                    {#if tags.length > 2}<span class="more">+{tags.length - 2}</span>{/if}
                    {#if !tags.length}<span class="none">—</span>{/if}
                  </span>
                  <span class="seen r num">
                    {p.online ? '在线' : p.last_seen_ms ? ago(p.last_seen_ms, app.now) : '—'}
                  </span>
                {/if}
              </button>
              {#if open[key]}
                <dl class="detail num">
                  <div>
                    <dt>MagicDNS 名字</dt>
                    <dd class="mono">{p.name}</dd>
                  </div>
                  <div>
                    <dt>地址</dt>
                    <dd class="mono">{p.addresses.join('、')}</dd>
                  </div>
                  <div>
                    <dt>系统</dt>
                    <dd>{p.os || '—'}</dd>
                  </div>
                  <div>
                    <dt>在线</dt>
                    <dd>
                      {p.online
                        ? '在线'
                        : p.online === false
                          ? p.last_seen_ms
                            ? `离线，最近在线 ${ago(p.last_seen_ms, app.now)}`
                            : '离线'
                          : '控制服务器没有说'}
                    </dd>
                  </div>
                  <div>
                    <dt>连接方式</dt>
                    <dd>
                      {pathLabel(p)}{p.path === 'idle'
                        ? '（最近没有往来）'
                        : p.path === 'relay'
                          ? '（经 DERP 中继）'
                          : ''}
                    </dd>
                  </div>
                  <div>
                    <dt>发布的子网</dt>
                    <dd>
                      {#if subnets.length}
                        <span class="mono">{subnets.join('、')}</span>
                        <span class="accepted" class:no={!p.subnets_accepted}>
                          {p.subnets_accepted ? '已接受' : '未接受（端点没开 accept_routes）'}
                        </span>
                      {:else}—{/if}
                    </dd>
                  </div>
                  <div>
                    <dt>标签</dt>
                    <dd>{tags.length ? tags.join('、') : '—'}</dd>
                  </div>
                  <div>
                    <dt>出口节点</dt>
                    <dd>{p.exit_node_in_use ? '正在用' : p.exit_node ? '可当出口节点' : '不提供'}</dd>
                  </div>
                </dl>
              {/if}
            </li>
          {:else}
            <li class="no-peers">
              {all.length ? '没有符合条件的对端' : 'tailnet 里还没有别的设备'}
            </li>
          {/each}
        </ul>
      </Card>
    {/if}
  {/each}
</div>

<style>
  .page {
    display: flex;
    flex-direction: column;
    gap: 16px;
  }
  .empty {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 6px;
    padding: 32px 16px;
    text-align: center;
    color: var(--t4);
  }
  .empty-title {
    margin: 4px 0 0;
    font-size: var(--fs-14);
    color: var(--t1);
  }
  .empty-text {
    margin: 0;
    max-width: 480px;
    font-size: var(--fs-13);
    line-height: 20px;
    color: var(--t3);
  }
  code {
    font-family: var(--mono);
    font-size: var(--fs-12);
    color: var(--t2);
  }

  /* Endpoint */
  .ep-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    min-height: 52px;
    padding: 0 16px;
  }
  .ep-tag {
    font-size: var(--fs-14);
    line-height: 20px;
    font-weight: 600;
  }
  .ep-count {
    margin-left: auto;
    font-size: var(--fs-12);
    color: var(--t3);
  }
  .ep-error {
    margin: -4px 16px 12px;
    font-size: var(--fs-12);
    line-height: 16px;
    color: var(--danger);
  }
  .ep-error .mono {
    color: var(--t2);
  }
  .starting {
    margin: 0;
    padding: 0 16px 16px;
    font-size: var(--fs-13);
    color: var(--t3);
  }
  .login {
    display: flex;
    flex-direction: column;
    gap: 12px;
    margin: 0 16px 16px;
    padding: 14px 16px;
    border-radius: 10px;
    background: var(--temporary-tint);
    border: 1px solid var(--temporary-border);
  }
  .login-text {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .login-title {
    font-size: var(--fs-14);
    line-height: 20px;
    font-weight: 600;
    color: var(--t1);
  }
  .login-sub {
    font-size: var(--fs-12);
    line-height: 18px;
    color: var(--t3);
  }
  .link-row {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
  }
  .link {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 6px;
    height: var(--h-button);
    padding: 0 10px;
    border-radius: var(--r-control);
    background: var(--panel-page);
    border: 1px solid var(--line);
    font-size: var(--fs-12);
    color: var(--accent-text);
  }
  .link:hover {
    text-decoration: none;
    border-color: var(--accent-border);
  }
  .login-actions {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }
  .facts {
    margin: 0;
    display: grid;
    grid-template-columns: repeat(6, minmax(0, 1fr));
    border-top: 1px solid var(--line);
  }
  .facts div {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-width: 0;
    padding: 12px 16px 14px;
  }
  .facts dt {
    font-size: var(--fs-11);
    line-height: 14px;
    color: var(--t4);
  }
  .facts dd {
    margin: 0;
    display: flex;
    flex-direction: column;
    min-width: 0;
    font-size: var(--fs-13);
    line-height: 18px;
  }
  .addrs {
    font-size: var(--fs-12);
  }
  .sub {
    font-size: var(--fs-11);
    line-height: 14px;
    color: var(--t4);
  }

  /* Peers */
  .peers-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 10px;
    min-height: 48px;
    padding: 8px 16px;
  }
  h2 {
    margin: 0;
    font-size: var(--fs-12);
    line-height: 16px;
    font-weight: 400;
    color: var(--t3);
  }
  .count {
    font-size: var(--fs-12);
    color: var(--t4);
  }
  .grow {
    flex: 1;
  }
  .filter {
    display: flex;
    align-items: center;
    gap: 8px;
    height: var(--h-button);
    padding: 0 10px;
    border-radius: var(--r-control);
    border: 1px solid var(--panel-border);
    background: var(--panel-raised);
    color: var(--t3);
  }
  .filter:focus-within {
    border-color: var(--accent);
  }
  .filter input {
    width: 184px;
    border: 0;
    outline: 0;
    background: transparent;
    color: var(--t1);
    font-size: var(--fs-12);
  }
  .filter input::placeholder {
    color: var(--t4);
  }
  .peers {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .peers li {
    border-top: 1px solid var(--line);
  }
  .row {
    display: grid;
    grid-template-columns: 6px minmax(0, 1.5fr) minmax(0, 1fr) 96px minmax(0, 1.3fr) minmax(0, 1fr) 84px;
    column-gap: 14px;
    align-items: center;
    width: 100%;
    min-height: var(--h-row);
    padding: 4px 16px;
    border: 0;
    background: transparent;
    color: var(--t1);
    font-size: var(--fs-13);
    text-align: left;
  }
  button.row:hover {
    background: var(--panel-hover);
  }
  button.row[aria-expanded='true'] {
    background: var(--accent-tint-weak);
  }
  .cols {
    min-height: 28px;
    border-top: 1px solid var(--line);
    font-size: var(--fs-11);
    color: var(--t4);
  }
  .r {
    text-align: right;
  }
  .name {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
  .host {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-13);
    line-height: 18px;
  }
  .addr,
  .subnets {
    font-size: var(--fs-12);
    color: var(--t2);
  }
  .more {
    margin-left: 4px;
    font-family: var(--font);
    font-size: var(--fs-11);
    color: var(--t4);
  }
  .accepted {
    margin-left: 6px;
    font-size: var(--fs-11);
    color: var(--ok);
  }
  .accepted.no {
    color: var(--t4);
  }
  .none {
    color: var(--t4);
  }
  .path {
    justify-self: start;
    height: 20px;
    line-height: 20px;
    padding: 0 8px;
    border-radius: 10px;
    font-size: var(--fs-11);
    white-space: nowrap;
  }
  .path-direct {
    background: var(--ok-tint);
    color: var(--ok);
  }
  .path-relay {
    background: var(--accent-tint);
    color: var(--accent-text);
  }
  .path-idle {
    padding: 0;
    color: var(--t4);
  }
  .tags {
    display: flex;
    align-items: center;
    gap: 4px;
    min-width: 0;
    overflow: hidden;
  }
  .seen {
    font-size: var(--fs-12);
    color: var(--t4);
  }
  .detail {
    margin: 0;
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(220px, 1fr));
    gap: 10px 16px;
    padding: 10px 16px 14px 36px;
    background: var(--accent-tint-weak);
  }
  .detail div {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }
  .detail dt {
    font-size: var(--fs-11);
    line-height: 14px;
    color: var(--t4);
  }
  .detail dd {
    margin: 0;
    font-size: var(--fs-12);
    line-height: 18px;
    overflow-wrap: anywhere;
  }
  .no-peers {
    padding: 14px 16px;
    font-size: var(--fs-13);
    color: var(--t4);
  }

  @media (max-width: 1180px) {
    .facts {
      grid-template-columns: repeat(3, minmax(0, 1fr));
    }
  }
  @media (max-width: 760px) {
    .facts {
      grid-template-columns: repeat(2, minmax(0, 1fr));
    }
    .peers-head .grow {
      display: none;
    }
    .peers-head h2 {
      flex: 1;
    }
    .filter {
      flex-basis: 100%;
      height: 36px;
    }
    .filter input {
      flex: 1;
      width: auto;
      font-size: var(--fs-14);
    }
    .row {
      grid-template-columns: 6px minmax(0, 1fr) auto;
      column-gap: 12px;
      min-height: 56px;
    }
    .host {
      font-size: var(--fs-14);
      line-height: 20px;
    }
    .sub {
      font-size: var(--fs-12);
      line-height: 16px;
    }
    .detail {
      grid-template-columns: minmax(0, 1fr);
      padding-left: 34px;
    }
    .link-row .link {
      height: 36px;
    }
    .login-actions :global(.btn) {
      flex: 1;
    }
  }
</style>
