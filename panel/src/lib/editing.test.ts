import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import { locate, nodeAt, parse, removeIn, setIn, toValue } from './jsonc';
import { applyOps, derivePatch, policyOf, ruleOps, saveNode } from './patch';
import { groups, ruleLines } from './rule-layout';
import { Catalog } from './catalog';
import { SchemaIndex } from './schema';
import { parsePaste } from './share';
import {
  describeConditions,
  findingNote,
  fromDraft,
  insertChange,
  replaceChange,
  moveChange,
  neverMatches,
  origins,
  quickRule,
  toDraft,
} from './rule-edit';

const schema = JSON.parse(
  readFileSync(resolve(process.cwd(), '../crates/config/schema/config.json'), 'utf8'),
) as Record<string, unknown>;
const index = new SchemaIndex(schema);
const catalog = new Catalog(schema);

const TEXT = `{
  // nodes
  "nodes": [
    { "type": "socks", "name": "home" }, // stays
    {
      "type": "naive",
      "name": "东京 01",
      "server": "tokyo.example.com:443"
    }
  ],
  "final": "direct"
}
`;

describe('jsonc', () => {
  it('parses comments and keeps positions', () => {
    const { root, errors } = parse(TEXT);
    expect(errors).toEqual([]);
    const server = nodeAt(root, ['nodes', 1, 'server']);
    expect(server && TEXT.slice(server.from, server.to)).toBe('"tokyo.example.com:443"');
    expect(toValue(root)).toMatchObject({ final: 'direct' });
  });

  it('recovers from a half-typed property and says where', () => {
    const text = '{\n  "nodes": [\n    { "type": "naive", "pa\n  ]\n}';
    const { root, errors } = parse(text);
    expect(errors.length).toBeGreaterThan(0);
    const at = locate(root, text.indexOf('"pa') + 3);
    expect(at).toMatchObject({ where: 'key', path: ['nodes', 0] });
  });

  it('locates values and empty places', () => {
    const { root } = parse(TEXT);
    expect(locate(root, TEXT.indexOf(':443') + 1)).toMatchObject({
      where: 'value',
      path: ['nodes', 1, 'server'],
    });
    expect(locate(root, TEXT.indexOf('"final"') - 1)).toMatchObject({ where: 'key', path: [] });
  });

  it('sets and removes values without touching the rest', () => {
    const server = setIn(TEXT, ['nodes', 1, 'server'], 'tokyo.example.com:8443');
    expect(server).toBe(TEXT.replace(':443"', ':8443"'));
    const added = setIn(TEXT, ['nodes', 1, 'password'], 'secret');
    expect(added).toContain('"server": "tokyo.example.com:443",\n      "password": "secret"\n    }');
    expect(added).toContain('// stays');
    const removed = removeIn(TEXT, ['nodes', 1, 'server']);
    expect(toValue(parse(removed).root)).toMatchObject({ nodes: [{}, { name: '东京 01' }] });
    expect(parse(removed).errors).toEqual([]);
    const appended = setIn(TEXT, ['nodes', 2], { type: 'socks', name: 'b' });
    expect(appended).toContain('    },\n    { "type": "socks", "name": "b" }\n  ]');
  });
});

describe('schema', () => {
  it('reads field descriptions through the node type', () => {
    const doc = toValue(parse(TEXT).root);
    const fields = index.fields(['nodes', 1], doc).map((f) => f.name);
    expect(fields).toContain('password');
    expect(fields).not.toContain('members');
    expect(index.description(['nodes', 1, 'server'], doc)).toBeTruthy();
    expect(index.choices(['nodes', 1, 'type'], doc)).toContain('naive');
  });

  it('reports bad values, unknown fields and missing ones', () => {
    const issues = index.validate({
      nodes: [
        { type: 'snell', name: 'a', server: 'a.example.com:443', psk: 'k', version: 9, colour: 1 },
        { type: 'nope', name: 'x' },
      ],
      groups: [{ subscriptions: ['feed'] }],
      final: 'a',
    });
    const text = issues.map((i) => `${i.path.join('.')}: ${i.message}`);
    expect(text.some((t) => t.startsWith('nodes.0.version: '))).toBe(true);
    expect(text).toContain('nodes.0.colour: 不认识的字段 colour');
    expect(text.some((t) => t.startsWith('groups.0'))).toBe(true);
    expect(text.some((t) => t.startsWith('nodes.1.type: type 只能是'))).toBe(true);
  });

  it('accepts the example configuration', () => {
    const example = readFileSync(resolve(process.cwd(), '../examples/daily.jsonc'), 'utf8');
    expect(index.validate(toValue(parse(example).root))).toEqual([]);
  });
});

describe('patch', () => {
  it('cuts what the changed rules send another way, and nothing else', () => {
    expect(policyOf([{ op: 'insert_rule', section: 'rules', value: { name: 'a' }, before: 0 }])).toBe(
      'disconnect',
    );
    expect(policyOf([{ op: 'upsert', section: 'nodes', name: 'a', value: { name: 'a' } }])).toBeNull();
  });

  it('derives component and rule operations', () => {
    const before = {
      nodes: [{ type: 'socks', name: 'a', server: 'h:1' }],
      rules: [{ name: 'a' }, { name: 'b' }, { name: 'c' }],
      final: 'direct',
      managed: { url: 'x' },
    };
    const after = {
      nodes: [
        { type: 'socks', name: 'a', server: 'h:1' },
        { type: 'socks', name: 'b', server: 'h:2' },
      ],
      rules: [{ name: 'a' }, { name: 'B' }, { name: 'c' }, { name: 'd' }],
      final: 'b',
      managed: { url: 'y' },
    };
    const d = derivePatch(before, after);
    expect(d.unsupported).toEqual(['managed']);
    expect(d.ops).toEqual([
      { op: 'upsert', section: 'nodes', name: 'b', value: { type: 'socks', name: 'b', server: 'h:2' } },
      { op: 'insert_rule', section: 'rules', value: { name: 'd' } },
      { op: 'replace_rule', section: 'rules', rule: 1, value: { name: 'B' } },
      { op: 'set', section: 'final', value: 'b' },
    ]);
    expect(applyOps(before, d.ops)).toMatchObject({ nodes: after.nodes, rules: after.rules, final: 'b' });
  });

  it('moves a rule by removing and inserting it', () => {
    const rules = ['a', 'b', 'c', 'd'].map((name) => ({ name }));
    const moved = [rules[2], rules[0], rules[1], rules[3]];
    const ops = ruleOps('rules', rules, moved);
    expect(applyOps({ rules }, ops)).toEqual({ rules: moved });
  });

  it('sets DNS whole when its settings change, and its servers by name otherwise', () => {
    const d = derivePatch({ dns: { strategy: 'a', rules: [] } }, { dns: { strategy: 'b', rules: [] } });
    expect(d.ops).toEqual([{ op: 'set', section: 'dns', value: { strategy: 'b', rules: [] } }]);
    const s = derivePatch(
      { dns: { servers: [{ name: 'x', type: 'udp' }] } },
      { dns: { servers: [{ name: 'x', type: 'tls' }] } },
    );
    expect(s.ops).toEqual([
      { op: 'upsert', section: 'dns.servers', name: 'x', value: { name: 'x', type: 'tls' } },
    ]);
    expect(derivePatch({ final: 'a' }, {}).ops).toEqual([{ op: 'remove_section', section: 'final' }]);
  });
});

describe('saving a node', () => {
  const node = { type: 'socks', name: 'a', server: 'h:1' };
  const groups = [
    { name: 'in', members: ['a', 'x'], default: 'a' },
    { name: 'out', members: ['x'] },
  ];
  const rename = { op: 'rename', section: 'nodes', name: 'a', to: 'b' };

  it('keeps a filtered subscription in place when the default node leaves', () => {
    const source = { subscription: 'feed', include: 'HK', sort: 'name' };
    const mixed = { name: 'in', members: ['a', source, 'direct'], default: 'a' };
    expect(saveNode(node, node, [mixed], { in: false }).at(-1)).toEqual({
      op: 'upsert',
      section: 'groups',
      name: 'in',
      value: { name: 'in', members: [source, 'direct'] },
    });
  });

  it('leaves a new name alone to the kernel', () => {
    expect(saveNode({ ...node, name: 'b' }, node, groups, { in: true, out: false })).toEqual([rename]);
  });

  it('changes the rest under the new name', () => {
    const value = { ...node, name: 'b', server: 'h:2' };
    expect(saveNode(value, node, groups, { in: false, out: true })).toEqual([
      rename,
      { op: 'upsert', section: 'nodes', name: 'b', value },
      { op: 'upsert', section: 'groups', name: 'in', value: { name: 'in', members: ['x'], default: 'x' } },
      { op: 'upsert', section: 'groups', name: 'out', value: { name: 'out', members: ['x', 'b'] } },
    ]);
  });
});

describe('paste', () => {
  it('reads a sing-box naive outbound and says what it drops', () => {
    const r = parsePaste(
      `{
      "type": "naive", "tag": "东京 03", "server": "tokyo-03.example.com", "server_port": 443,
      "username": "user", "password": "pass", "tls": { "enabled": true, "server_name": "example.com", "ech": {} },
      "network": "tcp"
    }`,
      catalog,
    );
    expect(r).toEqual({
      outbound: {
        type: 'naive',
        name: '东京 03',
        server: 'tokyo-03.example.com:443',
        username: 'user',
        password: 'pass',
        // Naive always uses TLS: `enabled: true` says nothing and is left out.
        tls: { server_name: 'example.com' },
      },
      source: 'sing-box 出站',
      dropped: ['tls.ech', 'network'],
    });
  });

  it('reads naive+https links', () => {
    expect(
      parsePaste(
        'naive+https://user:p%40ss@hk-03.example.net:8443?padding=1#%E9%A6%99%E6%B8%AF%2003',
        catalog,
      ),
    ).toEqual({
      outbound: {
        type: 'naive',
        name: '香港 03',
        server: 'hk-03.example.net:8443',
        username: 'user',
        password: 'p@ss',
      },
      source: 'naive 分享链接',
      dropped: [],
    });
  });

  it('takes the first node of a whole configuration and refuses other links', () => {
    const r = parsePaste(
      '{"outbounds": [{"type": "direct", "tag": "d"}, {"type": "snell", "tag": "s", "server": "a.example.com", "server_port": 1, "psk": "x", "version": 4}]}',
      catalog,
    );
    expect('outbound' in r && r.outbound.name).toBe('s');
    expect(parsePaste('vmess://abc', catalog)).toEqual({ error: expect.stringContaining('vmess://') });
    expect(parsePaste('{"type": "later"}', catalog)).toEqual({ error: expect.stringContaining('later') });
  });
});

describe('rule drafts', () => {
  it('round-trips conditions, exclusions and actions', () => {
    const rule = {
      name: 'china sites',
      rule_set: ['geosite-cn'],
      not: { any: [{ rule_set: ['geosite-google'] }, { mode: ['global'] }] },
      to: 'direct',
    };
    const d = toDraft(rule);
    expect(d.rows.map((r) => [r.negate, r.field])).toEqual([
      [false, 'rule_set'],
      [true, 'rule_set'],
      [true, 'mode'],
    ]);
    expect(fromDraft(d)).toEqual(rule);
    expect(describeConditions(rule)).toBe('规则集 geosite-cn，不含规则集 geosite-google、模式 全局');
    expect(fromDraft(toDraft({ any: [{ port: 443 }], action: 'reject', method: 'drop' }))).toEqual({
      any: [{ port: 443 }],
      action: 'reject',
      method: 'drop',
    });
  });

  it('edits network kinds and preserves a literal Wi-Fi name, even when excluded', () => {
    const rule = { network_type: ['wifi', 'wired'], not: { wifi_ssid: [' Office, 5G '] }, to: 'direct' };
    const draft = toDraft(rule);
    expect(draft.extra).toEqual({});
    expect(fromDraft(draft)).toEqual(rule);
    expect(describeConditions(rule)).toContain('Wi-Fi、有线');
    expect(describeConditions(rule)).toContain('不含Wi-Fi 名  Office, 5G ');
  });

  it('keeps block positions and comments separate from temporary operations', () => {
    const file = {
      rules: [
        { domain: ['example.com'], to: 'direct' },
        { name: 'Local', ip_is_private: true, to: 'direct' },
      ],
    };
    const list = origins({ rules: [{ to: 'proxy' }, ...file.rules] }, file, []);
    const layout = groups(list, [{ first: 1, above: 'Work', below: 'End' }]);
    expect(layout[0]?.above).toBeUndefined();
    expect(layout[2]).toMatchObject({ first: 1, fileFirst: 0, above: 'Work', below: 'End' });
    const second = list[1],
      third = list[2];
    if (!second || !third) throw Error('missing rule');
    const comment = { index: 1, beside: 'Only tests', text: 'Only tests' };
    expect(ruleLines(second, comment, [])).toEqual({ title: '域名 example.com', beside: 'Only tests' });
    expect(ruleLines(third, comment, [])).toEqual({ title: 'Local', detail: '私有地址' });
    const replacement = replaceChange(list, file.rules, 1, second.rule, '');
    expect(replacement.write?.[0]).toMatchObject({ rule: 0, comment: '' });
    expect(replacement.overlay[0]).not.toHaveProperty('comment');
    const insert = insertChange(list, file.rules, 2, { to: 'direct' }, 'one\ntwo');
    expect(insert.write?.[0]).toMatchObject({ before: 'Local', comment: 'one\ntwo' });
    expect(insert.overlay[0]).not.toHaveProperty('comment');
    expect(applyOps(file, [{ op: 'set_rule_block', section: 'rules', above: 'Hi', first: 0 }])).toEqual(file);
  });

  it('knows which rules come from temporary modifications', () => {
    const file = { rules: [{ name: 'a' }, { name: 'b' }] };
    const temp = { name: '临时', domain_suffix: ['example.com'], to: 'direct' };
    const overlay = {
      id: 3,
      created_at_ms: 0,
      ops: [{ op: 'insert_rule', section: 'rules', before: 0, value: temp }],
    };
    const list = origins({ rules: [temp, { name: 'a' }, { name: 'b' }] }, file, [overlay]);
    expect(list.map((o) => [o.fileIndex, o.overlay?.id ?? null])).toEqual([
      [null, 3],
      [0, null],
      [1, null],
    ]);
    // Moving b in front of a: by name in both layers.
    const c = moveChange(list, file.rules, 2, 1);
    expect(c?.write).toEqual([
      { op: 'remove_rule', section: 'rules', rule: 'b' },
      { op: 'insert_rule', section: 'rules', before: 'a', value: { name: 'b' } },
    ]);
    expect(applyOps(file, c?.write ?? [])).toEqual({ rules: [{ name: 'b' }, { name: 'a' }] });
  });

  it('keeps mixed site destinations as alternatives in the list and editor', () => {
    const rule = quickRule(['news.example', '192.0.2.7'], 'site', { outbound: 'direct' }, true);
    expect(rule).toEqual({
      name: 'site',
      any: [{ domain_suffix: ['news.example'] }, { ip_cidr: ['192.0.2.7/32'] }],
      to: 'direct',
    });
    expect(describeConditions(rule)).toBe('域名后缀 news.example 或 IP 段 192.0.2.7/32');
    const draft = toDraft(rule);
    expect(fromDraft(draft)).toEqual(rule);
    draft.rows[1]?.values.splice(0, 1, '192.0.2.8/32');
    expect(fromDraft(draft).any).toEqual([
      { domain_suffix: ['news.example'] },
      { ip_cidr: ['192.0.2.8/32'] },
    ]);
    expect(quickRule('www.example，192.0.2.0/24 [2001:db8::1]', 'x', 'reject').any).toEqual([
      { domain: ['www.example'] },
      { ip_cidr: ['192.0.2.0/24', '2001:db8::1/128'] },
    ]);
  });

  it('keeps intentional combinations and nested conditions together', () => {
    const together = { domain_suffix: ['a.example'], ip_cidr: ['192.0.2.1/32'], resolve: true, to: 'direct' };
    expect(fromDraft(toDraft(together))).toEqual(together);
    const nested = {
      port: 443,
      any: [{ domain: ['a.example'] }, { ip_cidr: ['192.0.2.1/32'] }],
      to: 'direct',
    };
    expect(fromDraft(toDraft(nested))).toEqual(nested);
    expect(toDraft(nested).extra.any).toEqual(nested.any);
    expect(quickRule(['one.example', 'two.example'], 'x', 'reject', true)).toEqual({
      name: 'x',
      domain_suffix: ['one.example', 'two.example'],
      action: 'reject',
    });
  });

  it('matches an address exactly in a quick rule', () => {
    expect(quickRule('192.0.2.7', 'x', 'reject')).toEqual({
      name: 'x',
      ip_cidr: ['192.0.2.7/32'],
      action: 'reject',
    });
  });
});

describe('what was found about a rule', () => {
  it('does not call one for addresses one that never matches', () => {
    const hint = {
      level: 'hint',
      message: 'this rule applies only to IP targets',
      policy: 'route',
      rule: 7,
    } as const;
    expect([neverMatches(hint), findingNote(hint)]).toEqual([false, '只对直接用 IP 访问的连接有效']);
    const never = { ...hint, level: 'warning' } as const;
    expect([neverMatches(never), findingNote(never)]).toEqual([true, '不会命中']);
    expect(findingNote({ ...never, shadowed_by: 1, shadowed_by_name: 'ads' })).toBe('被第 2 条「ads」挡住');
  });
});

describe('surge lines', () => {
  it('reads snell and naive lines, in a [Proxy] section too', () => {
    expect(
      parsePaste(
        '[Proxy]\n香港 04 = snell, hk-04.example.net, 8443, psk=REPLACE_ME, version=4, obfs=http, tfo=true',
        catalog,
      ),
    ).toEqual({
      outbound: {
        type: 'snell',
        name: '香港 04',
        server: 'hk-04.example.net:8443',
        psk: 'REPLACE_ME',
        version: 4,
      },
      source: 'Surge 的写法',
      dropped: ['obfs', 'tfo'],
    });
    expect(
      parsePaste(
        '东京 04 = naive, tokyo-04.example.com, 443, username=u, password=p, sni=example.com',
        catalog,
      ),
    ).toEqual({
      outbound: {
        type: 'naive',
        name: '东京 04',
        server: 'tokyo-04.example.com:443',
        username: 'u',
        password: 'p',
        tls: { server_name: 'example.com' },
      },
      source: 'Surge 的写法',
      dropped: [],
    });
    const https = parsePaste('备用 = https, backup.example.org, 443, u, p', catalog);
    expect(https).toEqual({
      outbound: {
        type: 'http',
        name: '备用',
        server: 'backup.example.org:443',
        username: 'u',
        password: 'p',
        tls: { enabled: true },
      },
      source: 'Surge 的 https 代理（按带 TLS 的 HTTP 代理读入）',
      dropped: [],
    });
    expect(parsePaste('x = vmess, a.example.com, 1', catalog)).toEqual({
      error: expect.stringContaining('vmess'),
    });
  });
});

describe('Tsubasa share links', () => {
  it('keeps also entries and rejects duplicate or incompatible paths', () => {
    const link = 'tsubasa://end@host:15300?also=';
    expect(parsePaste(link + '2001:db8::7%2Cforward.example:9000&paths=2', catalog)).toMatchObject({
      outbound: { also: ['2001:db8::7', 'forward.example:9000'], paths: 2 },
    });
    for (const extra of [
      '',
      'host',
      'other,',
      'a@b',
      'a:0',
      'a:65536',
      'abc::xyz',
      'other&look=quic',
      'other&via=entry',
      'other&paths=16',
      'other&also=extra',
      'Other,other:15300',
      '[2001:db8::1]:15300,2001:db8::1',
    ]) {
      expect(parsePaste(link + extra, catalog)).toHaveProperty('error');
    }
  });

  it('keeps client networks, escaped credentials and explicit transport settings', () => {
    expect(
      parsePaste(
        'tsubasa://p%40ss%3A%23%2F%25%2B@Server.example:15300?obfs=tls&ip=10.9.0.0%2F24&transport=udp&fec=false&paths=16#%E5%AE%B6%20A',
        catalog,
      ),
    ).toEqual({
      outbound: {
        type: 'tsubasa',
        name: '家 A',
        server: 'server.example:15300',
        password: 'p@ss:#/%+',
        address: '10.9.0.0/24',
        transport: 'udp',
        obfs: true,
        fec: false,
        paths: 16,
      },
      source: 'Tsubasa 分享链接',
      dropped: [],
    });
    expect(parsePaste('tsubasa://secret@[2001:db8::1]:80', catalog)).toEqual({
      outbound: {
        type: 'tsubasa',
        password: 'secret',
        server: '[2001:db8::1]:80',
        obfs: false,
        fec: true,
        paths: 1,
      },
      source: 'Tsubasa 分享链接',
      dropped: [],
    });
  });

  it('keeps explicit PQ, handshakes and the two passwords separate', () => {
    const link = 'tsubasa://end@relay.example:15300?';
    expect(
      parsePaste(link + 'hello=browser&look=quic&via=entry%2B%26%40&pq=1&sni=site.example', catalog),
    ).toMatchObject({
      outbound: { password: 'end', relay_password: 'entry+&@', pq: true, look: 'quic', sni: 'site.example' },
      dropped: [],
    });
    expect(parsePaste(link + 'transport=faketcp&look=tls&pq=true', catalog)).toMatchObject({
      outbound: { transport: 'faketcp', look: 'tls', pq: true },
    });
    expect(parsePaste(link + 'pq=false', catalog)).toMatchObject({ outbound: { pq: false } });
  });

  it('reads the four explicit Streams spellings from links', () => {
    for (const [value, streams] of Object.entries({ 1: true, 0: false, true: true, false: false })) {
      expect(parsePaste(`tsubasa://end@host:1?streams=${value}`, catalog)).toMatchObject({
        outbound: { streams },
        dropped: [],
      });
    }
  });

  it('checks structured nodes too, without silently losing relay or transport options', () => {
    const node = {
      type: 'tsubasa',
      server: 'host',
      server_port: 1,
      password: 'end',
      relay_password: 'entry',
    };
    expect(parsePaste(JSON.stringify(node), catalog)).toMatchObject({
      outbound: { relay_password: 'entry' },
    });
    expect(parsePaste(JSON.stringify({ ...node, streams: false }), catalog)).toMatchObject({
      outbound: { streams: false },
    });
    expect(parsePaste(JSON.stringify({ ...node, streams: 'false' }), catalog)).toHaveProperty('error');
    expect(parsePaste(JSON.stringify({ ...node, paths: 2 }), catalog)).toHaveProperty('error');
    const clash =
      'proxies: [{type: tsubasa, server: host, port: 1, password: end, relay-password: entry, pq: false}]';
    expect(parsePaste(clash, catalog)).toMatchObject({ outbound: { relay_password: 'entry', pq: false } });
  });

  it('keeps both client networks or fixed addresses from a dual-stack link', () => {
    for (const address of [
      '10.9.0.0/24,fd09::/64',
      '10.9.0.2/24,fd09::2/64',
      '10.9.0.2/24,2001:db8:1:2:3:4:5:6/128',
    ]) {
      const link = 'tsubasa://end@host:1?ip=' + encodeURIComponent(address);
      expect(parsePaste(link, catalog)).toMatchObject({ outbound: { address } });
    }
  });

  it('rejects malformed or unsupported settings without quoting secrets', () => {
    for (const body of [
      'secret@host',
      'secret@host:0',
      'secret%gg@host:1',
      'secret%ff@host:1',
      'secret@host:1/../',
      'x:secret@host:1',
      'secret@other@host:1',
      'secret@host:1?paths=17',
      'secret@host:1?paths=0',
      'secret@host:1?fec=',
      'secret@host:1?ip=10.9.0.0/33',
      'secret@host:1?ip=10.9.0.256/24',
      'secret@host:1?ip=010.9.0.2/24',
      'secret@host:1?tr\tansport=udp',
      'secret@host:1?ip=10.9.0.0/24,fd00::2/129',
      'secret@host:1?ip=10.9.0.0/24,fd00::2::3/64',
      'secret@host:1?ip=10.9.0.0/24,10.9.0.2/24',
      'secret@host:1?ip=fd00::2/64',
      'secret@host:1?ip=10.9.0.0/24,fd00::2/64,fd00::3/64',
      'secret@host:1?obfs=tls&%6Fbfs=tls',
      'secret@host:1?transform=secret',
      'secret@host:1?via=',
      'secret@host:1?via=%ff',
      'secret@host:1?via=secret&paths=2',
      'secret@host:1?via=secret&%76ia=other',
      'secret@host:1?streams=on',
      'secret@host:1?streams=1&streams=0',
      'secret@host:1?hello=browser',
      'secret@host:1?pq=off',
      'secret@host:1?sni=host.example',
      'secret@host:1?look=quic&sni=127.0.0.1',
      'secret@host:1?look=quic&sni=bad.example,other.example',
      'secret@host:1?look=quic&hello=old',
      'secret@host:1?look=quic&paths=2',
      'secret@host:1?look=tls',
      'secret@host:1?look=quic&transport=faketcp',
      'secret@host:1?look=quic&obfs=tls',
      'secret@host:1?transport=faketcp',
      'secret@host:1?obfs=quic',
      'secret@host:1?look=quic&pq=0',
      'secret@host:1?secret-key=secret',
    ]) {
      const result = parsePaste('tsubasa://' + body, catalog);
      expect(result).toHaveProperty('error');
      expect(JSON.stringify(result)).not.toContain('secret');
    }
  });
});

describe('shadowsocks and anytls', () => {
  const ok = (text: string) => {
    const r = parsePaste(text, catalog);
    if ('error' in r) throw new Error(r.error);
    // A link without a name gets one in the form.
    expect(index.validateAs({ $ref: '#/$defs/outbound' }, { name: '名字', ...r.outbound })).toEqual([]);
    return r;
  };

  it('reads ss:// links in all three forms', () => {
    expect(ok('ss://YWVzLTI1Ni1nY206cGEvc3Mrd29yZA@ss.example.com:8388#%E9%A6%99%E6%B8%AF')).toEqual({
      outbound: {
        type: 'shadowsocks',
        name: '香港',
        server: 'ss.example.com:8388',
        method: 'aes-256-gcm',
        password: 'pa/ss+word',
      },
      source: 'Shadowsocks 分享链接',
      dropped: [],
    });
    // 2022 methods: percent-encoded, not base64; a plugin with its options.
    const key = 'YctPZ6U7xPPcU+gp3u+0tx==';
    expect(
      ok(
        `ss://2022-blake3-aes-128-gcm:${encodeURIComponent(key)}@[2001:db8::1]:443/?plugin=obfs-local%3Bobfs%3Dhttp%3Bobfs-host%3Dexample.com&group=x`,
      ),
    ).toEqual({
      outbound: {
        type: 'shadowsocks',
        server: '[2001:db8::1]:443',
        method: '2022-blake3-aes-128-gcm',
        password: key,
        plugin: 'obfs-local',
        plugin_opts: 'obfs=http;obfs-host=example.com',
      },
      source: 'Shadowsocks 分享链接',
      dropped: ['group'],
    });
    // The whole link in base64.
    expect(ok('ss://Y2hhY2hhMjAtaWV0Zi1wb2x5MTMwNTpwd0B4LmV4YW1wbGUuY29tOjgzODg=#old').outbound).toEqual({
      type: 'shadowsocks',
      name: 'old',
      server: 'x.example.com:8388',
      method: 'chacha20-ietf-poly1305',
      password: 'pw',
    });
    expect(parsePaste('ss://YWVzLTI1Ni1nY206cA@a.example.com:1/?plugin=kcptun', catalog)).toEqual({
      error: expect.stringContaining('kcptun'),
    });
  });

  it('reads anytls:// links', () => {
    expect(ok('anytls://letmein@example.com/?sni=real.example.com')).toEqual({
      outbound: {
        type: 'anytls',
        server: 'example.com:443',
        password: 'letmein',
        tls: { server_name: 'real.example.com' },
      },
      source: 'AnyTLS 分享链接',
      dropped: [],
    });
    const r = ok('anytls://0fdf77d7-d4ba@[2409:8a71:6a00:1953::615]:8964/?insecure=1#my%20tag');
    expect(r.outbound).toEqual({
      type: 'anytls',
      name: 'my tag',
      server: '[2409:8a71:6a00:1953::615]:8964',
      password: '0fdf77d7-d4ba',
      tls: { insecure: true },
    });
    expect(r.dropped).toEqual([]);
  });

  it('reads sing-box shadowsocks and anytls outbounds, dropping what Rivulet lacks', () => {
    const r = ok(
      '{"type": "anytls", "tag": "a", "server": "a.example.com", "server_port": 443, "password": "p", "tls": {"enabled": true, "server_name": "a.example.com", "insecure": true, "utls": {"enabled": true}}}',
    );
    expect(r.outbound).toEqual({
      type: 'anytls',
      name: 'a',
      server: 'a.example.com:443',
      password: 'p',
      tls: { server_name: 'a.example.com', insecure: true },
    });
    expect(r.dropped).toEqual(['tls.utls']);
    expect(
      ok(
        '{"type": "shadowsocks", "tag": "s", "server": "s.example.com", "server_port": 8388, "method": "aes-128-gcm", "password": "p", "network": "tcp", "multiplex": {"enabled": true, "protocol": "smux", "brutal": {}}}',
      ).dropped,
    ).toEqual(['network', 'multiplex.brutal']);
  });
});

describe('more surge lines', () => {
  const ok = (text: string) => {
    const r = parsePaste(text, catalog);
    if ('error' in r) throw new Error(r.error);
    // A link without a name gets one in the form.
    expect(index.validateAs({ $ref: '#/$defs/outbound' }, { name: '名字', ...r.outbound })).toEqual([]);
    return r;
  };

  it('reads ss with simple-obfs, anytls, socks5 and http', () => {
    expect(
      ok(
        'Proxy-SS = ss, 1.2.3.4, 8000, encrypt-method=chacha20-ietf-poly1305, password=abcd1234, obfs=http, obfs-host=example.com, udp-relay=true, tfo=true',
      ),
    ).toEqual({
      outbound: {
        type: 'shadowsocks',
        name: 'Proxy-SS',
        server: '1.2.3.4:8000',
        method: 'chacha20-ietf-poly1305',
        password: 'abcd1234',
        plugin: 'obfs-local',
        plugin_opts: 'obfs=http;obfs-host=example.com',
      },
      source: 'Surge 的写法',
      dropped: ['tfo'],
    });
    expect(
      ok('Proxy-AnyTLS = anytls, 192.168.20.6, 443, password=pwd, sni=a.example.com, reuse=true'),
    ).toEqual({
      outbound: {
        type: 'anytls',
        name: 'Proxy-AnyTLS',
        server: '192.168.20.6:443',
        password: 'pwd',
        tls: { server_name: 'a.example.com' },
      },
      source: 'Surge 的写法',
      dropped: [],
    });
    expect(
      ok('S5 = socks5, 1.2.3.4, 1080, user, pass, udp-relay=true, underlying-proxy=中转').outbound,
    ).toEqual({
      type: 'socks',
      name: 'S5',
      server: '1.2.3.4:1080',
      username: 'user',
      password: 'pass',
      detour: '中转',
    });
    const http = ok('H = http, 1.2.3.4, 8080, skip-cert-verify=true');
    expect(http.outbound).toEqual({ type: 'http', name: 'H', server: '1.2.3.4:8080' });
    expect(http.dropped).toEqual(['skip-cert-verify']);
    expect(parsePaste('T = socks5-tls, 1.2.3.4, 443', catalog)).toEqual({
      error: expect.stringContaining('不走 TLS'),
    });
  });
});

describe('VLESS paste', () => {
  const uuid = '00000000-0000-4000-8000-000000000001';
  const link = `vless://${uuid}@[2001:db8::1]:443`;

  it('imports a TLS WebSocket share link using the correct SNI and Host', () => {
    expect(
      parsePaste(
        `${link}?encryption=none&security=tls&fp=chrome&sni=edge.example.com&type=ws&host=ws.example.com&path=%2Fray#%E8%8A%82%E7%82%B9`,
        catalog,
      ),
    ).toEqual({
      source: 'VLESS 分享链接',
      dropped: [],
      outbound: {
        type: 'vless',
        name: '节点',
        server: '[2001:db8::1]:443',
        uuid,
        tls: { enabled: true, server_name: 'edge.example.com' },
        transport: { type: 'ws', path: '/ray', headers: { Host: 'ws.example.com' } },
      },
    });
  });

  it('imports a Clash VLESS node with HTTPUpgrade and mux options', () => {
    const text = `proxies:
  - name: node
    type: vless
    server: node.example.com
    port: 443
    uuid: ${uuid}
    tls: true
    servername: edge.example.com
    udp: true
    packet-encoding: xudp
    network: ws
    ws-opts:
      path: /upgrade
      headers:
        Host: edge.example.com
      v2ray-http-upgrade: true
      v2ray-http-upgrade-fast-open: true
    smux: {enabled: true, min-streams: 3}`;
    expect(parsePaste(text, catalog)).toEqual({
      source: 'Clash VLESS 节点',
      dropped: ['ws-opts.v2ray-http-upgrade-fast-open'],
      outbound: {
        type: 'vless',
        name: 'node',
        server: 'node.example.com:443',
        uuid,
        packet_encoding: 'xudp',
        tls: { enabled: true, server_name: 'edge.example.com' },
        transport: { type: 'httpupgrade', path: '/upgrade', headers: { Host: 'edge.example.com' } },
        multiplex: { enabled: true, min_streams: 3 },
      },
    });
  });

  it('preserves the sing-box transport and explicit length-prefixed UDP', () => {
    const outbound = {
      type: 'vless',
      name: 'node',
      server: 'node.example.com:443',
      uuid,
      packet_encoding: '',
      tls: { enabled: true },
      transport: { type: 'httpupgrade', path: '/upgrade', host: 'edge.example.com' },
    };
    expect(parsePaste(JSON.stringify({ outbounds: [outbound] }), catalog)).toEqual({
      source: 'sing-box 出站',
      dropped: [],
      outbound,
    });
  });

  it('imports REALITY links and reports the Chrome fingerprint and ignored spider path', () => {
    expect(
      parsePaste(
        `${link}?security=reality&pbk=publickey&sid=abcd&sni=front.example.com&spx=%2F&fp=firefox`,
        catalog,
      ),
    ).toMatchObject({
      outbound: {
        tls: {
          enabled: true,
          server_name: 'front.example.com',
          reality: { enabled: true, public_key: 'publickey', short_id: 'abcd' },
        },
      },
      dropped: ['spx（跳过爬虫设置）', 'fp（使用 Chrome 指纹）'],
    });
  });

  it('preserves sing-box REALITY settings and maps Clash REALITY options', () => {
    const tls = {
      enabled: true,
      server_name: 'front.example.com',
      reality: { enabled: true, public_key: 'publickey', short_id: '0012', mldsa65_verify: 'mldsa' },
    };
    expect(parsePaste(JSON.stringify({ type: 'vless', tls }), catalog)).toMatchObject({
      outbound: { tls },
      dropped: [],
    });
    expect(
      parsePaste(
        `type: vless
port: 443
servername: front.example.com
reality-opts: {public-key: publickey, short-id: 0012, mldsa65-verify: mldsa}`,
        catalog,
      ),
    ).toMatchObject({ outbound: { tls }, dropped: [] });
  });

  it('reports missing REALITY parameters and disallows non-TCP transports', () => {
    expect(parsePaste(`${link}?security=reality&pbk=publickey`, catalog)).toEqual({
      error: expect.stringContaining('sni'),
    });
    expect(
      parsePaste(`${link}?security=reality&pbk=publickey&sni=front.example.com&type=ws`, catalog),
    ).toEqual({ error: expect.stringContaining('type') });
  });

  it.each([
    [`${link}?security=tls&flow=unknown`, 'flow'],
    ['{ "type": "vless", "flow": "unknown" }', 'flow'],
    ['type: vless\nport: 443\nflow: unknown', 'flow'],
  ])('rejects unsupported features from %s', (text, field) => {
    expect(parsePaste(text, catalog)).toEqual({ error: `VLESS 的 ${field} 字段还不支持` });
  });

  it.each(['xtls-rprx-vision', 'xtls-rprx-vision-udp443'])('preserves Vision flow %s', (flow) => {
    for (const text of [
      `${link}?security=tls&flow=${flow}`,
      JSON.stringify({ type: 'vless', flow, tls: { enabled: true } }),
      `type: vless\nport: 443\ntls: true\nflow: ${flow}`,
    ]) {
      expect(parsePaste(text, catalog)).toMatchObject({
        outbound: { flow, tls: { enabled: true } },
      });
    }
    expect(parsePaste(`type: vless\nport: 443\ntls: true\nflow: ${flow}`, catalog)).toMatchObject({
      outbound: { packet_encoding: 'xudp' },
    });
  });
});

describe('Hysteria2 paste', () => {
  it('imports a multi-port share link including encoded userpass and Salamander', () => {
    expect(
      parsePaste(
        'hy2://user:p%40ss@[2001:db8::1]:443,2000-2002/?sni=example.org&insecure=1&obfs=salamander&obfs-password=key#test',
        catalog,
      ),
    ).toEqual({
      source: 'Hysteria2 分享链接',
      dropped: [],
      outbound: {
        type: 'hysteria2',
        name: 'test',
        server: '[2001:db8::1]',
        server_ports: ['443', '2000:2002'],
        password: 'user:p@ss',
        tls: { server_name: 'example.org', insecure: true },
        obfs: { type: 'salamander', password: 'key' },
      },
    });
    expect(parsePaste('hysteria2://secret@example.org', catalog)).toMatchObject({
      outbound: { server: 'example.org:443' },
    });
  });

  it('translates Clash and keeps sing-box settings', () => {
    expect(
      parsePaste(
        `proxies:
  - name: test
    type: hysteria2
    server: example.org
    port: 443
    ports: 2000-2002
    hop-interval: 20
    up: 30 Mbps
    down: 100
    password: auth
    sni: example.org
    obfs: salamander
    obfs-password: key`,
        catalog,
      ),
    ).toMatchObject({
      source: 'Clash Hysteria2 节点',
      dropped: [],
      outbound: {
        server_ports: ['2000:2002'],
        hop_interval: '20s',
        up_mbps: 30,
        down_mbps: 100,
        password: 'auth',
        tls: { server_name: 'example.org' },
        obfs: { type: 'salamander', password: 'key' },
      },
    });
    expect(
      parsePaste(
        JSON.stringify({
          type: 'hysteria2',
          server: 'example.org',
          server_ports: '2000:2002',
          password: 'auth',
          tls: { insecure: true },
        }),
        catalog,
      ),
    ).toMatchObject({
      source: 'sing-box 出站',
      dropped: [],
      outbound: { server_ports: ['2000:2002'], tls: { insecure: true } },
    });
  });

  it('refuses unsupported certificate settings', () => {
    expect(parsePaste('hy2://secret@example.org/?insecure=1&pinSHA256=pin', catalog)).toHaveProperty('error');
    expect(parsePaste('{"type":"hysteria2","tls":{"reality":{}}}', catalog)).toHaveProperty('error');
  });
});
