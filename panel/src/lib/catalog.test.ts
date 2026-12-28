import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import { Catalog, choiceLabel, inputKind, newComponent } from './catalog';
import { outbounds, selectors, testable } from './config-model';

const schema = JSON.parse(
  readFileSync(resolve(process.cwd(), '../crates/config/schema/config.json'), 'utf8'),
) as Record<string, unknown>;
const catalog = new Catalog(schema);

/** One of every node type and a group, as a profile would have them. */
const config = {
  nodes: [
    { type: 'naive', name: 'n', server: 'naive.example.com:443', username: 'u', password: 'p' },
    { type: 'shadowsocks', name: 'ss', server: '[2001:db8::1]:8388', method: 'aes-128-gcm', password: 'p' },
    { type: 'anytls', name: 'a', server: 'anytls.example.com', password: 'p' },
    { type: 'snell', name: 's', server: 'snell.example.com:6160', psk: 'k', version: 6 },
    { type: 'socks', name: 'socks', server: '192.0.2.1:1080' },
    { type: 'http', name: 'h', server: 'proxy.example.com:443', tls: { enabled: true } },
  ],
  groups: [{ name: '节点选择', members: ['n', 'ss', 'a', 's', 'socks', 'h'] }],
};

describe('catalog', () => {
  it('knows every node, group and endpoint type from the schema, with a name and a role', () => {
    const nodes = catalog.ofRole('node').map((t) => [t.type, t.title]);
    expect(nodes[0]).toEqual(['naive', 'Naive']);
    expect(nodes).toContainEqual(['socks', 'SOCKS5']);
    // Every one has a name of its own, not the type repeated.
    expect(nodes.filter(([type, title]) => !title || title === type)).toEqual([]);
    expect(
      ['direct', 'block', 'selector', 'tailscale'].map((t) => [catalog.label(t), catalog.role(t)]),
    ).toEqual([
      ['直连', 'direct'],
      ['拦截', 'block'],
      ['选择组', 'group'],
      ['Tailscale', 'endpoint'],
    ]);
    // A type the schema does not have shows as itself, treated as a node.
    expect([catalog.label('later'), catalog.role('later')]).toEqual(['later', 'node']);
  });

  it('puts the required fields up front and marks secrets', () => {
    for (const t of catalog.ofRole('node')) {
      expect(t.server).toBe('server');
      for (const f of t.fields.values())
        if (f.required && f.name !== 'type' && f.name !== 'name') expect(t.primary).toContain(f);
      expect(t.primary.concat(t.more).every((f) => f.title && f.title !== f.name)).toBe(true);
    }
    const secrets = (type: string) =>
      [...(catalog.spec(type)?.fields.values() ?? [])].filter((f) => f.secret).map((f) => f.name);
    expect(secrets('vless')).toEqual(['uuid']);
    expect(secrets('hysteria2')).toEqual(['password']);
    const obfs = catalog.spec('hysteria2')?.fields.get('obfs');
    expect(obfs && catalog.subfields(obfs).find((field) => field.name === 'password')?.secret).toBe(true);
    expect(secrets('snell')).toEqual(['psk']);
    expect(secrets('shadowsocks')).toEqual(['password']);
    // Tailscale's auth key is a device setting, not part of the shared profile.
    expect(catalog.spec('tailscale')?.fields.has('auth_key')).toBe(false);
    expect(catalog.spec('shadowsocks')?.primary.map((f) => f.name)).toEqual(['server', 'method', 'password']);
  });

  it('gives a new component its required fields', () => {
    const snell = catalog.spec('snell');
    expect(snell && newComponent(snell, 'x', catalog.index)).toEqual({
      type: 'snell',
      name: 'x',
      server: 'example.com:443',
      psk: '',
      version: 6,
    });
  });
});

describe('choices', () => {
  it('names enum values from the schema', () => {
    const kindOf = (type: string, field: string) => {
      const f = catalog.spec(type)?.fields.get(field);
      if (!f || !catalog.index) throw new Error(`no ${type}.${field}`);
      return inputKind(catalog.index, f.schema, false);
    };
    const mode = kindOf('snell', 'mode');
    expect(mode.kind).toBe('select');
    expect(mode.choices.map((c) => choiceLabel(mode.titles, c))).toEqual([
      '流量整形',
      '不整形',
      '不加密（只用于调试）',
    ]);
    expect(choiceLabel(kindOf('snell', 'version').titles, 6)).toBe('v6');
    // Values that are names already keep them.
    expect(choiceLabel(kindOf('shadowsocks', 'method').titles, 'aes-256-gcm')).toBe('aes-256-gcm');
  });
});

describe('outbound views', () => {
  it('shows nodes, groups and the built-ins with their names and addresses', () => {
    expect(outbounds(config, catalog).map((o) => [o.name, o.label, o.role, o.address])).toEqual([
      ['n', 'Naive', 'node', 'naive.example.com:443'],
      ['ss', 'Shadowsocks', 'node', '[2001:db8::1]:8388'],
      ['a', 'AnyTLS', 'node', 'anytls.example.com'],
      ['s', 'Snell', 'node', 'snell.example.com:6160'],
      ['socks', 'SOCKS5', 'node', '192.0.2.1:1080'],
      ['h', 'HTTPS', 'node', 'proxy.example.com:443'],
      ['节点选择', '选择组', 'group', null],
      ['direct', '直连', 'direct', null],
      ['block', '拦截', 'block', null],
    ]);
    expect(catalog.host({ type: 'shadowsocks', server: '[2001:db8::1]:8388' })).toBe('2001:db8::1');
    // Without TLS, an HTTP proxy is just HTTP.
    expect(catalog.labelOf({ type: 'http', name: 'h', server: 'a', tls: { enabled: false } })).toBe('HTTP');
    expect(selectors(config, catalog).map((g) => [g.name, g.policy])).toEqual([['节点选择', 'disconnect']]);
    expect(
      outbounds(config, catalog)
        .filter(testable)
        .map((o) => o.name),
    ).toEqual(['n', 'ss', 'a', 's', 'socks', 'h', 'direct']);
  });
});
