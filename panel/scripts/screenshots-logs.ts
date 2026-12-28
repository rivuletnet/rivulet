// Screenshots of the log page, light and dark, at desktop and phone widths, into
// ../target/agent/panel/logs/: the lines as sentences, one opened, and the kernel's lines.
//
//   node scripts/screenshots-logs.ts
import { mkdirSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium, type Page } from 'playwright';
import { createServer } from 'vite';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const out = join(root, '..', 'target', 'agent', 'panel', 'logs');
mkdirSync(out, { recursive: true });
const shots: string[] = [];

const viewports = {
  desktop: { width: 1280, height: 860, scale: 1, phone: false },
  phone: { width: 390, height: 844, scale: 2, phone: true },
} as const;

async function shot(page: Page, name: string): Promise<void> {
  await page.waitForTimeout(400);
  const file = join(out, `${name}.png`);
  await page.screenshot({ path: file });
  shots.push(file);
}

const browser = await chromium.launch().catch(() => chromium.launch({ channel: 'chrome' }));
try {
  for (const scheme of ['dark', 'light'] as const) {
    Object.assign(process.env, { RIVULET_MOCK_TAILSCALE: 'running' });
    const server = await createServer({
      root,
      configFile: join(root, 'vite.config.ts'),
      server: { port: 0 },
      logLevel: 'warn',
    });
    await server.listen();
    const address = server.httpServer?.address();
    const base = `http://localhost:${typeof address === 'object' && address ? address.port : 5173}/`;
    try {
      for (const [size, v] of Object.entries(viewports)) {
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
        await page.goto(`${base}#/logs`);
        const run = page.locator('.ev-main', { hasText: '香港 01 连接超时' }).first();
        await run.waitFor({ state: 'attached' });
        // Info and up, held still, from the top: yesterday's start, then today's lines.
        await page.getByRole('radio', { name: '信息' }).click();
        await page.getByRole('button', { name: '暂停' }).click();
        const scroller = page.locator('.scroller');
        await scroller.evaluate((el) => (el.scrollTop = 0));
        await shot(page, `logs-${size}-${scheme}`);
        // The run of the same error, opened.
        await run.click();
        await page.locator('.ev.open').first().scrollIntoViewIfNeeded();
        await shot(page, `logs-open-${size}-${scheme}`);
        await page.getByRole('button', { name: '原始' }).click();
        await scroller.evaluate((el) => (el.scrollTop = 0));
        await shot(page, `logs-raw-${size}-${scheme}`);
        await context.close();
      }
    } finally {
      await server.close();
    }
  }
} finally {
  await browser.close();
}
for (const s of shots) console.log(s);
