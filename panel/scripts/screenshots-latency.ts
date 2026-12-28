// Screenshots for latency tests, flow names, memory, rule sets and the Tailscale approval
// state, at desktop and phone widths, into ../target/agent/panel/latency/.
//
//   node scripts/screenshots-latency.ts
import { mkdirSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium, type Browser, type Page } from 'playwright';
import { createServer, type ViteDevServer } from 'vite';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const out = join(root, '..', 'target', 'agent', 'panel', 'latency');
mkdirSync(out, { recursive: true });
const shots: string[] = [];

const viewports = [
  { name: 'desktop', width: 1280, height: 860, scale: 1 },
  { name: 'phone', width: 390, height: 844, scale: 2 },
] as const;
type Viewport = (typeof viewports)[number];

async function mockServer(tailscale: string): Promise<{ server: ViteDevServer; base: string }> {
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

async function open(browser: Browser, v: Viewport, base: string): Promise<Page> {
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
  await page.getByLabel('用户名').fill('admin');
  await page.getByLabel('密码').fill('admin');
  await page.getByRole('button', { name: '登录' }).click();
  await page.getByRole('status').filter({ hasText: '运行中' }).first().waitFor();
  await page.waitForTimeout(1500);
  return page;
}

async function shot(page: Page, name: string): Promise<void> {
  await page.waitForTimeout(300);
  const file = join(out, `${name}.png`);
  const size = page.viewportSize();
  const height = await page.evaluate(() => document.documentElement.scrollHeight);
  if (size && height > size.height) await page.setViewportSize({ width: size.width, height });
  await page.waitForTimeout(100);
  await page.screenshot({ path: file });
  if (size) await page.setViewportSize(size);
  shots.push(file);
}

const browser = await chromium.launch().catch(() => chromium.launch({ channel: 'chrome' }));
try {
  const { server, base } = await mockServer('running');
  for (const v of viewports) {
    const page = await open(browser, v, base);
    await page.goto(`${base}#/nodes`);
    await shot(page, `nodes-before-${v.width}`);
    await page.getByRole('button', { name: '全部测速' }).click();
    await page.waitForTimeout(700);
    await shot(page, `nodes-testing-${v.width}`);
    await page.waitForTimeout(4000);
    await shot(page, `nodes-after-${v.width}`);

    await page.goto(`${base}#/overview`);
    await shot(page, `overview-${v.width}`);

    await page.goto(`${base}#/config`);
    await shot(page, `config-rule-sets-${v.width}`);
    await page.context().close();
  }
  await server.close();

  const waiting = await mockServer('needs_approval');
  for (const v of viewports) {
    const page = await open(browser, v, waiting.base);
    await page.goto(`${waiting.base}#/tailscale`);
    await shot(page, `tailscale-needs-approval-${v.width}`);
    await page.goto(`${waiting.base}#/overview`);
    await shot(page, `overview-needs-approval-${v.width}`);
    await page.context().close();
  }
  await waiting.server.close();
} finally {
  await browser.close();
}
for (const s of shots) console.log(s);
