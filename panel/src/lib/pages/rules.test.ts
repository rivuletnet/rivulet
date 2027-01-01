import { flushSync, mount, unmount } from 'svelte';
import { afterEach, expect, it, vi } from 'vitest';
import { MockKernel } from '../../../mock/kernel';
import type { Kernel } from '../api/kernel';
import { quickRule } from '../rule-edit';
import { AppState } from '../stores/app.svelte';
import { appContext } from '../stores/context';
import { router } from '../stores/router.svelte';
import Rules from './Rules.svelte';

HTMLElement.prototype.scrollIntoView ??= vi.fn();
HTMLDialogElement.prototype.showModal ??= function () {
  this.open = true;
};
let component: ReturnType<typeof mount>;
afterEach(() => {
  void unmount(component);
  document.body.innerHTML = '';
  vi.restoreAllMocks();
  vi.useRealTimers();
});

function setup(readOnly = false) {
  vi.useFakeTimers();
  const kernel = new MockKernel();
  const call = vi.fn(async (method: Parameters<MockKernel['handle']>[0], params: never) =>
    kernel.handle(method, params, 'admin'),
  );
  const app = new AppState({ rpc: { call, config: async () => kernel.view() } } as unknown as Kernel);
  app.config = kernel.view();
  app.session = { username: 'test', level: readOnly ? 'read_only' : 'modify_state' };
  const target = document.createElement('div');
  document.body.appendChild(target);
  component = mount(Rules, { target, context: appContext(app) });
  flushSync();
  return { app, kernel, call };
}

function click(selector: string, text: string) {
  const button = [...document.querySelectorAll<HTMLButtonElement>(selector)].find((b) =>
    b.textContent.trim().startsWith(text),
  );
  if (!button) throw Error('missing ' + text);
  button.click();
  flushSync();
}

function typeNote(text: string) {
  const input = document.querySelector('textarea');
  if (!input) throw Error('missing comment field');
  input.value = text;
  input.dispatchEvent(new Event('input', { bubbles: true }));
  flushSync();
}
const warn = () => !window.dispatchEvent(new Event('beforeunload', { cancelable: true }));

it('keeps a draft until a confirmed write, then continues to the chosen rule and offers guarded undo', async () => {
  const { app, kernel, call } = setup();
  const initial = kernel.view();
  click('.rules .main', 'AI 服务');
  expect(warn()).toBe(false);
  const original = document.querySelector('textarea')?.value ?? '';
  typeNote('第一行\n第二行');
  expect(warn()).toBe(true);
  typeNote(original);
  expect(warn()).toBe(false);
  typeNote('第一行\n第二行');
  click('.rules .main', '开发');
  await vi.advanceTimersByTimeAsync(1);
  click('dialog button', '继续编辑');
  expect(document.querySelector('textarea')?.value).toBe('第一行\n第二行');
  expect(kernel.view().file.text).toBe(initial.file.text);
  click('.rules .main', '开发');
  await vi.advanceTimersByTimeAsync(1);
  click('dialog button', '保存');
  await vi.advanceTimersByTimeAsync(1);
  expect(kernel.view().file.text).toContain('// 第二行');
  expect(document.querySelector('.edit h2')?.textContent).toBe('开发');
  expect(warn()).toBe(false);
  const toast = app.toasts.find((t) => t.undo);
  if (!toast) throw Error('missing undo');
  const made = kernel.view().generation;
  await app.undo(toast);
  expect(call).toHaveBeenCalledWith(
    'config.rollback',
    expect.objectContaining({ generation: initial.generation, base_generation: made }),
  );
  expect(kernel.view().file).toEqual(initial.file);
});

it('sends the original rule name without a translated action in a temporary change', async () => {
  const { call } = setup();
  click('.rules .main', 'AI 服务');
  const remove = document.querySelector<HTMLButtonElement>('.edit button[aria-label="删除这条规则"]');
  if (!remove) throw Error('missing delete button');
  remove.click();
  flushSync();
  click('.edit button', '临时应用');
  await vi.advanceTimersByTimeAsync(1);
  expect(call).toHaveBeenCalledWith(
    'overlay.add',
    expect.objectContaining({ note: '− AI 服务', patch: expect.stringContaining('remove_rule') }),
  );
});

it('identifies a temporary toggle by the setting that changed', async () => {
  const { call } = setup();
  const toggle = document.querySelector<HTMLButtonElement>('.switch[aria-label="停用「AI 服务」"]');
  if (!toggle) throw Error('missing rule switch');
  toggle.click();
  flushSync();
  click('.edit button', '临时应用');
  await vi.advanceTimersByTimeAsync(1);
  expect(call).toHaveBeenCalledWith(
    'overlay.add',
    expect.objectContaining({
      note: '~ AI 服务 · disabled=true',
      patch: expect.stringContaining('replace_rule'),
    }),
  );
});

it('shows, edits and saves both alternatives of a mixed site rule', async () => {
  const { app, kernel } = setup();
  const value = quickRule(['news.example', '192.0.2.7'], '混合目标', { outbound: 'direct' }, true);
  const patch = JSON.stringify([{ op: 'insert_rule', section: 'rules', before: 0, value }]);
  kernel.handle('config.write', { patch }, 'admin');
  app.config = kernel.view();
  flushSync();
  expect(document.querySelector('.rules')?.textContent).toContain(
    '域名后缀 news.example 或 IP 段 192.0.2.7/32',
  );
  click('.rules .main', '混合目标');
  expect(document.querySelector('.edit')?.textContent).toContain('条件（任一满足）');
  expect(warn()).toBe(false);
  const input = document.querySelector<HTMLInputElement>('input[aria-label="IP 段的值"]');
  if (!input) throw Error('missing IP address');
  input.focus();
  input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Backspace', bubbles: true }));
  flushSync();
  input.value = '192.0.2.8/32';
  input.dispatchEvent(new Event('input', { bubbles: true }));
  input.blur();
  flushSync();
  click('.rules .main', 'AI 服务');
  await vi.advanceTimersByTimeAsync(1);
  click('dialog button', '保存');
  await vi.advanceTimersByTimeAsync(1);
  expect(kernel.view().file.config).toMatchObject({
    rules: expect.arrayContaining([
      { ...value, any: [{ domain_suffix: ['news.example'] }, { ip_cidr: ['192.0.2.8/32'] }] },
    ]),
  });
});

it('guards navigation with an unfinished chip and lets the user discard it', async () => {
  const { kernel } = setup();
  const before = kernel.view();
  click('.rules .main', 'AI 服务');
  const input = document.querySelector<HTMLInputElement>('.chips input');
  if (!input) throw Error('missing chip');
  input.focus();
  input.value = 'pending.example';
  input.dispatchEvent(new Event('input', { bubbles: true }));
  flushSync();
  expect(warn()).toBe(true);
  const next = vi.fn();
  expect(router.guard?.(next)).toBe(true);
  await vi.advanceTimersByTimeAsync(1);
  expect(next).not.toHaveBeenCalled();
  click('dialog button', '不保存');
  expect(next).toHaveBeenCalledOnce();
  expect(kernel.view()).toEqual(before);
  expect(warn()).toBe(false);
});

it('formats only paired commands in rule notes and keeps the exact text for editing', () => {
  const { app, kernel } = setup();
  const config = { rules: [{ domain: ['example.com'], to: 'direct' }], final: 'direct' };
  const current = kernel.view();
  const above = '先 `rivulet check` 再 `rivulet run`，保留单个 `';
  const beside = '用 `rivulet why example.com` 检查';
  app.config = {
    ...current,
    config,
    file: { ...current.file, config },
    overlays: [],
    rule_blocks: [{ first: 0, above, below: '检查 `<input>`' }],
    rule_comments: [{ index: 0, text: beside, beside }],
  };
  flushSync();
  const list = document.querySelector('.rules');
  expect([...document.querySelectorAll('.rules code')].map((e) => e.textContent)).toEqual([
    'rivulet check',
    'rivulet run',
    'rivulet why example.com',
    '<input>',
  ]);
  expect(list?.textContent).toContain('保留单个 `');
  expect(list?.querySelector('input')).toBeNull();
  click('.caption button', '先');
  expect(document.querySelector('textarea')?.value).toBe(above);
  click('.rules .main', '域名 example.com');
  expect(document.querySelector('textarea')?.value).toBe(beside);
  expect(warn()).toBe(false);
});

it('shows no count or bar for zero hits, and scales hits against the default route too', async () => {
  const { kernel } = setup();
  const sample = kernel.handle('route.hits', {}, 'admin');
  sample.rules.forEach((r, i) => (r.hits = i === 1 ? 1 : 0));
  sample.final = { hits: 100, last_hit_ms: Date.now() };
  const handle = kernel.handle.bind(kernel);
  vi.spyOn(kernel, 'handle').mockImplementation((method, params, user) =>
    method === 'route.hits' ? sample : handle(method, params, user),
  );
  await vi.advanceTimersByTimeAsync(5000);
  const rows = document.querySelectorAll('.rules .hits');
  expect(rows[0]?.textContent.trim()).toBe('没命中过');
  expect(rows[0]?.querySelector('.bar')).toBeNull();
  expect(rows[1]?.querySelector('i')?.style.width).toBe('1%');
  expect(document.querySelector('.final .hits b')?.textContent).toBe('100');
  expect(document.querySelector<HTMLElement>('.final .hits i')?.style.width).toBe('100%');
});

it('shows notes without offering mutation controls to viewers', () => {
  setup(true);
  click('.rules .main', 'AI 服务');
  expect(document.querySelector('.annotation')?.textContent).toContain('聊天和 API');
  expect(
    document.querySelector(
      '.rules .grip,.rules .switch,.caption button,.edit textarea,.edit input,.edit select',
    ),
  ).toBeNull();
  expect(document.body.textContent).not.toContain('新建规则');
  expect(document.body.textContent).not.toContain('写进配置');
});

it('previews a move below the same heading the file patch will use', () => {
  const { app, kernel } = setup();
  const config = {
    rules: ['ads', '统计', '办公网'].map((name, i) => ({ name, port: 80 + i, to: 'direct' })),
    final: 'direct',
  };
  const current = kernel.view();
  app.config = {
    ...current,
    config,
    file: { ...current.file, config },
    overlays: [],
    rule_blocks: [
      { first: 0, above: '广告' },
      { first: 2, above: '办公' },
    ],
  };
  flushSync();
  const grip = document.querySelector<HTMLButtonElement>('.rules .grip');
  if (!grip) throw Error('missing grip');
  grip.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true }));
  flushSync();
  expect(
    [...document.querySelectorAll('.rules .caption, .rules .rname')].map((row) => row.textContent.trim()),
  ).toEqual(['广告', '统计', '办公', 'ads', '办公网', '默认']);
});

function dragFirst() {
  const rows = [...document.querySelectorAll<HTMLElement>('.rules .row')];
  const first = rows.findIndex((row) => row.querySelector('.grip:enabled'));
  for (const [i, row] of rows.entries()) {
    vi.spyOn(row, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, (i - first) * 50, 200, 50));
  }
  const grip = rows[first]?.querySelector<HTMLButtonElement>('.grip:enabled');
  if (!grip) throw Error('missing first grip');
  grip.setPointerCapture = vi.fn();
  const pointer = (type: string, clientY: number, pointerId = 1) => {
    grip.dispatchEvent(new PointerEvent(type, { pointerId, clientY, bubbles: true, button: 0 }));
    flushSync();
  };
  pointer('pointerdown', 25);
  pointer('pointermove', 140);
  expect(document.querySelector('.rules .lifted')).toBeTruthy();
  return pointer;
}

it.each(['pointercancel', 'lostpointercapture', 'Escape', 'blur', 'pagehide', 'visibilitychange'])(
  'cancels a drag on %s even if the pointer is later released',
  (interruption) => {
    const { kernel } = setup();
    const before = kernel.view();
    const pointer = dragFirst();
    if (interruption === 'Escape') window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }));
    else if (interruption === 'blur' || interruption === 'pagehide')
      window.dispatchEvent(new Event(interruption));
    else if (interruption === 'visibilitychange') {
      vi.spyOn(document, 'hidden', 'get').mockReturnValue(true);
      document.dispatchEvent(new Event(interruption));
    } else pointer(interruption, 140);
    flushSync();
    expect(document.querySelector('.rules .lifted')).toBeNull();
    pointer('pointerup', 140);
    expect(warn()).toBe(false);
    expect(kernel.view()).toEqual(before);
  },
);

it('previews a completed drag until the user confirms it', () => {
  const { kernel } = setup();
  const before = kernel.view();
  const pointer = dragFirst();
  pointer('pointerup', 140);
  expect(document.querySelector('.rules .lifted')).toBeNull();
  expect(warn()).toBe(true);
  expect(kernel.view()).toEqual(before);
});

it('uses the release position and ignores other fingers when returning to the original row', () => {
  const { kernel } = setup();
  const before = kernel.view();
  const pointer = dragFirst();
  pointer('pointerup', 140, 2);
  expect(document.querySelector('.rules .lifted')).toBeTruthy();
  pointer('pointerup', 25);
  expect(document.querySelector('.rules .lifted')).toBeNull();
  expect(warn()).toBe(false);
  expect(kernel.view()).toEqual(before);
});

it('does not start the next edit on the version being undone', async () => {
  const { app, kernel } = setup();
  const before = kernel.view().generation;
  kernel.handle('config.write', { patch: '[]' }, 'admin');
  app.config = kernel.view();
  app.toast('已保存', 'info', { before, made: app.config.generation });
  flushSync();
  const toast = app.toasts.find((t) => t.undo);
  if (!toast) throw Error('missing undo');
  const made = app.config.generation;
  const undo = app.undo(toast);
  flushSync();
  click('.rules .main', 'AI 服务');
  expect(document.querySelector('.edit')).toBeNull();
  await undo;
  flushSync();
  expect(kernel.view().generation).toBeGreaterThan(made);
  expect(app.config.generation).toBe(kernel.view().generation);
  click('.rules .main', 'AI 服务');
  expect(document.querySelector('.edit h2')?.textContent).toBe('AI 服务');
});
