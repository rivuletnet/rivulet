import { flushSync, mount, unmount } from 'svelte';
import { afterEach, expect, it, vi } from 'vitest';
import { MockKernel } from '../../../mock/kernel';
import type { Kernel } from '../api/kernel';
import { RpcError } from '../api/rpc';
import { AppState } from '../stores/app.svelte';
import { appContext } from '../stores/context';
import { router } from '../stores/router.svelte';
import Config from './Config.svelte';
import ConfigEdit from './ConfigEdit.svelte';

let component: ReturnType<typeof mount>;
afterEach(() => {
  void unmount(component);
  router.param = null;
  document.body.innerHTML = '';
  vi.useRealTimers();
});

function button(label: string) {
  return [...document.querySelectorAll('button')].find((b) => b.textContent.trim() === label);
}

async function editor() {
  vi.useFakeTimers();
  const call = vi.fn(async (method: string, params: { config?: string }) => {
    if (method === 'config.schema') return {};
    if (method === 'config.plan')
      return { base_generation: app.config?.generation, diff: {}, file: params.config };
    return { generation: 42 };
  });
  const app = new AppState({ rpc: { call } } as unknown as Kernel);
  function select(path: string, generation: number, text = '{"final":"direct"}') {
    app.config = { file: { path, text, config: {}, from_file: true }, config: {}, generation, overlays: [] };
    flushSync();
  }
  select('/A', 40);
  router.param = 'form';
  const target = document.createElement('div');
  document.body.appendChild(target);
  component = mount(ConfigEdit, { target, context: appContext(app) });
  flushSync();
  const input = target.querySelector('textarea');
  if (!input) throw new Error('missing configuration form');
  input.value = '"block"';
  input.dispatchEvent(new Event('change', { bubbles: true }));
  flushSync();
  await vi.advanceTimersByTimeAsync(800);
  expect(button('写进配置文件并应用')?.disabled).toBe(false);
  return { select, call };
}

it('leaves an automatic config change for the viewer to describe from its patch', async () => {
  const { call } = await editor();
  button('临时应用')?.click();
  const overlay = call.mock.calls.find(([method]) => method === 'overlay.add')?.[1];
  expect(overlay).toMatchObject({ patch: expect.stringContaining('block'), base_generation: 40 });
  expect(overlay).not.toHaveProperty('note');
});

it('keeps an explicit overlay note verbatim', async () => {
  const kernel = new MockKernel();
  const call = vi.fn(async (method: Parameters<MockKernel['handle']>[0], params: never) =>
    kernel.handle(method, params, 'admin'),
  );
  const app = new AppState({ rpc: { call } } as unknown as Kernel);
  app.config = kernel.view();
  app.session = { username: 'test', level: 'modify_state' };
  component = mount(Config, { target: document.body, context: appContext(app) });
  flushSync();
  button('新增临时修改')?.click();
  flushSync();
  const note = '  我的备注 · заметка {subject}  ';
  const input = document.querySelector<HTMLInputElement>('.note-field input');
  if (!input) throw Error('missing note field');
  input.value = note;
  input.dispatchEvent(new Event('input', { bubbles: true }));
  button('预览修改')?.click();
  await vi.waitFor(() => expect(button('作为临时修改')).toBeDefined());
  button('作为临时修改')?.click();
  expect(call).toHaveBeenCalledWith('overlay.add', expect.objectContaining({ note }));
});

it('does not apply an edit to a different path with identical text and generation', async () => {
  const { select } = await editor();
  select('/B', 40);
  await vi.advanceTimersByTimeAsync(800);
  expect(button('写进配置文件并应用')?.disabled).toBe(true);
  expect(button('临时应用')?.disabled).toBe(true);
  expect(button('只写入自己的改动')).toBeUndefined();
  expect(document.querySelector('textarea')?.value).toBe('"block"');
});

it('approves a patch only for the reviewed version and path', async () => {
  const { select, call } = await editor();
  const next = '// updated\n{"final":"direct"}';
  select('/A', 41, next);
  button('只写入自己的改动')?.click();
  flushSync();
  await vi.advanceTimersByTimeAsync(800);
  expect(button('写进配置文件并应用')?.disabled).toBe(false);
  select('/A', 42, next);
  await vi.advanceTimersByTimeAsync(800);
  expect(button('写进配置文件并应用')?.disabled).toBe(true);
  button('只写入自己的改动')?.click();
  flushSync();
  await vi.advanceTimersByTimeAsync(800);
  button('写进配置文件并应用')?.click();
  expect(call).toHaveBeenCalledWith(
    'config.write',
    expect.objectContaining({ patch: expect.any(String), base_generation: 42, base_path: '/A' }),
  );
});

it('keeps the edit after an older kernel rejects the guarded request', async () => {
  const { call } = await editor();
  call.mockRejectedValueOnce(new RpcError({ code: -32602, message: 'unknown field' }));
  button('写进配置文件并应用')?.click();
  await vi.advanceTimersByTimeAsync(100);
  expect(call.mock.calls.filter(([method]) => method === 'config.write')).toEqual([
    ['config.write', { config: '{"final":"block"}', base_generation: 40, base_path: '/A' }],
  ]);
  expect(document.body.textContent).toContain('升级内核');
  expect(document.querySelector('textarea')?.value).toBe('"block"');
});

it('keeps later typing after the write and the following refresh', async () => {
  const { select } = await editor();
  button('写进配置文件并应用')?.click();
  const input = document.querySelector('textarea');
  if (!input) throw new Error('missing configuration form');
  input.value = '"direct"';
  input.dispatchEvent(new Event('change', { bubbles: true }));
  await vi.advanceTimersByTimeAsync(20);
  select('/A', 42, '{"final":"block"}');
  expect(document.querySelector('textarea')?.value).toBe('"direct"');
  expect(document.body.textContent).toContain('已修改');
});
