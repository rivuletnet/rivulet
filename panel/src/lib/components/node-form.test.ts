import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { flushSync, mount, unmount } from 'svelte';
import { afterEach, describe, expect, it } from 'vitest';
import { Catalog } from '../catalog';
import { outbounds } from '../config-model';
import type { AppState } from '../stores/app.svelte';
import { appContext } from '../stores/context';
import NodeForm from './NodeForm.svelte';

const schema = JSON.parse(
  readFileSync(resolve(process.cwd(), '../crates/config/schema/config.json'), 'utf8'),
) as Record<string, unknown>;
const catalog = new Catalog(schema);

type Obj = Record<string, unknown>;

/** An existing node of every type, with every field the form shows set. */
const NODES: Obj[] = [
  { type: 'naive', name: 'n', server: 'naive.example.com:443', username: 'u', password: 'np' },
  {
    type: 'shadowsocks',
    name: 'ss',
    server: 'ss.example.com:8388',
    method: 'aes-256-gcm',
    password: 'ssp',
    plugin: 'obfs-local',
    plugin_opts: 'obfs=http',
  },
  {
    type: 'anytls',
    name: 'a',
    server: 'anytls.example.com',
    password: 'ap',
    tls: { server_name: 'sni.example.com' },
  },
  { type: 'snell', name: 's', server: 'snell.example.com:6160', psk: 'sp', version: 6 },
  { type: 'socks', name: 'socks', server: '192.0.2.1:1080', username: 'u', password: 'sop' },
  { type: 'http', name: 'h', server: 'proxy.example.com:443', password: 'hp', username: 'u' },
  {
    type: 'tsubasa',
    name: 't',
    server: 'server.example:15300',
    password: 'tp',
    relay_password: 'entry-secret',
    pq: false,
    streams: true,
    address: '10.9.0.3/24',
    obfs: true,
    fec: false,
    paths: 1,
  },
];
const config = {
  nodes: NODES,
  groups: [{ name: '节点选择', members: NODES.map((n) => n.name) }],
};

let mounted: Record<string, unknown>[] = [];
let calls: [string, unknown][] = [];
function render(
  original: Obj | null,
  extra: { template?: { node: Obj; from: string }; ontemplate?: (n: Obj) => void } = {},
) {
  calls = [];
  const app = {
    catalog,
    config: { config, file: { config, text: '' } },
    outbounds: outbounds(config, catalog),
    can: () => true,
    run: async (f: () => Promise<unknown>) => f(),
    testLatency: async () => {},
    toast: () => {},
    kernel: {
      rpc: {
        call: (method: string, params: unknown) => {
          calls.push([method, params]);
          return new Promise(() => {});
        },
      },
    },
  } as unknown as AppState;
  const target = document.createElement('div');
  document.body.appendChild(target);
  const c = mount(NodeForm, {
    target,
    props: { original, onclose: () => {}, ...extra },
    context: appContext(app),
  });
  mounted.push(c);
  flushSync();
  return target;
}
afterEach(() => {
  for (const c of mounted) unmount(c);
  mounted = [];
  document.body.innerHTML = '';
});

/** The input a label names, by the start of its text. */
function input(el: HTMLElement, label: string): HTMLInputElement | HTMLSelectElement {
  const l = [...el.querySelectorAll('label')].find((x) => x.textContent?.trim().startsWith(label));
  const found = l?.htmlFor ? el.querySelector(`#${l.htmlFor}`) : l?.querySelector('input, select');
  if (!found) throw new Error(`no field ${label}`);
  return found as HTMLInputElement | HTMLSelectElement;
}
function type(el: HTMLElement, label: string, value: string) {
  const i = input(el, label);
  i.value = value;
  i.dispatchEvent(new Event(i instanceof HTMLSelectElement ? 'change' : 'input', { bubbles: true }));
  flushSync();
}
function button(el: HTMLElement, text: string): HTMLButtonElement {
  const b = [...el.querySelectorAll('button')].find((x) => x.textContent?.trim() === text);
  if (!b) throw new Error(`no button ${text}`);
  return b;
}
/** The node a click on "写进配置" sends to `config.plan`. */
function saved(el: HTMLElement): Obj {
  button(el, '写进配置').click();
  flushSync();
  const plan = calls.find(([m]) => m === 'config.plan');
  const ops = JSON.parse((plan?.[1] as { patch: string }).patch) as { op: string; value: Obj }[];
  return ops[0]?.value as Obj;
}
const valid = (node: Obj) => catalog.index?.validateAs({ $ref: '#/$defs/node' }, node) ?? ['no schema'];

describe('NodeForm', () => {
  it('offers every node type from the schema', () => {
    const el = render(null);
    const options = [...(input(el, '类型') as HTMLSelectElement).options].map((o) => o.textContent);
    expect(options).toEqual(catalog.ofRole('node').map((t) => t.title));
  });

  for (const spec of catalog.ofRole('node')) {
    it(`adds a ${spec.title} node`, () => {
      const el = render(null);
      pick(el, spec.type);
      type(el, '名字', `新 ${spec.title}`);
      type(el, '服务器', 'new.example.com:8443');
      for (const f of spec.primary) {
        if (!f.required || f.name === 'server' || input(el, f.title).tagName !== 'INPUT') continue;
        type(el, f.title, f.secret ? 'a-secret-value' : 'alice');
      }
      expect(el.querySelector('.note.bad')?.textContent ?? '').toBe('');
      const node = saved(el);
      expect(node).toMatchObject({
        type: spec.type,
        name: `新 ${spec.title}`,
        server: 'new.example.com:8443',
      });
      expect(valid(node)).toEqual([]);
    });
  }

  for (const original of NODES) {
    it(`edits a ${String(original.type)} node, masking its secrets and keeping its other fields`, () => {
      const el = render(original);
      const spec = catalog.spec(String(original.type));
      const secrets = [...(spec?.fields.values() ?? [])].filter((f) => f.secret && original[f.name]);
      expect(secrets.length).toBeGreaterThan(0);
      for (const f of secrets) {
        const i = input(el, f.title) as HTMLInputElement;
        expect(i.type).toBe('password');
        expect(i.value).toBe(original[f.name]);
      }
      type(el, '服务器', 'moved.example.com:1443');
      const node = saved(el);
      expect(node).toEqual({ ...original, server: 'moved.example.com:1443' });
      expect(valid(node)).toEqual([]);
    });
  }

  it('shows a secret when asked', () => {
    const el = render(NODES[3] ?? null);
    button(el, '显示').click();
    flushSync();
    expect((input(el, 'PSK') as HTMLInputElement).type).toBe('text');
  });

  it.each([
    ['false', { streams: false }],
    ['true', { streams: true }],
    ['', {}],
  ] as const)('saves the Tsubasa Streams selection %j without filling an omitted value', (mode, expected) => {
    const node = { type: 'tsubasa', name: 't', server: 'server.example:15300', password: 'p', pq: true };
    const el = render({ ...node, ...(mode === '' ? { streams: false } : {}) });
    expect(input(el, 'Streams').value).toBe(mode === '' ? 'false' : '');
    type(el, 'Streams', mode);
    expect(saved(el)).toEqual({ ...node, ...expected });
  });

  it('checks the outer port, inner IPv4 prefix and path count separately', () => {
    const node = { type: 'tsubasa', name: 't', server: '[2001:db8::1]:65535', password: 'p' };
    expect(valid(node)).toEqual([]);
    expect(valid({ ...node, server: 'host:1', address: '10.9.0.0/24', paths: 16 })).toEqual([]);
    for (const field of [
      { server: 'host' },
      { server: 'host:0' },
      { server: 'host:65536' },
      { address: '::1/128' },
      { address: '10.9.0.256/24' },
      { address: '10.9.0.1/33' },
      { paths: 0 },
      { paths: 17 },
      { password: '' },
      { detour: 'direct' },
    ]) {
      expect(valid({ ...node, ...field }), JSON.stringify(field)).not.toEqual([]);
    }
  });

  it('drops incompatible obfs settings when changing the type of a template', () => {
    const node = {
      name: 'new-t',
      type: 'hysteria2',
      server: 'server.example:15300',
      password: 'tp',
      obfs: { type: 'salamander', password: 'private' },
    };
    const el = render(null, { template: { node, from: 'old' } });
    pick(el, 'tsubasa');
    expect(saved(el)).toEqual({
      name: 'new-t',
      type: 'tsubasa',
      server: node.server,
      password: node.password,
    });
  });

  it('says what is missing before it can be saved', () => {
    const el = render(null);
    pick(el, 'snell');
    type(el, '名字', 'x');
    type(el, '服务器', '');
    expect(el.querySelector('.note.bad')?.textContent).toBe('填上服务器');
    type(el, '服务器', 'a.example.com:1');
    expect(el.querySelector('.note.bad')?.textContent).toBe('填上PSK');
    expect(button(el, '写进配置').disabled).toBe(true);
  });

  it('fills the form from a pasted share link', () => {
    const el = render(null);
    const box = el.querySelector('textarea') as HTMLTextAreaElement;
    box.value = 'anytls://secret@a.example.com:8443/?sni=real.example.com#%E4%B8%9C%E4%BA%AC';
    box.dispatchEvent(new Event('input', { bubbles: true }));
    flushSync();
    expect((input(el, '类型') as HTMLSelectElement).value).toBe('anytls');
    expect(saved(el)).toEqual({
      type: 'anytls',
      name: '东京',
      server: 'a.example.com:8443',
      password: 'secret',
      tls: { server_name: 'real.example.com' },
    });
  });

  it('keeps the type of an existing node and offers it as a template', () => {
    let template: Obj | null = null;
    const el = render(NODES[0] ?? null, { ontemplate: (n) => (template = n) });
    expect(el.querySelector('select')).toBeNull();
    expect(el.querySelector('.fixed')?.textContent?.trim()).toBe('Naive');
    button(el, '以此为模板新建').click();
    expect(template).toEqual(NODES[0]);
  });

  it('refuses a pasted node of another type when editing', () => {
    const el = render(NODES[0] ?? null);
    const box = el.querySelector('textarea') as HTMLTextAreaElement;
    box.value = 'anytls://secret@a.example.com:8443/#x';
    box.dispatchEvent(new Event('input', { bubbles: true }));
    flushSync();
    expect(el.querySelector('.paste .note')?.textContent).toContain('以此为模板新建');
    expect(saved(el)).toEqual(NODES[0]);
  });

  it('starts from a template, in its groups, and keeps shared fields when the type changes', () => {
    const el = render(null, { template: { node: { ...NODES[0], name: 'n-2' }, from: 'n' } });
    expect((input(el, '类型') as HTMLSelectElement).value).toBe('naive');
    expect((input(el, '节点选择') as HTMLInputElement).checked).toBe(true);
    pick(el, 'socks');
    const node = saved(el);
    expect(node).toEqual({
      type: 'socks',
      name: 'n-2',
      server: 'naive.example.com:443',
      username: 'u',
      password: 'np',
    });
  });
});

function pick(el: HTMLElement, t: string) {
  type(el, '类型', t);
}
