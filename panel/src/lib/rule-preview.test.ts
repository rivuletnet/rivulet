// RIVULET_BIN=../target/debug/rivulet npm test -- rule-preview
// Only an isolated kernel and loopback connections. The user's control socket is never used.
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { readFileSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { createConnection, createServer, type Socket } from 'node:net';
import { userInfo } from 'node:os';
import { resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { expect, it, vi } from 'vitest';
import type { Kernel } from './api/kernel';
import { AppState } from './stores/app.svelte';
import type { ConfigView, MethodName, Methods } from './api/schema.gen';
import { fromDraft, insertChange, moveChange, origins, quickRule, removeChange, toDraft } from './rule-edit';

const binary = process.env.RIVULET_BIN;
const ip = '127.0.0.1';
const domain = 'app-diagnose.test';
const target = { outbound: 'offline-node' };

type Call = <M extends MethodName>(method: M, params: Methods[M]['params']) => Promise<Methods[M]['result']>;
const real = it.skipIf(!binary);

async function withKernel(
  body: (call: Call, proxy: number, port: number, sockets: Socket[]) => Promise<void>,
) {
  if (!binary) return;
  const dir = mkdtempSync('/tmp/rv-panel-');
  const sockets: Socket[] = [];
  const server = createServer((socket) => sockets.push(socket));
  const reserve = createServer();
  async function listen(listener: typeof server) {
    listener.listen(0, ip);
    await once(listener, 'listening');
    const address = listener.address();
    if (!address || typeof address === 'string') throw Error('no port');
    return address.port;
  }
  const port = await listen(server);
  const proxy = await listen(reserve);
  reserve.close();
  mkdirSync(dir + '/state');
  writeFileSync(
    dir + '/state/device.jsonc',
    JSON.stringify({
      control: { unix_users: [userInfo().username] },
      proxy: { name: 'mixed-in', port: proxy },
    }),
  );
  writeFileSync(
    dir + '/config.jsonc',
    JSON.stringify({
      nodes: [{ type: 'socks', name: target.outbound, server: '127.0.0.1:17999' }],
      rules: [],
      final: 'direct',
      dns: { strategy: 'ipv4_only', hosts: { [domain]: [ip] } },
    }),
  );
  const kernel = spawn(
    resolve(binary),
    [
      '--config-dir',
      dir,
      '--state-dir',
      dir + '/state',
      '--cache-dir',
      dir + '/cache',
      '--runtime-dir',
      dir,
      'run',
      '--config',
      dir + '/config.jsonc',
    ],
    { cwd: dir, stdio: 'inherit' },
  );
  const path = dir + '/control.sock';
  try {
    await vi.waitFor(
      async () => {
        const flow = createConnection(proxy, ip);
        await once(flow, 'connect');
        flow.destroy();
      },
      { timeout: 3000 },
    );
    const call: Call = async (method, params) => {
      const socket = createConnection(path);
      sockets.push(socket);
      const lines = createInterface({ input: socket });
      socket.write(JSON.stringify({ jsonrpc: '2.0', id: 1, method, params }) + '\n');
      const [line] = await once(lines, 'line');
      socket.destroy();
      const response = JSON.parse(line as string);
      if (response.error) throw Error(JSON.stringify(response.error));
      return response.result;
    };
    await body(call, proxy, port, sockets);
  } finally {
    for (const socket of sockets) socket.destroy();
    server.close();
    if (kernel.kill()) await once(kernel, 'exit');
    rmSync(dir, { recursive: true, force: true });
  }
}

real(
  'previews site, quick and edited rules against named and numeric connections',
  () =>
    withKernel(async (call, proxy, port, sockets) => {
      // Connect by address before DNS can associate it with the domain.
      for (const host of [ip, domain]) {
        const socket = createConnection(proxy, ip);
        sockets.push(socket);
        const dest = host + ':' + port;
        socket.write('CONNECT ' + dest + ' HTTP/1.1\r\nHost: ' + dest + '\r\n\r\n');
        expect(String((await once(socket, 'data'))[0])).toContain(' 200 ');
      }

      async function preview(
        rule: Record<string, unknown>,
        hosts: string[],
        mode: 'write' | 'overlay' = 'overlay',
      ) {
        const patch = JSON.stringify(insertChange([], [], 0, rule)[mode]);
        const result = await call('route.preview', { patch, target: mode });
        const changed = result.changed.filter(
          (c) => c.after.outbound === target.outbound && c.after.rule != null,
        );
        expect(changed.map((c) => c.destination).sort()).toEqual(hosts.map((h) => h + ':' + port).sort());
      }
      for (const host of [domain, ip]) await preview(quickRule(host, 'flow', target), [host]);
      await preview(quickRule([domain, ip], 'site', target, true), [domain, ip]);
      const quick = quickRule(domain + '，' + ip, 'quick', target);
      await preview(quick, [domain, ip]);
      await preview(fromDraft(toDraft(quick)), [domain, ip], 'write');
    }),
  10000,
);

const config = [
  '{',
  '  "rules": [',
  '    // 广告',
  '    {"name":"ads","domain":["ads.test"],"to":"direct"},  // 单条',
  '    {"name":"统计","domain":["stats.test"],"to":"direct"},',
  '    // 办公',
  '    {"name":"work","domain":["work.test"],"to":"direct"}',
  '  ],',
  '  "final":"direct"',
  '}',
  '',
].join('\n');

async function fresh(call: Call) {
  // The panel normally edits the active configuration. Scope the RPCs here to exercise
  // generation zero before the kernel first runs this profile.
  const profile = 'rules';
  await call('profile.create', { name: profile, config });
  const scoped: Call = (method, params) => call(method, { ...params, profile });
  const read = async () => JSON.parse((await scoped('config.get', {})).text) as ConfigView;
  const before = await read();
  expect(before.generation).toBe(0);
  const path = before.file.path;
  if (!path) throw Error('missing profile file');
  const original = readFileSync(path);
  const app = new AppState({ rpc: { call: scoped } } as unknown as Kernel);
  const undo = async (generation: number) => {
    app.toast('已保存', 'info', { made: generation, before: before.generation });
    const toast = app.toasts.find((t) => t.undo);
    if (!toast) throw Error('missing undo');
    await app.undo(toast);
    expect(readFileSync(path)).toEqual(original);
  };
  return { scoped, read, before, undo, path, original };
}

real('undoes the first edit of a fresh profile byte for byte', () =>
  withKernel(async (call) => {
    const { scoped, read, before, undo } = await fresh(call);
    const patch = JSON.stringify([{ op: 'remove_rule', section: 'rules', rule: 0 }]);
    const made = await scoped('config.write', { base_generation: before.generation, patch });
    expect((await read()).file.text).not.toBe(before.file.text);
    await undo(made.generation);
  }),
);

real.each([
  { test: 'moving within a pair', from: 1, at: 0, title: '广告', first: '统计' },
  { test: 'moving into another block', from: 0, at: 1, title: '办公', first: 'ads' },
  { test: 'adding before a single rule', from: null, at: 2, title: '办公', first: 'new' },
])('keeps the heading above the first rule when $test', ({ from, at, title, first }) =>
  withKernel(async (call) => {
    const { scoped, read, before, undo, path, original } = await fresh(call);
    const list = origins(before.config, before.file.config, before.overlays, before.rule_blocks);
    const file = list.map((o) => o.rule);
    const change =
      from === null
        ? insertChange(list, file, at, { name: first, port: 80, to: 'direct' })
        : moveChange(list, file, from, at);
    const made = await scoped('config.write', {
      patch: JSON.stringify(change?.write),
      base_generation: before.generation,
    });
    const after = await read();
    expect(after.rule_blocks).toContainEqual(expect.objectContaining({ first: at, above: title }));
    expect(origins(after.config, after.file.config, [])[at]?.rule.name).toBe(first);
    if (from === 1) {
      const lines = original.toString().split('\n');
      lines.splice(3, 2, ...lines.slice(3, 5).reverse());
      expect(readFileSync(path)).toEqual(Buffer.from(lines.join('\n')));
    }
    await undo(made.generation);
  }),
);

real('lists comment-only edits and restores the exact source', () =>
  withKernel(async (call) => {
    const { scoped, before, undo } = await fresh(call);
    const patch = JSON.stringify([
      { op: 'set_rule_block', section: 'rules', first: 0, above: '新标题' },
      { op: 'set_rule_block', section: 'rules', first: 2, above: '新注释' },
    ]);
    const made = await scoped('config.write', { base_generation: before.generation, patch });
    const history = await scoped('config.history', {});
    expect(history.at(-1)?.changes.rule_notes).toEqual([
      { first: 0, last: 1 },
      { first: 2, last: 2 },
    ]);
    expect(JSON.stringify(history)).not.toContain('新注释');
    await undo(made.generation);
  }),
);

real.each(['delete', 'move'])('keeps adjacent notes apart on %s of the only rule in a block', (action) =>
  withKernel(async (call) => {
    const { scoped, before, read, undo } = await fresh(call);
    const list = origins(before.config, before.file.config, before.overlays, before.rule_blocks);
    const file = list.map((o) => o.rule);
    const change = action === 'move' ? moveChange(list, file, 2, 0) : removeChange(list, file, 2);
    const made = await scoped('config.write', {
      base_generation: before.generation,
      patch: JSON.stringify(change?.write),
    });
    const after = await read();
    expect(after.rule_blocks).toEqual([{ first: 0, above: '广告' }]);
    expect(after.rule_comments?.map((c) => c.text)).toEqual(action === 'move' ? ['办公', '单条'] : ['单条']);
    await undo(made.generation);
  }),
);
