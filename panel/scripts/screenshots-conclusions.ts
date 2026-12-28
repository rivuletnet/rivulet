// Screenshots of the kernel's conclusions on the cross-client sample (`apps/fixtures/conclusions`):
// the overview with every level at once and its 待处理 open, the groups' details they open, and
// the log, light and dark, at desktop and phone widths, into ../target/agent/panel/conclusions/.
//
//   node scripts/screenshots-conclusions.ts [name…]
//
// Names pick shots (`overview`, `attention`, `nodes`, `logs`); none takes them all.
import { mkdirSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium, type Browser, type Page } from 'playwright';
import { createServer, type ViteDevServer } from 'vite';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const out = join(root, '..', 'target', 'agent', 'panel', 'conclusions');
mkdirSync(out, { recursive: true });
const shots: string[] = [];
const wanted = new Set(process.argv.slice(2));
const want = (name: string) => wanted.size === 0 || wanted.has(name);

const viewports = {
  desktop: { width: 1280, height: 860, scale: 1, phone: false },
  phone: { width: 390, height: 844, scale: 2, phone: true },
} as const;
type Viewport = (typeof viewports)[keyof typeof viewports];
const SCHEMES = ['dark', 'light'] as const;
type Scheme = (typeof SCHEMES)[number];

async function mockServer(env: Record<string, string>): Promise<{ server: ViteDevServer; base: string }> {
  // The mock kernel reads these when the server loads its configuration.
  for (const k of ['RIVULET_MOCK_CAPTURE', 'RIVULET_MOCK_MANAGED', 'RIVULET_MOCK_CONCLUSIONS'])
    Reflect.deleteProperty(process.env, k);
  Object.assign(process.env, { RIVULET_MOCK_TAILSCALE: 'running' }, env);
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

async function open(browser: Browser, v: Viewport, scheme: Scheme, base: string): Promise<Page> {
  const context = await browser.newContext({
    viewport: { width: v.width, height: v.height },
    deviceScaleFactor: v.scale,
    isMobile: v.phone,
    hasTouch: v.phone,
    colorScheme: scheme,
    locale: 'zh-CN',
  });
  const page = await context.newPage();
  await page.goto(base);
  await page.getByLabel('用户名').fill('admin');
  await page.getByLabel('密码').fill('admin');
  await page.getByRole('button', { name: '登录' }).click();
  await page.getByRole('status').filter({ hasText: '运行中' }).first().waitFor();
  await page.waitForTimeout(1200);
  return page;
}

/** The whole page, or one element when `selector` is given. */
async function shot(page: Page, name: string, selector?: string): Promise<void> {
  await page.waitForTimeout(400);
  const file = join(out, `${name}.png`);
  if (selector) {
    await page.locator(selector).first().screenshot({ path: file });
  } else {
    const size = page.viewportSize();
    const height = await page.evaluate(() => document.documentElement.scrollHeight);
    if (size && height > size.height) await page.setViewportSize({ width: size.width, height });
    await page.waitForTimeout(100);
    await page.screenshot({ path: file });
    if (size) await page.setViewportSize(size);
  }
  shots.push(file);
}

type Shoot = (page: Page, base: string, scheme: Scheme) => Promise<void>;

/** Runs `shoot` against a fresh mock for each scheme and viewport. */
async function each(
  browser: Browser,
  env: Record<string, string>,
  sizes: (keyof typeof viewports)[],
  shoot: Shoot,
): Promise<void> {
  for (const scheme of SCHEMES) {
    // A fresh kernel per scheme, so both pictures start from the same state.
    const { server, base } = await mockServer(env);
    try {
      for (const size of sizes) {
        const page = await open(browser, viewports[size], scheme, base);
        await shoot(page, base, scheme);
        await page.context().close();
      }
    } finally {
      await server.close();
    }
  }
}

const SAMPLE = { RIVULET_MOCK_CONCLUSIONS: 'fixture' };

const browser = await chromium.launch().catch(() => chromium.launch({ channel: 'chrome' }));
try {
  if (want('overview')) {
    await each(browser, SAMPLE, ['desktop', 'phone'], async (page, base, scheme) => {
      const w = page.viewportSize()?.width ?? 0;
      await page.goto(`${base}#/overview`);
      // The ended ones come as events every few seconds.
      await page.waitForTimeout(3500);
      await shot(page, `overview-${w}-${scheme}`);
    });
  }
  if (want('attention')) {
    await each(browser, SAMPLE, ['desktop', 'phone'], async (page, base, scheme) => {
      const w = page.viewportSize()?.width ?? 0;
      await page.goto(`${base}#/overview`);
      await page.getByRole('button', { name: /待处理/ }).click();
      await shot(page, `attention-${w}-${scheme}`);
    });
  }
  if (want('nodes')) {
    await each(browser, SAMPLE, ['desktop', 'phone'], async (page, base, scheme) => {
      const w = page.viewportSize()?.width ?? 0;
      for (const [name, group] of [
        ['manual', '节点选择'],
        ['auto', '自动选择'],
      ] as const) {
        await page.goto(`${base}#/nodes/${encodeURIComponent(group)}`);
        // The login click left the pointer over a member row.
        await page.mouse.move(0, 0);
        await shot(page, `nodes-${name}-${w}-${scheme}`, `#group-${group}`);
      }
    });
  }
  if (want('logs')) {
    await each(browser, SAMPLE, ['desktop'], async (page, base, scheme) => {
      await page.goto(`${base}#/overview`);
      await page.waitForTimeout(3500);
      await page.goto(`${base}#/logs`);
      await shot(page, `logs-${scheme}`);
    });
  }
} finally {
  await browser.close();
}
for (const s of shots) console.log(s);
