// Screenshots of the overview's traffic card in each range, light and dark, at desktop and
// phone widths, and of the range kept after leaving the page and after a reload, into
// ../target/agent/panel/traffic/.
//
//   node scripts/screenshots-traffic.ts
import { mkdirSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium, type Page } from 'playwright';
import { createServer } from 'vite';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const out = join(root, '..', 'target', 'agent', 'panel', 'traffic');
mkdirSync(out, { recursive: true });

const viewports = {
  desktop: { width: 1280, height: 860, scale: 1, phone: false },
  phone: { width: 390, height: 844, scale: 2, phone: true },
} as const;

const server = await createServer({
  root,
  configFile: join(root, 'vite.config.ts'),
  server: { port: 0 },
  logLevel: 'warn',
});
await server.listen();
const address = server.httpServer?.address();
const base = `http://localhost:${typeof address === 'object' && address ? address.port : 5173}/`;
const browser = await chromium.launch().catch(() => chromium.launch({ channel: 'chrome' }));
const card = 'section[aria-label="流量"]';

async function shot(page: Page, name: string): Promise<void> {
  await page.waitForTimeout(600);
  const file = join(out, `${name}.png`);
  await page.locator(card).first().screenshot({ path: file });
  console.log(file);
}

for (const [size, v] of Object.entries(viewports)) {
  for (const scheme of ['light', 'dark'] as const) {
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
    // The mock's seconds fill the minute.
    await page.waitForTimeout(2500);
    const range = (name: string) => page.locator(card).getByRole('radio', { name }).click();
    await shot(page, `${size}-minute-${scheme}`);
    await range('1 小时');
    await shot(page, `${size}-hour-${scheme}`);
    await range('今天');
    await shot(page, `${size}-day-${scheme}`);
    // Another page and back, then the panel opened again.
    await page.goto(`${base}#/rules`);
    await page.waitForTimeout(500);
    await page.goto(`${base}#/overview`);
    await shot(page, `${size}-day-back-${scheme}`);
    await page.reload();
    await page.getByRole('status').filter({ hasText: '运行中' }).first().waitFor();
    await shot(page, `${size}-day-reloaded-${scheme}`);
    await range('1 分钟');
    await context.close();
  }
}

await browser.close();
await server.close();
