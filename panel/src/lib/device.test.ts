import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import { Catalog } from './catalog';
import {
  DEVICE_SCHEMA,
  activeListener,
  deviceChanges,
  endpointEntries,
  endpointFields,
  identityValue,
  panelFacts,
  shownValue,
  splitFields,
  toggleProxy,
  withField,
  withIdentity,
} from './device';

const schema = JSON.parse(
  readFileSync(resolve(process.cwd(), '../crates/config/schema/config.json'), 'utf8'),
) as Record<string, unknown>;
const catalog = new Catalog(schema);
const KEY = 'bWlycm9yLWV4YW1wbGUtcHVibGljLWtleS0wMDAwMDA9';
const config = {
  endpoints: [
    { type: 'tailscale', name: 'ts' },
    { type: 'wireguard', name: 'wg', peers: [{ public_key: KEY, address: 'wg.example.net', port: 51820 }] },
  ],
};

describe('device settings', () => {
  it('sends changed parts whole and changed endpoint identities by name', () => {
    const base = {
      proxy: { port: 7488 },
      tun: { name: 'tun-in' },
      control: { accounts: [] },
      endpoints: { ts: { hostname: 'a' }, wg: { private_key: '(redacted)' } },
    };
    expect(deviceChanges(base, structuredClone(base))).toEqual({});
    const draft = structuredClone(base) as Record<string, unknown>;
    draft.proxy = { port: 7891 };
    delete draft.tun;
    draft.endpoints = { ts: { hostname: 'b' }, wg: { private_key: '(redacted)' } };
    expect(deviceChanges(base, draft)).toEqual({
      proxy: { port: 7891 },
      tun: null,
      endpoints: { ts: { hostname: 'b' } },
    });
    draft.endpoints = { wg: { private_key: '(redacted)' } };
    expect(deviceChanges(base, draft).endpoints).toEqual({ ts: null });
  });

  it('keeps the saved listener across switches and ignores a draft port', () => {
    const saved = { name: 'local', port: 7890 };
    const off = toggleProxy({ ...saved, port: 8181 }, saved, false);
    expect(activeListener(off)).toBeNull();
    expect(toggleProxy(off, off, true)).toEqual(saved);
    expect(toggleProxy(undefined, undefined, true)).toEqual({ port: 7488 });
    expect(toggleProxy({ port: 8181 }, undefined, false)).toEqual({ enabled: false, port: 7488 });
    const http = { enabled: false, listen_port: 9091, tls: {} };
    expect(panelFacts({ control: { http } })).toEqual({
      listen: null,
      tls: false,
      session: null,
      accounts: 0,
    });
  });

  it('never sends the control section', () => {
    expect(deviceChanges({ control: { a: 1 } }, { control: { a: 2 } })).toEqual({});
  });

  it('sets and removes fields', () => {
    expect(withField({ a: 1 }, 'b', 2)).toEqual({ a: 1, b: 2 });
    expect(withField({ a: 1 }, 'a', undefined)).toBeUndefined();
  });

  it('puts fields with a value first', () => {
    const fields = catalog.fieldsOf(DEVICE_SCHEMA.tun);
    const value: Record<string, unknown> = { mtu: 1500 };
    const { set, more } = splitFields(fields, (n) => value[n]);
    expect(set.map((f) => f.name)).toEqual(['mtu']);
    expect(more.length).toBe(fields.length - 1);
    expect(fields.every((f) => f.title !== f.name || f.name === 'mtu')).toBe(true);
  });

  it('keeps names rules refer to under 更多, first', () => {
    const proxy = splitFields(
      catalog.fieldsOf(DEVICE_SCHEMA.proxy),
      (n) => ({ name: 'mixed-in', port: 7488 })[n],
    );
    expect(proxy.set.map((f) => f.name)).toEqual(['port']);
    expect(proxy.more.map((f) => f.name)).toEqual(['name', 'enabled']);
    const tun = splitFields(
      catalog.fieldsOf(DEVICE_SCHEMA.tun),
      (n) => ({ name: 'tun-in', address: ['198.18.0.1/16'] })[n],
    );
    expect(tun.set.map((f) => f.name)).toEqual(['address']);
    expect(tun.more[0]?.name).toBe('name');
  });

  it('shows a port of 0 as automatic', () => {
    expect(shownValue('listen_port', 0)).toEqual({ value: undefined, placeholder: '自动' });
    expect(shownValue('listen_port', 51820)).toEqual({ value: 51820, placeholder: undefined });
    expect(shownValue('mtu', 0)).toEqual({ value: 0, placeholder: undefined });
  });

  it('shows an endpoint only the fields of its type', () => {
    const all = catalog.fieldsOf(DEVICE_SCHEMA.endpoint);
    const peer = catalog.fieldsOf(DEVICE_SCHEMA.peer)[0];
    const ts = endpointFields(all, peer, 'tailscale', config, 'ts').map((f) => f.name);
    expect(ts).toContain('hostname');
    expect(ts).toContain('listen_port');
    expect(ts).not.toContain('private_key');
    const wg = endpointFields(all, peer, 'wireguard', config, 'wg');
    expect(wg.map((f) => f.name)).toEqual(['address', 'listen_port', 'private_key', `peers/${KEY}`]);
    expect(wg.at(-1)?.title).toBe('预共享密钥 · wg.example.net');
    expect(wg.at(-1)?.secret).toBe(true);
    // An identity left from another configuration shows every field.
    expect(endpointFields(all, peer, null, config, 'old').length).toBe(
      all.filter((f) => f.name !== 'peers').length,
    );
  });

  it('edits a peer pre-shared key inside the identity', () => {
    const id = withIdentity({ private_key: 'k' }, `peers/${KEY}`, 'psk');
    expect(id).toEqual({ private_key: 'k', peers: { [KEY]: { pre_shared_key: 'psk' } } });
    expect(identityValue(id, `peers/${KEY}`)).toBe('psk');
    expect(identityValue(id, 'private_key')).toBe('k');
    expect(withIdentity(id, `peers/${KEY}`, undefined)).toEqual({ private_key: 'k' });
  });

  it('lists configured endpoints, then identities of other configurations', () => {
    expect(endpointEntries(config, { endpoints: { wg: {}, old: {} } })).toEqual([
      { name: 'ts', type: 'tailscale' },
      { name: 'wg', type: 'wireguard' },
      { name: 'old', type: null },
    ]);
  });

  it('reads the panel facts', () => {
    expect(panelFacts({})).toEqual({ listen: null, tls: false, session: null, accounts: 0 });
    expect(
      panelFacts({
        control: {
          http: { listen: '::1', listen_port: 9090, session_ttl: '7200s', tls: {} },
          accounts: [{}, {}],
        },
      }),
    ).toEqual({ listen: '[::1]:9090', tls: true, session: '2 小时', accounts: 2 });
  });
});
