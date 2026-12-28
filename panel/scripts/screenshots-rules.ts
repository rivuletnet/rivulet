// Screenshots for the rules page, the configuration editor and its form view, and node and
// group editing, at desktop and phone widths, into ../target/agent/panel/rules/.
//
//   node scripts/screenshots-rules.ts [name…]   # only the shots whose name contains one
import { mkdirSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium, type Browser, type Page } from 'playwright';
import { createServer, type ViteDevServer } from 'vite';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const out = join(root, '..', 'target', 'agent', 'panel', 'rules');
mkdirSync(out, { recursive: true });
const shots: string[] = [];
const only = process.argv.slice(2);

const viewports = [
  { name: 'desktop', width: 1280, height: 860, scale: 1 },
  { name: 'phone', width: 390, height: 844, scale: 2 },
] as const;
type Viewport = (typeof viewports)[number];

async function mockServer(): Promise<{ server: ViteDevServer; base: string }> {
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
  page.on('pageerror', (e) => console.error(`[${v.name}] page error:`, e.message));
  await page.goto(base);
  await page.getByLabel('用户名').fill('admin');
  await page.getByLabel('密码').fill('admin');
  await page.getByRole('button', { name: '登录' }).click();
  await page.getByRole('status').filter({ hasText: '运行中' }).first().waitFor();
  await page.waitForTimeout(1200);
  return page;
}

async function shot(page: Page, name: string, full = true): Promise<void> {
  await page.waitForTimeout(400);
  const file = join(out, `${name}.png`);
  const size = page.viewportSize();
  const height = await page.evaluate(() => document.documentElement.scrollHeight);
  if (full && size && height > size.height) await page.setViewportSize({ width: size.width, height });
  await page.waitForTimeout(150);
  await page.screenshot({ path: file });
  if (size) await page.setViewportSize(size);
  shots.push(file);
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

const want = (name: string) => !only.length || only.some((o) => name.includes(o));

const scenes: Record<string, (page: Page, base: string, v: Viewport) => Promise<void>> = {
  async 'rules-list'(page, base) {
    await page.goto(`${base}#/rules`);
    await page.waitForTimeout(800);
  },
  async 'rules-edit'(page, base) {
    await page.goto(`${base}#/rules`);
    await page.waitForTimeout(600);
    await page.locator('.rules .main').filter({ hasText: 'AI 服务' }).first().click();
    // Without api.example.com, those flows fall through to 旧的 API 直连.
    await page.getByRole('button', { name: '去掉 api.example.com' }).click();
    await page.getByRole('button', { name: '+ 添加排除' }).click();
    await page.locator('.cond').last().locator('select').nth(1).selectOption('mode');
    await page.getByLabel('模式的值').fill('global');
    await page.getByLabel('模式的值').press('Enter');
    await page.waitForTimeout(900);
  },
  async 'rules-try'(page, base) {
    await page.goto(`${base}#/rules`);
    await page.waitForTimeout(600);
    await page.getByPlaceholder('搜索规则或试一个域名…').fill('img.example.org');
    await page.waitForTimeout(900);
  },
  async 'config-text'(page, base) {
    await page.goto(`${base}#/config/edit`);
    await page.locator('.cm-content').waitFor();
    await page.waitForTimeout(800);
    // A port out of range on the Snell node…
    const snell = await editorLine(page, '8443');
    await snell.locator('span', { hasText: /^8443$/ }).dblclick();
    await page.keyboard.type('80443');
    // …and a field being typed into a Naive node.
    const naive = await editorLine(page, 'us-01.example.org');
    await naive.locator('span', { hasText: /^443$/ }).dblclick();
    await page.keyboard.press('ArrowRight');
    await page.keyboard.type(', "pa', { delay: 60 });
    await page.mouse.move(0, 0);
    await page.waitForTimeout(1500);
  },
  async 'config-form'(page, base) {
    await page.goto(`${base}#/config/form`);
    await page.getByRole('button', { name: /东京 02/ }).click();
    await page.getByLabel('server_port').fill('8443');
    await page.getByLabel('server_port').press('Tab');
    await page.waitForTimeout(1500);
  },
  async 'config-ready'(page, base) {
    await page.goto(`${base}#/config/edit`);
    await page.locator('.cm-content').waitFor();
    await page.waitForTimeout(800);
    const snell = await editorLine(page, '8443');
    await snell.locator('span', { hasText: /^8443$/ }).dblclick();
    await page.keyboard.type('9443');
    await page.mouse.move(0, 0);
    await page.waitForTimeout(2000);
  },
  async 'config-conflict'(page, base) {
    // Editing the Snell port while another tab writes the file: the editor asks what to do.
    await page.goto(`${base}#/config/edit`);
    await page.locator('.cm-content').waitFor();
    await page.waitForTimeout(800);
    const snell = await editorLine(page, '8443');
    await snell.locator('span', { hasText: /^8443$/ }).dblclick();
    await page.keyboard.type('9443');
    const other = await page.context().newPage();
    await other.goto(`${base}#/config/edit`);
    await other.locator('.cm-content').waitFor();
    await other.waitForTimeout(800);
    // Flips a switch, so that every run changes the file.
    const line = await editorLine(other, 'accept_routes');
    const flag = line.locator('span', { hasText: /^(true|false)$/ });
    const was = await flag.innerText();
    await flag.dblclick();
    await other.keyboard.type(was === 'true' ? 'false' : 'true');
    await other.getByRole('button', { name: '写进配置文件并应用' }).click({ timeout: 10_000 });
    await other
      .getByText(/已写进配置文件/)
      .first()
      .waitFor();
    await other.close();
    await page.mouse.move(0, 0);
    await page.getByRole('alert').filter({ hasText: '被别处改过' }).waitFor();
    await page.waitForTimeout(1500);
    // The prompt sits above the editor: on a phone the page has scrolled past it.
    await page.evaluate(() => window.scrollTo(0, 0));
  },
  async 'config-conflict-patch'(page, base, v) {
    await scenes['config-conflict']?.(page, base, v);
    await page.getByRole('button', { name: '只写入自己的改动' }).click();
    await page.waitForTimeout(1500);
  },
  async 'nodes-drag'(page, base, v) {
    await page.goto(`${base}#/nodes`);
    await page.getByRole('button', { name: '编辑组和节点' }).click();
    await page.waitForTimeout(400);
    // 美国 01 becomes the default, then 香港 01 is dragged to the top, mid-way.
    await page.getByRole('button', { name: '设为默认：美国 01' }).first().click();
    const grip = page.getByRole('button', { name: /调整 香港 01 在 节点选择/ });
    await grip.scrollIntoViewIfNeeded();
    const box = await grip.boundingBox();
    if (box) {
      await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
      await page.mouse.down();
      for (let i = 1; i <= 12; i++)
        await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2 - i * 8);
    }
    void v;
  },
  async 'nodes-edit'(page, base) {
    // An existing Snell node: its type is fixed, the mode's values have names.
    await page.goto(`${base}#/nodes`);
    await page.getByRole('button', { name: '编辑组和节点' }).click();
    await page.locator('.all').getByRole('button', { name: '香港 02', exact: true }).click();
    await page.getByRole('button', { name: /^更多/ }).click();
    await page.waitForTimeout(300);
  },
  async 'nodes-template'(page, base) {
    // A new node from the HTTPS proxy 公司, switched to SOCKS5: the shared fields stay.
    await page.goto(`${base}#/nodes`);
    await page.getByRole('button', { name: '编辑组和节点' }).click();
    await page.locator('.all').getByRole('button', { name: '公司', exact: true }).click();
    await page.getByRole('button', { name: '以此为模板新建' }).click();
    await page.getByLabel('类型').selectOption('socks');
    await page.waitForTimeout(300);
  },
  async 'nodes-add'(page, base) {
    await page.goto(`${base}#/nodes`);
    await page.getByRole('button', { name: '添加节点' }).first().click();
    await page.waitForTimeout(300);
    await page
      .getByPlaceholder(/naive\+https/)
      .fill('naive+https://REPLACE_ME:REPLACE_ME@tokyo-03.example.com:443?padding=1#%E4%B8%9C%E4%BA%AC%2003');
    await page.waitForTimeout(400);
  },
  async 'nodes-review'(page, base) {
    await page.goto(`${base}#/nodes`);
    await page.getByRole('button', { name: '添加节点' }).first().click();
    await page
      .getByPlaceholder(/naive\+https/)
      .fill(
        '{ "type": "naive", "tag": "东京 03", "server": "tokyo-03.example.com", "server_port": 443, "username": "REPLACE_ME", "password": "REPLACE_ME", "tls": { "enabled": true, "server_name": "tokyo-03.example.com" } }',
      );
    await page.getByRole('button', { name: '写进配置' }).click();
    await page.waitForTimeout(1000);
  },
  async 'quick-rule'(page, base) {
    await page.goto(`${base}#/insight/${encodeURIComponent('@chat.example.com:443')}`);
    await page.waitForTimeout(800);
    await page.getByRole('button', { name: '直连', exact: true }).click();
    await page.waitForTimeout(900);
  },
  async outdated(page, base) {
    // The daemon now reports another build; the next refresh notices.
    process.env.RIVULET_MOCK_BUILD = '0.1.0-mock+1111111';
    await page.goto(`${base}#/rules`);
    await page.waitForTimeout(400);
    // Disabling 开发 for an hour, or revoking that when an earlier run left it: either
    // applies a new configuration.
    await page.getByRole('switch', { name: /「开发」/ }).click();
    const apply = page.getByRole('button', { name: '临时应用', exact: true });
    if (await apply.isVisible().catch(() => false)) await apply.click();
    await page.waitForTimeout(1200);
    delete process.env.RIVULET_MOCK_BUILD;
  },
  async 'quick-rule-wide'(page, base) {
    await page.goto(`${base}#/insight/${encodeURIComponent('@cdn.example.org:443')}`);
    await page.waitForTimeout(800);
    await page.getByRole('button', { name: '代理', exact: true }).click();
    await page.getByLabel(/放宽到/).check();
    await page.waitForTimeout(900);
  },
  async 'nodes-surge'(page, base) {
    await page.goto(`${base}#/nodes`);
    await page.getByRole('button', { name: '添加节点' }).first().click();
    await page
      .getByPlaceholder(/naive\+https/)
      .fill('香港 04 = snell, hk-04.example.net, 8443, psk=REPLACE_ME, version=4, obfs=http, tfo=true');
    await page.waitForTimeout(400);
  },
  async 'config-hidden'(page, base) {
    await page.goto(`${base}#/config/edit`);
    await page.locator('.cm-content').waitFor();
    await page.waitForTimeout(600);
    // Renaming an account whose hash is hidden: nothing to keep, so the kernel refuses.
    const line = await editorLine(page, '"viewer"');
    await line.locator('span', { hasText: /^"viewer"$/ }).dblclick();
    await page.keyboard.type('reader');
    await page.mouse.move(0, 0);
    await page.waitForTimeout(2000);
  },
};

const browser = await chromium.launch().catch(() => chromium.launch({ channel: 'chrome' }));
const { server, base } = await mockServer();
try {
  for (const v of viewports) {
    for (const [name, run] of Object.entries(scenes)) {
      if (!want(name)) continue;
      const page = await open(browser, v, base);
      await run(page, base, v);
      await shot(
        page,
        `${name}-${v.name}`,
        !['config-text', 'config-ready', 'config-hidden', 'config-conflict', 'nodes-drag'].some((n) =>
          name.startsWith(n),
        ),
      );
      await page.context().close();
    }
  }
} finally {
  await browser.close();
  await server.close();
}
for (const s of shots) console.log(s);
