// Screenshots of every page at desktop and phone widths.
//
//   npm run screenshots            against the mock kernel, into ../target/agent/panel/
//   RIVULET_PANEL_URL=http://127.0.0.1:7489/ RIVULET_PANEL_USER=… RIVULET_PANEL_PASSWORD=… \
//   RIVULET_PANEL_SHOTS=../target/agent/panel/real npm run screenshots
//                                  against a running kernel that serves the panel
//
// Uses Playwright's Chromium (`npx playwright install chromium`) or, without it, Google Chrome.
import { mkdirSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium, type Page } from 'playwright';
import { createServer } from 'vite';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const out = resolve(process.env.RIVULET_PANEL_SHOTS ?? join(root, '..', 'target', 'agent', 'panel'));
mkdirSync(out, { recursive: true });
const user = process.env.RIVULET_PANEL_USER ?? 'admin';
const password = process.env.RIVULET_PANEL_PASSWORD ?? 'admin';

// A kernel given by URL, or the development server with the mock kernel.
const server = process.env.RIVULET_PANEL_URL
  ? null
  : await createServer({
      root,
      configFile: join(root, 'vite.config.ts'),
      server: { port: 0 },
      logLevel: 'warn',
    });
let base = process.env.RIVULET_PANEL_URL ?? '';
if (server) {
  await server.listen();
  const address = server.httpServer?.address();
  const port = typeof address === 'object' && address ? address.port : 5173;
  base = `http://localhost:${port}/`;
}

// Playwright's own Chromium when installed, otherwise the system Chrome.
const browser = await chromium.launch().catch(() => chromium.launch({ channel: 'chrome' }));
const shots: string[] = [];

async function signIn(page: Page): Promise<void> {
  await page.goto(base);
  await page.getByLabel('用户名').fill(user);
  await page.getByLabel('密码').fill(password);
  await page.getByRole('button', { name: '登录' }).click();
  await page.getByRole('status').filter({ hasText: '运行中' }).first().waitFor();
}

/** A line of the editor, scrolled into view: the editor renders only what is near the screen. */
async function editorLine(page: Page, text: string) {
  const line = page.locator('.cm-line', { hasText: text });
  for (let i = 0; i < 12 && !(await line.count()); i++) {
    await page.mouse.wheel(0, 400);
    await page.waitForTimeout(150);
  }
  await line.scrollIntoViewIfNeeded();
  return line;
}

async function shot(page: Page, name: string, full = true): Promise<void> {
  await page.waitForTimeout(400);
  const file = join(out, `${name}.png`);
  // Grow the viewport to the whole page so fixed and sticky parts (sidebar, tab bar)
  // sit where they would at the end of the page, then restore it. The text editor
  // scrolls itself, so its page is taken as the screen shows it.
  const size = page.viewportSize();
  const height = await page.evaluate(() => document.documentElement.scrollHeight);
  if (full && size && height > size.height) await page.setViewportSize({ width: size.width, height });
  await page.waitForTimeout(100);
  await page.screenshot({ path: file });
  if (size) await page.setViewportSize(size);
  shots.push(file);
}

const viewports = [
  { name: 'desktop', width: 1280, height: 860, scale: 1 },
  { name: 'phone', width: 390, height: 844, scale: 2 },
];

try {
  for (const v of viewports) {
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
    await shot(page, `login-${v.width}`);
    await signIn(page);
    await page.waitForTimeout(2500);

    await page.goto(`${base}#/overview`);
    if (v.name === 'desktop') {
      // Point at a bar to show the tooltip.
      const plot = page.getByRole('slider').first();
      const box = await plot.boundingBox();
      if (box) await page.mouse.move(box.x + box.width * 0.78, box.y + box.height * 0.5);
    }
    await shot(page, `overview-${v.width}`);

    await page.goto(`${base}#/nodes`);
    await shot(page, `nodes-${v.width}`);

    // Its other pages: `scripts/screenshots-insight.ts`.
    await page.goto(`${base}#/insight`);
    await shot(page, `insight-${v.width}`);

    await page.goto(`${base}#/config`);
    await shot(page, `config-${v.width}`);
    // The configuration editor, with a port changed in the text: checked by the kernel,
    // with the diff and the impact beside it.
    await page.getByRole('link', { name: '编辑配置文件' }).click();
    await page.locator('.cm-content').waitFor();
    await page.waitForTimeout(600);
    if (!process.env.RIVULET_PANEL_URL) {
      // The port is the end of a `host:port` string: select it from the line's end.
      const line = await editorLine(page, ':8443');
      const text = (await line.textContent()) ?? '';
      await line.click();
      await page.keyboard.press('End');
      for (let i = text.length - (text.indexOf(':8443') + 5); i > 0; i--)
        await page.keyboard.press('ArrowLeft');
      for (let i = 0; i < 4; i++) await page.keyboard.press('Shift+ArrowLeft');
      await page.keyboard.type('9443');
      await page.mouse.move(0, 0);
      await page.getByText('检查通过').first().waitFor();
    }
    await shot(page, `config-edit-${v.width}`, false);
    await page.getByRole('radio', { name: '表单' }).click();
    await page.waitForTimeout(600);
    await shot(page, `config-form-${v.width}`);

    await page.goto(`${base}#/logs`);
    await shot(page, `logs-${v.width}`);

    if (v.name === 'desktop') {
      await page.goto(`${base}#/overview`);
      await page.keyboard.press('Meta+k');
      await page.keyboard.type('api.example.com');
      await page.waitForTimeout(600);
      await shot(page, `palette-${v.width}`);
    }
    await context.close();
  }
} finally {
  await browser.close();
  await server?.close();
}

for (const s of shots) console.log(s);
