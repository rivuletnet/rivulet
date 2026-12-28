// Screenshots of 洞察 against the mock kernel's sample day, light and dark, at a desktop
// width and a phone's.
//
//   node scripts/screenshots-insight.ts [page …]   into ../target/agent/panel/insight/
//
// RIVULET_PANEL_SHOTS puts them elsewhere; RIVULET_PANEL_USER=viewer shows them read-only.
import { mkdirSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium, type Page } from 'playwright';
import { createServer } from 'vite';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const out = resolve(
  process.env.RIVULET_PANEL_SHOTS ?? join(root, '..', 'target', 'agent', 'panel', 'insight'),
);
mkdirSync(out, { recursive: true });
const user = process.env.RIVULET_PANEL_USER ?? 'admin';

const PAGES: Record<string, string> = {
  connections: '',
  discoveries: 'discoveries',
  problems: 'problems',
  problem: 'problem/1',
  'problem-past': 'problem/2',
  'problem-failing': 'problem/5',
  site: 'site/github.com',
  app: 'app/app/com.apple.Safari',
  exit: 'exit/东京 01',
  movers: 'sites',
  evidence: 'evidence/1',
  route: '@github.com:443',
};
/** What happens after the page is open. */
const STEPS: Record<string, { page: string; phone?: boolean; run: (page: Page) => Promise<void> }> = {
  link: {
    page: '',
    run: async (page) => {
      await page.locator('button.row').nth(3).click();
    },
  },
  failed: { page: '', run: (page) => page.getByRole('radio', { name: '失败' }).click() },
  groups: {
    page: '',
    phone: true,
    run: (page) => page.getByRole('button', { name: '网站', exact: true }).click(),
  },
  more: { page: '', phone: true, run: (page) => page.getByRole('button', { name: '更多' }).click() },
};
const asked = process.argv.slice(2);
const wanted = (name: string) => asked.length === 0 || asked.includes(name);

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

async function walk(width: number, scheme: 'light' | 'dark'): Promise<void> {
  const phone = width < 500;
  const height = phone ? 844 : 860;
  const context = await browser.newContext({
    viewport: { width, height },
    deviceScaleFactor: 2,
    isMobile: phone,
    hasTouch: phone,
    colorScheme: scheme,
    locale: 'zh-CN',
  });
  const page = await context.newPage();
  page.on('pageerror', (e) => console.error(`${width} ${scheme}: ${e.message}`));
  page.on('console', (m) => m.type() === 'error' && console.error(`${width} ${scheme}: ${m.text()}`));
  await page.goto(base);
  await page.getByLabel('用户名').fill(user);
  await page.getByLabel('密码').fill(user);
  await page.getByRole('button', { name: '登录' }).click();
  await page.getByRole('status').filter({ hasText: '运行中' }).first().waitFor();
  const shot = async (name: string) => {
    await page.waitForTimeout(700);
    const file = join(out, `${name}-${width}-${scheme}.png`);
    await page.screenshot({ path: file });
    console.log(file);
  };
  const open = (param: string) =>
    page.goto(`${base}#/insight${param ? `/${encodeURIComponent(param)}` : ''}`);
  for (const [name, param] of Object.entries(PAGES)) {
    if (!wanted(name)) continue;
    await open(param);
    await page.waitForTimeout(900);
    await shot(name);
  }
  for (const [name, step] of Object.entries(STEPS)) {
    if (!wanted(name) || (step.phone && !phone)) continue;
    await page.goto(`${base}#/overview`);
    await open(step.page);
    await page.waitForTimeout(900);
    await step.run(page).catch((e: unknown) => console.error(`${name}: ${String(e)}`));
    await shot(name);
  }
  await context.close();
}

try {
  await Promise.all(
    [1280, 390].flatMap((width) => (['light', 'dark'] as const).map((scheme) => walk(width, scheme))),
  );
} finally {
  await browser.close();
  await server.close();
}
