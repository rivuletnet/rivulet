// Screenshots of the Tailscale page and the overview in each endpoint state, at desktop
// and phone widths, into ../target/agent/panel/tailscale/.
//
//   node scripts/screenshots-tailscale.ts
//       mock kernel: needing login (admin and read-only), the login completing, running
//   RIVULET_PANEL_URL=http://127.0.0.1:7489/ RIVULET_PANEL_USER=… RIVULET_PANEL_PASSWORD=… \
//   node scripts/screenshots-tailscale.ts
//       a running kernel (named `none`: meant for one without Tailscale endpoints)
import { mkdirSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium, type Browser, type Page } from 'playwright';
import { createServer, type ViteDevServer } from 'vite';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const out = join(root, '..', 'target', 'agent', 'panel', 'tailscale');
mkdirSync(out, { recursive: true });
const shots: string[] = [];

const viewports = [
  { name: 'desktop', width: 1280, height: 860, scale: 1 },
  { name: 'phone', width: 390, height: 844, scale: 2 },
] as const;
type Viewport = (typeof viewports)[number];

async function mockServer(
  tailscale: 'needs_login' | 'running',
): Promise<{ server: ViteDevServer; base: string }> {
  // The mock kernel reads this when the server loads its configuration.
  process.env.RIVULET_MOCK_TAILSCALE = tailscale;
  const server = await createServer({
    root,
    configFile: join(root, 'vite.config.ts'),
    server: { port: 0 },
    logLevel: 'warn',
  });
  await server.listen();
  const address = server.httpServer?.address();
  const port = typeof address === 'object' && address ? address.port : 5173;
  return { server, base: `http://localhost:${port}/` };
}

async function open(
  browser: Browser,
  v: Viewport,
  base: string,
  user: string,
  password: string,
): Promise<Page> {
  const context = await browser.newContext({
    viewport: { width: v.width, height: v.height },
    deviceScaleFactor: v.scale,
    isMobile: v.name === 'phone',
    hasTouch: v.name === 'phone',
    colorScheme: 'dark',
    locale: 'zh-CN',
  });
  const page = await context.newPage();
  await page.goto(base);
  await page.getByLabel('用户名').fill(user);
  await page.getByLabel('密码').fill(password);
  await page.getByRole('button', { name: '登录' }).click();
  await page.getByRole('status').filter({ hasText: '运行中' }).first().waitFor();
  await page.waitForTimeout(1500);
  return page;
}

async function shot(page: Page, name: string): Promise<void> {
  await page.waitForTimeout(400);
  const file = join(out, `${name}.png`);
  const size = page.viewportSize();
  const height = await page.evaluate(() => document.documentElement.scrollHeight);
  if (size && height > size.height) await page.setViewportSize({ width: size.width, height });
  await page.waitForTimeout(100);
  await page.screenshot({ path: file });
  if (size) await page.setViewportSize(size);
  shots.push(file);
}

async function both(page: Page, base: string, state: string, width: number): Promise<void> {
  await page.goto(`${base}#/overview`);
  await shot(page, `overview-${state}-${width}`);
  await page.goto(`${base}#/tailscale`);
  await shot(page, `tailscale-${state}-${width}`);
}

const browser = await chromium.launch().catch(() => chromium.launch({ channel: 'chrome' }));
try {
  if (process.env.RIVULET_PANEL_URL) {
    const base = process.env.RIVULET_PANEL_URL;
    for (const v of viewports) {
      const page = await open(
        browser,
        v,
        base,
        process.env.RIVULET_PANEL_USER ?? 'admin',
        process.env.RIVULET_PANEL_PASSWORD ?? 'admin',
      );
      await both(page, base, 'none', v.width);
      await page.context().close();
    }
  } else {
    const waiting = await mockServer('needs_login');
    for (const v of viewports) {
      const page = await open(browser, v, waiting.base, 'admin', 'admin');
      await both(page, waiting.base, 'needs-login', v.width);
      await page.context().close();
    }
    // A read-only account sees no login link.
    const viewer = await open(browser, viewports[0], waiting.base, 'viewer', 'viewer');
    await viewer.goto(`${waiting.base}#/tailscale`);
    await shot(viewer, 'tailscale-needs-login-viewer-1280');
    await viewer.context().close();
    // Logging in: the mock approves a few seconds later and the page follows the event.
    const login = await open(browser, viewports[0], waiting.base, 'admin', 'admin');
    await login.goto(`${waiting.base}#/tailscale`);
    await login.getByRole('button', { name: '登录', exact: true }).click();
    await login.getByText('运行中', { exact: true }).first().waitFor({ timeout: 15_000 });
    await shot(login, 'tailscale-after-login-1280');
    await login.context().close();
    await waiting.server.close();

    const running = await mockServer('running');
    for (const v of viewports) {
      const page = await open(browser, v, running.base, 'admin', 'admin');
      await both(page, running.base, 'running', v.width);
      // One peer opened, to show the details.
      await page
        .getByRole('button', { name: /home-router/ })
        .first()
        .click();
      await shot(page, `tailscale-running-detail-${v.width}`);
      await page.context().close();
    }
    await running.server.close();
  }
} finally {
  await browser.close();
}
for (const s of shots) console.log(s);
