<script lang="ts">
  import { WORDS } from '../words';
  import { login, type Session } from '../api/auth';
  import Button from '../components/Button.svelte';
  import Icon from '../components/Icon.svelte';

  interface Props {
    onlogin: (s: Session) => void;
    /** Shown when the previous session ended. */
    notice?: string;
  }
  let { onlogin, notice = '' }: Props = $props();

  let username = $state('');
  let password = $state('');
  let busy = $state(false);
  let error = $state('');
  let waitUntil = $state(0);
  let now = $state(Date.now());
  let wait = $derived(Math.max(0, Math.ceil((waitUntil - now) / 1000)));

  $effect(() => {
    if (!waitUntil) return;
    const t = setInterval(() => (now = Date.now()), 250);
    return () => clearInterval(t);
  });

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    if (busy || wait > 0 || !username || !password) return;
    busy = true;
    error = '';
    const r = await login(username, password);
    busy = false;
    if (r.ok) {
      password = '';
      onlogin(r.session);
    } else if (r.reason === 'credentials') {
      error = '用户名或密码不对';
      password = '';
    } else if (r.reason === 'rate_limited') {
      waitUntil = Date.now() + r.retryAfterSeconds * 1000;
      now = Date.now();
      error = '尝试次数太多';
    } else if (r.reason === 'origin') {
      error = '内核拒绝了来自这个地址的登录：请直接打开内核的面板地址';
    } else {
      error = `连不上内核：${r.message}`;
    }
  }
</script>

<main class="login">
  <form class="card" onsubmit={submit} aria-labelledby="login-title">
    <div class="brand">
      <Icon name="logo" size={24} />
      <h1 id="login-title">Rivulet</h1>
    </div>
    <p class="sub">{notice || '登录后管理这台设备上的内核'}</p>
    <label>
      <span>用户名</span>
      <!-- svelte-ignore a11y_autofocus -->
      <input
        bind:value={username}
        name="username"
        autocomplete="username"
        autocapitalize="off"
        spellcheck="false"
        required
        autofocus
      />
    </label>
    <label>
      <span>密码</span>
      <input bind:value={password} name="password" type="password" autocomplete="current-password" required />
    </label>
    <p class="error num" role="alert">
      {#if error}{error}{#if wait > 0}，请 {wait} 秒后再试{/if}{/if}
    </p>
    <Button
      variant="primary"
      size="lg"
      type="submit"
      full
      disabled={busy || wait > 0 || !username || !password}
    >
      {busy ? '正在登录…' : WORDS.login}
    </Button>
  </form>
</main>

<style>
  .login {
    min-height: 100vh;
    min-height: 100dvh;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 24px 16px;
  }
  .card {
    width: min(360px, 100%);
    display: flex;
    flex-direction: column;
    gap: 14px;
    padding: 28px 24px 24px;
    border-radius: var(--r-card);
    background: var(--panel-card);
    border: 1px solid var(--line);
  }
  .brand {
    display: flex;
    align-items: center;
    gap: 10px;
    color: var(--t1);
  }
  h1 {
    margin: 0;
    font-size: var(--fs-20);
    line-height: 28px;
    font-weight: 600;
  }
  .sub {
    margin: -6px 0 6px;
    font-size: var(--fs-13);
    line-height: 18px;
    color: var(--t3);
  }
  label {
    display: flex;
    flex-direction: column;
    gap: 6px;
    font-size: var(--fs-12);
    line-height: 16px;
    color: var(--t3);
  }
  input {
    height: 36px;
    padding: 0 12px;
    border-radius: var(--r-control);
    border: 1px solid var(--panel-border);
    background: var(--panel-raised);
    color: var(--t1);
    font-size: var(--fs-14);
    outline: none;
  }
  input:focus {
    border-color: var(--accent);
    box-shadow: 0 0 0 3px var(--accent-ring);
  }
  .error {
    margin: -4px 0 0;
    min-height: 16px;
    font-size: var(--fs-12);
    line-height: 16px;
    color: var(--danger);
  }
  @media (max-width: 760px) {
    input {
      height: 44px;
      font-size: var(--fs-17);
    }
  }
</style>
