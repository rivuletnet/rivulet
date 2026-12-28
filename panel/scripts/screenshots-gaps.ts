// Screenshots of device capture, automatic groups, subscriptions and the managed
// configuration, and this device's settings, light and dark, at desktop and phone widths,
// into ../target/agent/panel/gaps/.
//
//   node scripts/screenshots-gaps.ts [name…]
//
// Names pick shots (`capture`, `capture-drift`, `groups`, `sources`, `cleaning`, `managed`,
// `takeover`, `device`, `device-conflict`, `light`); none takes them all.
import { mkdirSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium, type Browser, type Page } from 'playwright';
import { createServer, type ViteDevServer } from 'vite';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const out = join(root, '..', 'target', 'agent', 'panel', 'gaps');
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
  for (const k of ['RIVULET_MOCK_CAPTURE', 'RIVULET_MOCK_MANAGED']) Reflect.deleteProperty(process.env, k);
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

const browser = await chromium.launch().catch(() => chromium.launch({ channel: 'chrome' }));
try {
  if (want('capture')) {
    await each(browser, {}, ['desktop', 'phone'], async (page, base, scheme) => {
      const w = page.viewportSize()?.width ?? 0;
      await page.goto(`${base}#/overview`);
      await shot(page, `capture-${w}-${scheme}`);
    });
  }
  if (want('capture-drift')) {
    await each(
      browser,
      { RIVULET_MOCK_CAPTURE: 'drift' },
      ['desktop', 'phone'],
      async (page, base, scheme) => {
        const w = page.viewportSize()?.width ?? 0;
        await page.goto(`${base}#/overview`);
        await page.getByRole('group', { name: '接管' }).waitFor();
        await page.setViewportSize({ width: w, height: w > 400 ? 220 : 360 });
        await page.screenshot({ path: join(out, `capture-drift-top-${w}-${scheme}.png`) });
        shots.push(join(out, `capture-drift-top-${w}-${scheme}.png`));
      },
    );
  }
  if (want('groups')) {
    await each(browser, {}, ['desktop', 'phone'], async (page, base, scheme) => {
      const w = page.viewportSize()?.width ?? 0;
      await page.goto(`${base}#/nodes/自动选择`);
      await page.waitForTimeout(300);
      await shot(page, `groups-auto-card-${w}-${scheme}`, '#group-自动选择');
      if (w > 400) await shot(page, `groups-${w}-${scheme}`);
    });
  }
  if (want('sources')) {
    await each(browser, {}, ['desktop', 'phone'], async (page, base, scheme) => {
      const w = page.viewportSize()?.width ?? 0;
      await page.goto(`${base}#/config`);
      await shot(page, `sources-${w}-${scheme}`, 'section[aria-label="订阅"]');
    });
  }
  if (want('cleaning')) {
    await each(browser, {}, ['desktop', 'phone'], async (page, base, scheme) => {
      const w = page.viewportSize()?.width ?? 0;
      await page.goto(`${base}#/config`);
      const card = page.locator('section[aria-label="订阅"]');
      await card.getByRole('button', { name: /airport/ }).click();
      // A sort step and a second replacement (the rows line up), then preview.
      await card.getByLabel('添加步骤').selectOption('sort');
      await card.getByRole('button', { name: '加一条替换' }).click();
      await card.getByLabel('正则').last().fill('^(\\S+) (\\S+)$');
      await card.getByLabel('替换为').last().fill('$2 $1');
      await card.getByRole('button', { name: '预览' }).click();
      await card.getByRole('button', { name: /^改名/ }).click();
      await shot(page, `cleaning-${w}-${scheme}`, 'section[aria-label="订阅"]');
    });
  }
  if (want('managed')) {
    await each(browser, { RIVULET_MOCK_MANAGED: '1' }, ['desktop'], async (page, base, scheme) => {
      await page.goto(`${base}#/config`);
      await shot(page, `managed-${scheme}`, 'section[aria-label="托管"]');
      await page.locator('section[aria-label="托管"]').getByRole('button', { name: '接管…' }).click();
      await shot(page, `takeover-confirm-${scheme}`, 'section[aria-label="托管"]');
      await shot(page, `managed-page-${scheme}`);
    });
  }
  if (want('device')) {
    await each(browser, {}, ['desktop', 'phone'], async (page, base, scheme) => {
      const w = page.viewportSize()?.width ?? 0;
      await page.goto(`${base}#/device`);
      await page.getByRole('heading', { name: '本机', level: 1 }).waitFor();
      await shot(page, `device-${w}-${scheme}`);
    });
  }
  if (want('device-conflict')) {
    await each(browser, {}, ['desktop'], async (page, base, scheme) => {
      await page.goto(`${base}#/device`);
      const port = page
        .locator('section[aria-label="本机代理"]')
        .getByLabel('端口', { exact: false })
        .first();
      await port.fill('7891');
      // Another tab changes the same settings first.
      const other = await page.context().newPage();
      await other.goto(`${base}#/device`);
      await other
        .locator('section[aria-label="本机代理"]')
        .getByLabel('端口', { exact: false })
        .first()
        .fill('7899');
      await other.getByRole('button', { name: '保存' }).click();
      await other.getByText(/本机设置已保存/).waitFor();
      await other.close();
      await page.getByRole('button', { name: '保存' }).click();
      await page.getByRole('alert').first().waitFor();
      await shot(page, `device-conflict-${scheme}`);
    });
  }
  if (want('light')) {
    await each(browser, {}, ['desktop'], async (page, base, scheme) => {
      for (const p of ['overview', 'nodes', 'insight', 'rules', 'config', 'logs']) {
        await page.goto(`${base}#/${p}`);
        await shot(page, `page-${p}-${scheme}`);
      }
    });
  }
} finally {
  await browser.close();
}
for (const s of shots) console.log(s);
