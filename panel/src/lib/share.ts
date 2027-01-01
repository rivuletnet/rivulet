import { tr } from './locale';
// Reading a node from pasted text: a sing-box outbound (JSON, alone, in a list or inside a
// whole configuration), a Rivulet node, a Surge proxy line, a Clash node, or a share link. The result is a node in Rivulet's own fields (`name`, `server` as `host:port`). Which fields a
// type has comes from the schema's catalog; anything Rivulet has no field for is
// reported, not kept. The formats themselves are each one's public documentation:
// SIP002 for `ss://`, anytls-go's URI scheme for `anytls://`, Surge's manual for its lines.

import { isScalar, parseDocument, visit } from 'yaml';
import { inputKind, type Catalog, type FieldSpec } from './catalog';
import { parse, toValue } from './jsonc';

type Obj = Record<string, unknown>;
const isObj = (v: unknown): v is Obj => typeof v === 'object' && v !== null && !Array.isArray(v);

export interface Pasted {
  outbound: Obj;
  /** Where it came from, for the message: `sing-box 出站` or `naive 分享链接`. */
  source: string;
  /** Fields in the paste that Rivulet does not take. */
  dropped: string[];
}

export type PasteResult = Pasted | { error: string };

const LINKS = tr(
  'ss://、anytls://、naive+https://、vless://、hysteria2://、hy2://、tsubasa:// 链接',
  'ss://, anytls://, naive+https://, vless://, hysteria2://, hy2:// or tsubasa:// links',
  'ссылки ss://, anytls://, naive+https://, vless://, hysteria2://, hy2:// или tsubasa://',
);

function supported(catalog: Catalog): string {
  return catalog
    .ofRole('node')
    .map((t) => t.title)
    .join(tr('、', ', ', ', '));
}

function unknownType(catalog: Catalog, type: string): { error: string } {
  return {
    error: tr(
      'Rivulet 还没有 $1 类型的节点，支持的有 $2',
      'Rivulet does not support node type $1. Supported types: $2',
      'Тип узла $1 не поддерживается. Доступны: $2',
      type || tr('这种', 'this type', 'такого типа'),
      supported(catalog),
    ),
  };
}

/**
 * `o`'s fields that `fields` has, nested settings checked field by field too. A field the
 * schema allows one value for (`fixed`) is left out without a word when it has that value:
 * it says nothing, like `tls.enabled: true` of a protocol that always uses TLS.
 */
function keep(
  catalog: Catalog,
  o: Obj,
  fields: FieldSpec[],
  prefix: string,
  dropped: string[],
  fixed: Record<string, unknown> = {},
): Obj {
  const out: Obj = {};
  for (const [k, v] of Object.entries(o)) {
    const f = fields.find((x) => x.name === k);
    if (!f) {
      if (!(k in fixed && fixed[k] === v)) dropped.push(prefix + k);
      continue;
    }
    const sub = catalog.subfields(f);
    if (sub.length && isObj(v)) {
      const kept = keep(catalog, v, sub, `${prefix}${k}.`, dropped, catalog.fixed(f.schema));
      if (Object.keys(kept).length) out[k] = kept;
    } else out[k] = v;
  }
  return out;
}

/**
 * A node in Rivulet's fields: sing-box's `tag` is the `name`, and `server` with
 * `server_port` is one `host:port` (IPv6 in brackets).
 */
export function rivuletNode(o: Obj): Obj {
  const out: Obj = {};
  if (o.tag !== undefined && o.name === undefined) out.name = o.tag;
  for (const [k, v] of Object.entries(o)) {
    if (k === 'tag' || k === 'server_port') continue;
    out[k] = v;
  }
  if (typeof o.server === 'string') {
    const v6 = !o.server.startsWith('[') && o.server.indexOf(':') !== o.server.lastIndexOf(':');
    const hasPort = o.server_port !== undefined && o.server_port !== null;
    // A bare IPv6 address is bracketed, so a port never reads as part of it.
    if (v6 || (hasPort && o.server.includes(':') && !o.server.startsWith('['))) out.server = `[${o.server}]`;
    if (hasPort) out.server = `${String(out.server)}:${String(o.server_port)}`;
  }
  return out;
}

function fromSingBox(o: Obj, catalog: Catalog): PasteResult {
  o = rivuletNode(o);
  const type = String(o.type ?? '');
  const spec = catalog.spec(type);
  if (!spec || spec.role !== 'node') return unknownType(catalog, type);
  if (type === 'vless') {
    const issue = vlessFlowError(o.flow);
    if (issue) return issue;
    if (o.encryption !== undefined && o.encryption !== '' && o.encryption !== 'none')
      return unsupportedVless('encryption');
  }
  if (type === 'hysteria2') {
    const tls = o.tls;
    if (isObj(tls) && Object.hasOwn(tls, 'reality')) return unsupportedHysteria2('tls.reality');
    if (typeof o.server_ports === 'string') o = { ...o, server_ports: [o.server_ports] };
  }
  const dropped: string[] = [];
  const outbound = keep(catalog, o, [...spec.fields.values()], '', dropped);
  return { outbound, source: tr('sing-box 出站', 'sing-box outbound', 'выход sing-box'), dropped };
}

const decode = (s: string) => {
  try {
    return decodeURIComponent(s);
  } catch {
    return s;
  }
};
const unbracket = (host: string) => host.replace(/^\[|\]$/g, '');
/** Base64 or base64url, padded or not, as UTF-8 text; null when it is not. */
function base64(s: string): string | null {
  try {
    const std = s.replace(/-/g, '+').replace(/_/g, '/');
    const bytes = Uint8Array.from(atob(std + '='.repeat((4 - (std.length % 4)) % 4)), (c) => c.charCodeAt(0));
    return new TextDecoder('utf-8', { fatal: true }).decode(bytes);
  } catch {
    return null;
  }
}
/** The URL after the scheme, read under a scheme with no default port, so every part stays. */
function url(rest: string): URL | null {
  try {
    return new URL(`rivulet://${rest}`);
  } catch {
    return null;
  }
}
const tagOf = (u: URL) => decode(u.hash.replace(/^#/, ''));

function fromNaive(text: string): PasteResult {
  const m = /^naive\+(https|quic):\/\//i.exec(text);
  if (!m) return { error: '' };
  if (m[1]?.toLowerCase() === 'quic')
    return {
      error: tr(
        'Rivulet 的 Naive 目前只走 HTTP/2，不支持 naive+quic:// 链接',
        'Rivulet supports Naive over HTTP/2 only. naive+quic:// links are unsupported',
        'Naive в Rivulet работает только по HTTP/2. Ссылки naive+quic:// не поддерживаются',
      ),
    };
  const u = url(text.slice(m[0].length));
  if (!u) return { error: tr('链接格式不对', 'Invalid link format', 'Неверный формат ссылки') };
  const out: Obj = { type: 'naive' };
  const name = tagOf(u);
  if (name) out.tag = name;
  out.server = unbracket(u.hostname);
  out.server_port = u.port ? Number(u.port) : 443;
  if (u.username) out.username = decode(u.username);
  if (u.password) out.password = decode(u.password);
  const dropped = [...u.searchParams.keys()].filter((k) => k !== 'padding');
  return { outbound: out, source: tr('naive 分享链接', 'Naive share link', 'ссылка Naive'), dropped };
}

/** The plugin values the schema's Shadowsocks outbound accepts. */
function plugins(catalog: Catalog): string[] {
  const f = catalog.spec('shadowsocks')?.fields.get('plugin');
  if (!f || !catalog.index) return [];
  return inputKind(catalog.index, f.schema, false).choices.map(String);
}

/** Splits a SIP003 plugin argument at its first unescaped `;`: the plugin and its options. */
function splitPlugin(arg: string): [string, string] {
  for (let i = 0; i < arg.length; i++) {
    if (arg[i] === '\\') i++;
    else if (arg[i] === ';') return [arg.slice(0, i), arg.slice(i + 1)];
  }
  return [arg, ''];
}

/**
 * `ss://` (SIP002): `ss://userinfo@host:port/?plugin=…#tag`, the userinfo the base64url of
 * `method:password` or, as 2022 methods require, the two percent-encoded. The older
 * `ss://base64(method:password@host:port)#tag` is read too.
 */
function fromShadowsocks(text: string, catalog: Catalog): PasteResult {
  const rest = text.slice('ss://'.length);
  const hashAt = rest.indexOf('#');
  const body = hashAt < 0 ? rest : rest.slice(0, hashAt);
  const hash = hashAt < 0 ? '' : rest.slice(hashAt);
  let u: URL | null;
  let method: string;
  let password: string;
  if (!body.includes('@')) {
    // The whole link before the name in base64.
    const plain = base64(body.replace(/\/$/, ''));
    const at = plain?.lastIndexOf('@') ?? -1;
    if (!plain || at < 0)
      return { error: tr('ss:// 链接格式不对', 'Invalid ss:// link', 'Неверная ссылка ss://') };
    const cred = plain.slice(0, at);
    u = url(`${plain.slice(at + 1)}${hash}`);
    method = cred.slice(0, cred.indexOf(':'));
    password = cred.slice(cred.indexOf(':') + 1);
  } else {
    // Split by hand: standard base64 can hold a `/`, which a URL parser takes for the path.
    const at = body.lastIndexOf('@');
    const userinfo = body.slice(0, at);
    u = url(rest.slice(at + 1));
    // Percent-encoded `method:password` keeps its `:`; base64 never has one, and decodes
    // to the text itself.
    const encoded = userinfo.includes(':');
    const cred = encoded ? userinfo : (base64(decode(userinfo)) ?? '');
    const colon = cred.indexOf(':');
    if (colon < 0)
      return {
        error: tr(
          'ss:// 链接里读不出加密方式和密码',
          'Cannot read cipher and password from ss:// link',
          'Не удалось прочитать шифр и пароль из ss://',
        ),
      };
    const text = encoded ? decode : (x: string) => x;
    method = text(cred.slice(0, colon));
    password = text(cred.slice(colon + 1));
  }
  if (!u || !u.hostname)
    return { error: tr('ss:// 链接格式不对', 'Invalid ss:// link', 'Неверная ссылка ss://') };
  if (!catalog.spec('shadowsocks')) return unknownType(catalog, 'shadowsocks');
  const out: Obj = { type: 'shadowsocks' };
  const name = tagOf(u);
  if (name) out.tag = name;
  out.server = unbracket(u.hostname);
  if (u.port) out.server_port = Number(u.port);
  out.method = method;
  out.password = password;
  const dropped: string[] = [];
  for (const [k, v] of u.searchParams) {
    if (k !== 'plugin') {
      dropped.push(k);
      continue;
    }
    const [plugin, opts] = splitPlugin(v);
    if (!plugins(catalog).includes(plugin))
      return {
        error: tr(
          'Rivulet 只内置了 $1 插件，不支持 $2',
          'Rivulet includes only the $1 plugin. $2 is unsupported',
          'В Rivulet встроен только плагин $1. Плагин $2 не поддерживается',
          plugins(catalog).join(tr('、', ', ', ', ')),
          plugin,
        ),
      };
    out.plugin = plugin;
    if (opts) out.plugin_opts = opts;
  }
  return {
    outbound: out,
    source: tr('Shadowsocks 分享链接', 'Shadowsocks share link', 'ссылка Shadowsocks'),
    dropped,
  };
}

/** `anytls://password@host[:port]/?sni=…&insecure=0#tag` (anytls-go's URI scheme). */
function fromAnyTls(text: string, catalog: Catalog): PasteResult {
  const u = url(text.slice('anytls://'.length));
  if (!u || !u.hostname)
    return { error: tr('anytls:// 链接格式不对', 'Invalid anytls:// link', 'Неверная ссылка anytls://') };
  if (!catalog.spec('anytls')) return unknownType(catalog, 'anytls');
  const out: Obj = { type: 'anytls' };
  const name = tagOf(u);
  if (name) out.tag = name;
  out.server = unbracket(u.hostname);
  out.server_port = u.port ? Number(u.port) : 443;
  // The whole user part is the password, `:` included.
  const password = decode(u.username) + (u.password ? `:${decode(u.password)}` : '');
  if (password) out.password = password;
  const dropped: string[] = [];
  for (const [k, v] of u.searchParams) {
    if (k === 'sni' && v) out.tls = { ...(out.tls as Obj | undefined), server_name: v };
    else if (k === 'insecure' && v === '1') out.tls = { ...(out.tls as Obj | undefined), insecure: true };
    else if (k !== 'insecure' || v !== '0') dropped.push(k);
  }
  return { outbound: out, source: tr('AnyTLS 分享链接', 'AnyTLS share link', 'ссылка AnyTLS'), dropped };
}

function fromTsubasa(text: string, catalog: Catalog): PasteResult {
  if (!catalog.spec('tsubasa')) return unknownType(catalog, 'tsubasa');
  const rest = text.slice('tsubasa://'.length);
  const invalid = {
    error: tr(
      'tsubasa:// 链接需要密码、服务器和端口，请检查链接格式和转义',
      'A tsubasa:// link requires a password, server and port. Check formatting and escaping',
      'Для tsubasa:// нужны пароль, сервер и порт. Проверьте формат и экранирование',
    ),
  };
  // Check the authority before URL normalization can hide a path or extra credentials.
  if (/\p{Cc}/u.test(rest) || !/^[^:@/?#\\\s]+@[^@/?#\\\s]+:\d+\/?(?:[?#]|$)/.test(rest)) return invalid;
  let u: URL;
  try {
    decodeURIComponent(rest);
    u = new URL('http://' + rest);
  } catch {
    return invalid;
  }
  if (!u.hostname || u.port === '0') return invalid;
  const out: Obj = {
    type: 'tsubasa',
    server: unbracket(u.hostname),
    server_port: Number(u.port || 80), // HTTP elides an explicit :80.
    password: decodeURIComponent(u.username),
    obfs: false,
    fec: true,
    paths: 1,
  };
  const name = tagOf(u);
  if (name) out.tag = name;
  const seen = new Set<string>();
  for (const [key, value] of u.searchParams) {
    if (seen.has(key))
      return {
        error: tr(
          'Tsubasa 链接里有重复参数',
          'Duplicate parameters in Tsubasa link',
          'Повтор параметров в ссылке Tsubasa',
        ),
      };
    seen.add(key);
    switch (key) {
      case 'transport':
      case 'look':
      case 'sni':
        out[key] = value;
        break;
      case 'also':
        out.also = value.split(',', 16);
        break;
      case 'via':
        out.relay_password = value;
        break;
      case 'hello':
        if (value !== 'browser' || !u.searchParams.has('look'))
          return {
            error: tr(
              'Tsubasa 的 hello 只支持与 look 一起使用的 browser',
              'Tsubasa hello only supports browser together with look',
              'Для hello в Tsubasa доступен только browser вместе с look',
            ),
          };
        break;
      case 'obfs':
        if (value !== 'tls')
          return {
            error: tr(
              'Tsubasa 只支持 obfs=tls 混淆',
              'Tsubasa supports only obfs=tls',
              'В Tsubasa доступна только маскировка obfs=tls',
            ),
          };
        out.obfs = true;
        break;
      case 'ip':
        // parsePaste checks both CIDRs against the node schema.
        out.address = value;
        break;
      case 'pq':
      case 'streams':
      case 'fec':
        if (!['true', 'false', '0', '1'].includes(value))
          return {
            error: tr(
              'Tsubasa 的 $1 需要布尔值',
              'Tsubasa $1 must be a boolean',
              'В Tsubasa параметр $1 должен быть логическим',
              key,
            ),
          };
        out[key] = value === 'true' || value === '1';
        break;
      case 'paths':
        if (!/^\d+$/.test(value) || Number(value) < 1 || Number(value) > 16)
          return {
            error: tr(
              'Tsubasa 的 paths 需要 1 到 16 之间的整数',
              'Tsubasa paths must be an integer from 1 to 16',
              'В Tsubasa paths — целое число от 1 до 16',
            ),
          };
        out.paths = Number(value);
        break;
      default:
        return {
          error: tr(
            'Tsubasa 链接包含不支持的参数',
            'Unsupported parameters in Tsubasa link',
            'Неподдерживаемые параметры в ссылке Tsubasa',
          ),
        };
    }
  }
  return {
    outbound: out,
    source: tr('Tsubasa 分享链接', 'Tsubasa share link', 'ссылка Tsubasa'),
    dropped: [],
  };
}

/** Surge's proxy types and the outbound each is read as. */
function unsupportedVless(field: string): { error: string } {
  return {
    error: tr(
      'VLESS 的 $1 字段还不支持',
      'Unsupported VLESS field: $1',
      'Неподдерживаемое поле VLESS: $1',
      field,
    ),
  };
}

function vlessFlowError(flow: unknown): { error: string } | null {
  if (flow != null && flow !== '' && !visionFlow(flow)) return unsupportedVless('flow');
  return null;
}

function visionFlow(flow: unknown): flow is string {
  return flow === 'xtls-rprx-vision' || flow === 'xtls-rprx-vision-udp443';
}

function fromVless(text: string, catalog: Catalog): PasteResult {
  if (!catalog.spec('vless')) return unknownType(catalog, 'vless');
  const u = url(text.slice('vless://'.length));
  if (!u || !u.hostname || !u.username || u.password || !u.port || Number(u.port) === 0)
    return {
      error: tr(
        'vless:// 链接必须有 UUID、服务器和端口',
        'A vless:// link requires UUID, server and port',
        'Для vless:// нужны UUID, сервер и порт',
      ),
    };
  const q = u.searchParams;
  const security = q.get('security') || 'none';
  const flow = q.get('flow');
  const issue = vlessFlowError(flow);
  if (issue) return issue;
  if (!['none', 'tls', 'reality'].includes(security)) return unsupportedVless('security');
  if (q.get('encryption') && q.get('encryption') !== 'none') return unsupportedVless('encryption');
  const network = q.get('type') || 'tcp';
  if (visionFlow(flow) && (security === 'none' || (network !== 'tcp' && network !== 'raw')))
    return {
      error: tr(
        'Vision 需要直接使用 TLS 或 REALITY',
        'Vision requires direct TLS or REALITY',
        'Для Vision нужен TLS или REALITY без дополнительного транспорта',
      ),
    };
  if (security === 'reality' && network !== 'tcp' && network !== 'raw')
    return {
      error: tr(
        'REALITY 不能和 type 指定的额外传输层一起用',
        'REALITY cannot use the extra transport specified by type',
        'REALITY несовместим с дополнительным транспортом из type',
      ),
    };
  if (!['tcp', 'raw', 'ws', 'httpupgrade'].includes(network))
    return unsupportedVless(tr('type（传输层）', 'type (transport)', 'type (транспорт)'));
  if (q.get('headerType') && q.get('headerType') !== 'none') return unsupportedVless('headerType');

  const outbound: Obj = {
    type: 'vless',
    server: unbracket(u.hostname),
    server_port: Number(u.port),
    uuid: decode(u.username),
    ...(visionFlow(flow) ? { flow } : {}),
  };
  const used = new Set(['security', 'flow', 'encryption', 'type', 'headerType']);
  const notes: string[] = [];
  const name = tagOf(u);
  if (name) outbound.tag = name;
  if (security === 'reality') {
    const sni = q.get('sni');
    const publicKey = q.get('pbk');
    if (!sni || !publicKey)
      return {
        error: tr(
          'REALITY 分享链接需要 sni 和 pbk 字段',
          'REALITY links require sni and pbk',
          'Для ссылок REALITY нужны sni и pbk',
        ),
      };
    outbound.tls = {
      enabled: true,
      server_name: sni,
      reality: { enabled: true, public_key: publicKey, short_id: q.get('sid') ?? '' },
    };
    for (const key of ['sni', 'pbk', 'sid', 'spx', 'fp']) used.add(key);
    if (q.has('spx'))
      notes.push(
        tr('spx（跳过爬虫设置）', 'spx (crawler settings skipped)', 'spx (настройки обходчика пропущены)'),
      );
    if (q.has('fp'))
      notes.push(
        tr('fp（使用 Chrome 指纹）', 'fp (using Chrome fingerprint)', 'fp (используется отпечаток Chrome)'),
      );
  } else if (security === 'tls') {
    const sni = q.get('sni');
    outbound.tls = { enabled: true, ...(sni ? { server_name: sni } : {}) };
    used.add('sni');
    if (q.get('fp') === 'chrome') used.add('fp');
  }
  if (network === 'ws' || network === 'httpupgrade') {
    const path = q.get('path');
    const host = q.get('host');
    outbound.transport = {
      type: network,
      ...(path ? { path } : {}),
      ...(host ? (network === 'ws' ? { headers: { Host: host } } : { host }) : {}),
    };
    used.add('path');
    used.add('host');
  }
  const dropped = [...new Set(q.keys())].filter((key) => !used.has(key));
  return {
    outbound,
    source: tr('VLESS 分享链接', 'VLESS share link', 'ссылка VLESS'),
    dropped: [...notes, ...dropped],
  };
}

function fromClashVless(o: Obj, catalog: Catalog): PasteResult {
  if (!catalog.spec('vless')) return unknownType(catalog, 'vless');
  const issue = vlessFlowError(o.flow);
  if (issue) return issue;
  if (o.encryption && o.encryption !== 'none') return unsupportedVless('encryption');
  const network = o.network ?? 'tcp';
  if (!['tcp', 'ws', 'httpupgrade'].includes(String(network))) return unsupportedVless('network');
  const encoding = o['packet-encoding'] ?? (visionFlow(o.flow) ? 'xudp' : '');
  if (encoding !== 'xudp' && encoding !== '') return unsupportedVless('packet-encoding');

  const dropped: string[] = [];
  const used = new Set([
    'type',
    'name',
    'server',
    'port',
    'uuid',
    'flow',
    'encryption',
    'network',
    'packet-encoding',
    'tls',
  ]);
  const outbound: Obj = { type: 'vless', packet_encoding: encoding };
  if (visionFlow(o.flow)) outbound.flow = o.flow;
  for (const [from, to] of [
    ['name', 'tag'],
    ['server', 'server'],
    ['port', 'server_port'],
    ['uuid', 'uuid'],
  ] as const)
    if (o[from] !== undefined) outbound[to] = o[from];
  if (o.udp === true) used.add('udp');
  if (o.tls === true) {
    outbound.tls = { enabled: true, ...(o.servername ? { server_name: o.servername } : {}) };
    used.add('servername');
    if (o['client-fingerprint'] === 'chrome') used.add('client-fingerprint');
  }
  if (Object.hasOwn(o, 'reality-opts')) {
    if (network !== 'tcp')
      return {
        error: tr(
          'REALITY 不能和 network 指定的额外传输层一起用',
          'REALITY cannot use the extra transport specified by network',
          'REALITY несовместим с дополнительным транспортом из network',
        ),
      };
    const opts = o['reality-opts'];
    if (!isObj(opts) || !opts['public-key'] || !o.servername)
      return {
        error: tr(
          'Clash 的 REALITY 节点需要 reality-opts.public-key 和 servername',
          'Clash REALITY nodes require reality-opts.public-key and servername',
          'Узлам Clash REALITY нужны reality-opts.public-key и servername',
        ),
      };
    const reality: Obj = {
      enabled: true,
      public_key: opts['public-key'],
      short_id: opts['short-id'] ?? '',
    };
    if (opts['mldsa65-verify'] !== undefined) reality.mldsa65_verify = opts['mldsa65-verify'];
    outbound.tls = { enabled: true, server_name: o.servername, reality };
    used.add('reality-opts');
    used.add('servername');
    for (const key of Object.keys(opts)) {
      if (!['public-key', 'short-id', 'mldsa65-verify'].includes(key)) dropped.push(`reality-opts.${key}`);
    }
  }
  if (network === 'ws' || network === 'httpupgrade') {
    const key = network === 'ws' ? 'ws-opts' : 'httpupgrade-opts';
    const opts = o[key];
    const transport: Obj = { type: network };
    if (isObj(opts)) {
      used.add(key);
      if (network === 'ws' && opts['v2ray-http-upgrade'] === true) transport.type = 'httpupgrade';
      const fields: Record<string, string | undefined> = { path: 'path', headers: 'headers' };
      if (transport.type === 'ws') {
        fields['max-early-data'] = 'max_early_data';
        fields['early-data-header-name'] = 'early_data_header_name';
      }
      if (network === 'httpupgrade') fields.host = 'host';
      for (const [k, v] of Object.entries(opts)) {
        const mapped = Object.hasOwn(fields, k) ? fields[k] : undefined;
        if (mapped) transport[mapped] = v;
        else if (k !== 'v2ray-http-upgrade') dropped.push(`${key}.${k}`);
      }
    }
    outbound.transport = transport;
  }
  if (isObj(o.smux)) {
    used.add('smux');
    const multiplex: Obj = {};
    for (const [k, v] of Object.entries(o.smux)) {
      if (['enabled', 'protocol', 'padding', 'max-connections', 'min-streams', 'max-streams'].includes(k))
        multiplex[k.replaceAll('-', '_')] = v;
      else dropped.push(`smux.${k}`);
    }
    outbound.multiplex = multiplex;
  }
  dropped.push(...Object.keys(o).filter((key) => !used.has(key)));
  return { outbound, source: tr('Clash VLESS 节点', 'Clash VLESS node', 'узел Clash VLESS'), dropped };
}

function unsupportedHysteria2(field: string): { error: string } {
  return {
    error: tr(
      'Hysteria2 的 $1 字段还不支持',
      'Unsupported Hysteria2 field: $1',
      'Неподдерживаемое поле Hysteria2: $1',
      field,
    ),
  };
}

function hysteriaPortRanges(ports: string): string[] | null {
  const ranges = ports.split(',').map((range) => range.trim().replace('-', ':'));
  for (const range of ranges) {
    if (!/^\d{1,5}(:\d{1,5})?$/.test(range)) return null;
    const [start, end = start] = range.split(':').map(Number);
    if (!start || !end || end < start || end > 65535) return null;
  }
  return ranges;
}

function hysteriaObfs(kind: unknown, password: unknown): Obj | null {
  return kind === 'salamander' && typeof password === 'string' && password ? { type: kind, password } : null;
}

function fromHysteria2(text: string, catalog: Catalog): PasteResult {
  if (!catalog.spec('hysteria2')) return unknownType(catalog, 'hysteria2');
  const rest = text.slice(text.indexOf('://') + 3);
  const match = /^([^/?#]*)(.*)$/.exec(rest);
  const authority = match?.[1] ?? '';
  const split = authority.lastIndexOf('@');
  const server = /^((?:\[[^\]]+\])|[^:]+)(?::(.*))?$/.exec(authority.slice(split + 1));
  if (split <= 0 || !server)
    return {
      error: tr(
        'Hysteria2 链接必须有密码和服务器',
        'Hysteria2 links require a password and server',
        'Для ссылок Hysteria2 нужны пароль и сервер',
      ),
    };
  const u = url((server[1] ?? '') + (match?.[2] ?? ''));
  if (!u?.hostname || (u.pathname && u.pathname !== '/'))
    return { error: tr('Hysteria2 链接格式不对', 'Invalid Hysteria2 link', 'Неверная ссылка Hysteria2') };
  const password = decode(authority.slice(0, split));
  const ports = server[2];
  const outbound: Obj = { type: 'hysteria2', server: unbracket(u.hostname), password };
  if (ports === undefined) outbound.server_port = 443;
  else {
    const ranges = hysteriaPortRanges(ports);
    if (!ranges)
      return { error: tr('Hysteria2 端口格式不对', 'Invalid Hysteria2 port', 'Неверный порт Hysteria2') };
    if (/^\d+$/.test(ports)) outbound.server_port = Number(ports);
    else outbound.server_ports = ranges;
  }
  const tag = tagOf(u);
  if (tag) outbound.tag = tag;
  const tls: Obj = {};
  for (const [key, value] of u.searchParams) {
    switch (key) {
      case 'sni':
        tls.server_name = value;
        break;
      case 'insecure':
        if (value !== '0' && value !== '1')
          return {
            error: tr(
              'Hysteria2 的 insecure 必须是 0 或 1',
              'Hysteria2 insecure must be 0 or 1',
              'В Hysteria2 insecure должен быть равен 0 или 1',
            ),
          };
        tls.insecure = value === '1';
        break;
      case 'obfs':
      case 'obfs-password':
        break;
      default:
        return unsupportedHysteria2(tr('链接参数', 'Link parameters', 'Параметры ссылки'));
    }
  }
  if (Object.keys(tls).length) outbound.tls = tls;
  if (u.searchParams.has('obfs') || u.searchParams.has('obfs-password')) {
    const obfs = hysteriaObfs(u.searchParams.get('obfs'), u.searchParams.get('obfs-password'));
    if (!obfs) return unsupportedHysteria2('obfs');
    outbound.obfs = obfs;
  }
  return {
    outbound,
    source: tr('Hysteria2 分享链接', 'Hysteria2 share link', 'ссылка Hysteria2'),
    dropped: [],
  };
}

function fromClashHysteria2(o: Obj, catalog: Catalog): PasteResult {
  if (!catalog.spec('hysteria2')) return unknownType(catalog, 'hysteria2');
  if ('fingerprint' in o || 'name-cert-verify' in o || 'reality-opts' in o)
    return unsupportedHysteria2(tr('证书设置', 'Certificate settings', 'Настройки сертификата'));
  if ('alpn' in o && (!Array.isArray(o.alpn) || o.alpn.length !== 1 || o.alpn[0] !== 'h3'))
    return unsupportedHysteria2('alpn');
  const outbound: Obj = { type: 'hysteria2' };
  const fields = { name: 'tag', server: 'server', port: 'server_port', password: 'password' };
  for (const [key, field] of Object.entries(fields)) if (key in o) outbound[field] = o[key];
  if ('ports' in o) {
    const ranges = typeof o.ports === 'string' && hysteriaPortRanges(o.ports);
    if (!ranges)
      return { error: tr('Hysteria2 端口格式不对', 'Invalid Hysteria2 port', 'Неверный порт Hysteria2') };
    outbound.server_ports = ranges;
  }
  if ('hop-interval' in o) {
    const interval = String(o['hop-interval']);
    if (!/^\d+$/.test(interval)) return unsupportedHysteria2('hop-interval');
    outbound.hop_interval = `${interval}s`;
  }
  for (const [key, field] of [
    ['up', 'up_mbps'],
    ['down', 'down_mbps'],
  ] as const) {
    if (!(key in o)) continue;
    const number = /^(\d+)\s*(?:Mbps)?$/.exec(String(o[key]).trim())?.[1];
    if (number === undefined || Number(number) > 4294967295) return unsupportedHysteria2(key);
    outbound[field] = Number(number);
  }
  if (o.obfs || o['obfs-password']) {
    const obfs = hysteriaObfs(o.obfs, o['obfs-password']);
    if (!obfs) return unsupportedHysteria2('obfs');
    outbound.obfs = obfs;
  }
  const tls: Obj = {};
  if ('sni' in o || 'servername' in o) tls.server_name = o.sni ?? o.servername;
  if ('skip-cert-verify' in o) tls.insecure = o['skip-cert-verify'];
  if (Object.keys(tls).length) outbound.tls = tls;
  const used = new Set([
    ...Object.keys(fields),
    'ports',
    'hop-interval',
    'up',
    'down',
    'obfs',
    'obfs-password',
    'alpn',
    'sni',
    'servername',
    'skip-cert-verify',
    'type',
    'udp',
  ]);
  return {
    outbound,
    source: tr('Clash Hysteria2 节点', 'Clash Hysteria2 node', 'узел Clash Hysteria2'),
    dropped: Object.keys(o).filter((key) => !used.has(key)),
  };
}

function fromClash(o: Obj, catalog: Catalog): PasteResult {
  if (o.type === 'tsubasa') {
    if ('server_port' in o || ('relay-password' in o && 'relay_password' in o))
      return {
        error: tr(
          'Tsubasa 节点里有重复参数',
          'Duplicate parameters in Tsubasa node',
          'Узел Tsubasa содержит повторы параметров',
        ),
      };
    const { port, 'relay-password': relay, ...fields } = o;
    const node: Obj = { ...fields, server_port: port };
    if (relay !== undefined) node.relay_password = relay;
    for (const key of ['password', 'relay_password']) {
      if (typeof node[key] === 'number') node[key] = String(node[key]);
    }
    return {
      outbound: node,
      source: tr('Clash Tsubasa 节点', 'Clash Tsubasa node', 'узел Clash Tsubasa'),
      dropped: [],
    };
  }
  return o.type === 'hysteria2' ? fromClashHysteria2(o, catalog) : fromClashVless(o, catalog);
}

function clashNode(value: unknown): Obj | undefined {
  const nodes =
    isObj(value) && Array.isArray(value.proxies) ? value.proxies : Array.isArray(value) ? value : [value];
  return nodes.find(
    (node): node is Obj =>
      isObj(node) &&
      ((node.type === 'tsubasa' && Object.hasOwn(node, 'port')) ||
        (node.type === 'vless' &&
          ['name', 'port', 'network', 'reality-opts', 'ws-opts'].some((key) => Object.hasOwn(node, key))) ||
        (node.type === 'hysteria2' &&
          ['name', 'port', 'ports', 'obfs-password'].some((key) => Object.hasOwn(node, key)))),
  );
}

function parseClashYaml(text: string): Obj | undefined {
  try {
    const doc = parseDocument(text, { stringKeys: true });
    if (doc.errors.length) return undefined;
    visit(doc, {
      Pair(_key, pair) {
        // An all-digit hex short ID can look like a YAML number. Keep its
        // original spelling, including any leading zeroes.
        if (
          isScalar(pair.key) &&
          pair.key.value === 'short-id' &&
          isScalar(pair.value) &&
          typeof pair.value.value === 'number' &&
          pair.value.source !== undefined
        ) {
          pair.value.value = pair.value.source;
        }
      },
    });
    return clashNode(doc.toJS({ maxAliasCount: 20 }));
  } catch {
    return undefined;
  }
}

const SURGE: Record<string, { type: string; tls?: boolean; credentials?: boolean }> = {
  http: { type: 'http', credentials: true },
  https: { type: 'http', tls: true, credentials: true },
  socks5: { type: 'socks', credentials: true },
  ss: { type: 'shadowsocks' },
  // Surge reads its old `custom` type as `ss`.
  custom: { type: 'shadowsocks' },
  snell: { type: 'snell' },
  anytls: { type: 'anytls' },
  // Not Surge's own: the same shape for Naive.
  naive: { type: 'naive', credentials: true },
};

/**
 * A Surge proxy line: `名字 = 类型, 主机, 端口, 参数=值, …`, for `http`, `https` (HTTP over
 * TLS), `socks5`, `ss`, `snell`, `anytls` and, in the same shape, `naive`. Credentials of
 * `http`, `https`, `socks5` and `naive` are the two values after the port or
 * `username=`/`password=`.
 */
function fromSurge(line: string, catalog: Catalog): PasteResult | null {
  const m = /^([^=]+?)\s*=\s*([a-z0-9-]+)\s*,(.*)$/i.exec(line);
  if (!m) return null;
  const [, name, kind, rest] = m as unknown as [string, string, string, string];
  const how = SURGE[kind.toLowerCase()];
  if (!how) {
    const why =
      kind.toLowerCase() === 'socks5-tls'
        ? tr(
            '（Rivulet 的 SOCKS5 出站不走 TLS）',
            ' (Rivulet SOCKS5 outbounds do not use TLS)',
            ' (выход SOCKS5 в Rivulet не использует TLS)',
          )
        : '';
    return {
      error: tr(
        'Rivulet 还没有 Surge 的 $1 类型的节点$2，支持的有 $3',
        'Unsupported Surge node type $1$2. Supported types: $3',
        'Тип узла Surge $1$2 не поддерживается. Доступны: $3',
        kind,
        why,
        supported(catalog),
      ),
    };
  }
  const spec = catalog.spec(how.type);
  if (!spec) return unknownType(catalog, how.type);
  const parts = rest
    .split(',')
    .map((p) => p.trim())
    .filter(Boolean);
  const positional = parts.filter((p) => !p.includes('='));
  const params = new Map(
    parts
      .filter((p) => p.includes('='))
      .map((p) => [p.slice(0, p.indexOf('=')).trim().toLowerCase(), p.slice(p.indexOf('=') + 1).trim()]),
  );
  const [server, port, user, pass] = positional;
  if (!server)
    return {
      error: tr(
        'Surge 的写法里缺少服务器地址',
        'Missing server address in Surge entry',
        'Нет адреса сервера в записи Surge',
      ),
    };
  const out: Obj = { type: how.type, tag: name.trim(), server: unbracket(server) };
  if (port) out.server_port = Number(port);
  const dropped: string[] = [];
  const take = (key: string, field: string, f: (v: string) => unknown = (v) => v) => {
    const v = params.get(key);
    if (v !== undefined) out[field] = f(v);
    params.delete(key);
  };
  /** A parameter Rivulet already behaves as when it has this value; any other value is reported. */
  const implied = (key: string, value: string) => {
    if (params.get(key) === value) params.delete(key);
  };
  const tls: Obj = how.tls ? { enabled: true } : {};
  if (how.credentials) {
    if (user) out.username = user;
    if (pass) out.password = pass;
    take('username', 'username');
    take('password', 'password');
  }
  switch (how.type) {
    case 'shadowsocks': {
      take('encrypt-method', 'method');
      take('password', 'password');
      implied('udp-relay', 'true');
      const obfs = params.get('obfs');
      if (obfs) {
        out.plugin = 'obfs-local';
        const host = params.get('obfs-host');
        const uri = params.get('obfs-uri');
        out.plugin_opts = [`obfs=${obfs}`, host && `obfs-host=${host}`, uri && `obfs-uri=${uri}`]
          .filter(Boolean)
          .join(';');
        for (const k of ['obfs', 'obfs-host', 'obfs-uri']) params.delete(k);
      }
      break;
    }
    case 'socks':
      implied('udp-relay', 'true');
      break;
    case 'snell':
      take('psk', 'psk');
      take('version', 'version', Number);
      take('reuse', 'reuse', (v) => v === 'true');
      take('mode', 'mode');
      break;
    case 'anytls':
      take('password', 'password');
      // Rivulet always reuses sessions, as `reuse=true` (the default) asks.
      implied('reuse', 'true');
      break;
  }
  if (spec.fields.has('tls')) {
    const sni = params.get('sni');
    params.delete('sni');
    if (sni && sni !== 'off') tls.server_name = sni;
    implied('skip-cert-verify', 'false');
    if (Object.keys(tls).length) out.tls = tls;
  }
  if (spec.fields.has('detour')) take('underlying-proxy', 'detour');
  dropped.push(...params.keys());
  const expected = how.credentials ? 4 : 2;
  if (positional.length > expected)
    dropped.push(tr('多余的位置参数', 'Extra positional arguments', 'Лишние позиционные аргументы'));
  const source =
    kind.toLowerCase() === 'https'
      ? tr(
          'Surge 的 https 代理（按带 TLS 的 HTTP 代理读入）',
          'Surge HTTPS proxy (imported as HTTP with TLS)',
          'Прокси HTTPS Surge (импортирован как HTTP с TLS)',
        )
      : tr('Surge 的写法', 'Surge configuration', 'конфигурация Surge');
  return { outbound: out, source, dropped };
}

// Compare normalized addresses including inherited ports. The schema already
// checks the shape and forbids credentials, paths and unsupported carriers.
function validTsubasaEntries(node: Obj): boolean {
  if (!Array.isArray(node.also)) return true;
  if (node.also.length + Number(node.paths ?? 1) > 16) return false;
  try {
    const primary = new URL('http://' + String(node.server));
    const key = (u: URL) => u.hostname.replace(/\.$/, '') + ':' + (u.port || '80');
    const entries = new Set([key(primary)]);
    for (const item of node.also as string[]) {
      const bareV6 = !item.startsWith('[') && item.indexOf(':') !== item.lastIndexOf(':');
      const text = bareV6 ? '[' + item + ']' : item;
      const port = /^(?:\[.*\]|[^:]+):\d+$/.test(text) ? '' : ':' + (primary.port || '80');
      const u = new URL('http://' + text + port);
      if (entries.has(key(u))) return false;
      entries.add(key(u));
    }
    return true;
  } catch {
    return false;
  }
}

/** The first node in the pasted text, or why there is none. */
export function parsePaste(raw: string, catalog: Catalog): PasteResult {
  const r = parseAny(raw, catalog);
  if ('error' in r) return r;
  const outbound = rivuletNode(r.outbound);
  if (outbound.type === 'tsubasa') {
    // Dropping an unknown option could change the handshake or bypass a relay.
    const spec = catalog.spec('tsubasa');
    if (!spec || !catalog.index) return unknownType(catalog, 'tsubasa');
    if (
      r.dropped.length ||
      catalog.index.validateAs({ $ref: '#/$defs/node' }, { name: 'node', ...outbound }).length ||
      !validTsubasaEntries(outbound)
    )
      return {
        error: tr(
          'Tsubasa 节点参数无效或组合不受支持，请检查传输方式、握手外观和路径数',
          'Invalid or incompatible Tsubasa settings. Check transport, handshake appearance and path count',
          'Недопустимые или несовместимые настройки Tsubasa. Проверьте транспорт, вид рукопожатия и количество путей',
        ),
      };
  }
  return { ...r, outbound };
}

function parseAny(raw: string, catalog: Catalog): PasteResult {
  const text = raw.trim();
  if (!text) return { error: '' };
  // A Surge line, alone or among others (a `[Proxy]` section).
  const section = /^\[[^[\]{}"]*\]\s*$/m.test(text.split('\n')[0] ?? '');
  if (section || !/^[[{"]/.test(text)) {
    for (const line of text.split('\n')) {
      const t = line.trim();
      if (!t || t.startsWith('#') || t.startsWith('//') || /^\[.*\]$/.test(t)) continue;
      if (/^[a-z][\w+.-]*:\/\//i.test(t)) break;
      const r = fromSurge(t, catalog);
      if (r) return r;
    }
  }
  const link = text.split(/\s/)[0] ?? '';
  if (/^naive\+/i.test(link)) return fromNaive(link);
  if (/^ss:\/\//i.test(link)) return fromShadowsocks(link, catalog);
  if (/^anytls:\/\//i.test(link)) return fromAnyTls(link, catalog);
  if (/^tsubasa:\/\//i.test(link)) return fromTsubasa(text.split('\n')[0]?.trim() ?? '', catalog);
  if (/^vless:\/\//i.test(link)) return fromVless(link, catalog);
  if (/^(hysteria2|hy2):\/\//i.test(link)) return fromHysteria2(link, catalog);
  if (/^[a-z][\w+.-]*:\/\//i.test(text)) {
    const scheme = text.slice(0, text.indexOf(':'));
    return {
      error: tr(
        '暂时只认 sing-box 的出站配置、Clash 节点、Surge 的写法和 $1，不认 $2:// 链接',
        'Supports sing-box outbounds, Clash nodes, Surge configuration and $1. $2:// links are unsupported',
        'Поддерживаются выходы sing-box, узлы Clash, конфигурация Surge и $1. Ссылки $2:// не поддерживаются',
        LINKS,
        scheme,
      ),
    };
  }
  const { root, errors } = parse(text.startsWith('"') ? `{${text}}` : text);
  if (errors.length) {
    const clash = parseClashYaml(text);
    if (clash) return fromClash(clash, catalog);
    return {
      error: tr(
        '看不出是什么：请粘贴 sing-box JSON、Clash 节点、Surge 配置或 $1',
        'Unrecognized input. Paste sing-box JSON, a Clash node, Surge configuration or $1',
        'Неизвестный формат. Вставьте JSON sing-box, узел Clash, конфигурацию Surge или $1',
        LINKS,
      ),
    };
  }
  const value = toValue(root);
  const clash = clashNode(value);
  if (clash) return fromClash(clash, catalog);
  const candidates: unknown[] = Array.isArray(value)
    ? value
    : isObj(value) && Array.isArray(value.nodes)
      ? value.nodes
      : isObj(value) && Array.isArray(value.outbounds)
        ? value.outbounds
        : [value];
  const proxy =
    candidates.find((c) => isObj(c) && catalog.spec(String(c.type))?.role === 'node') ??
    candidates.find(isObj);
  if (!isObj(proxy))
    return { error: tr('里面没有出站配置', 'No outbound configuration found', 'Нет конфигурации выхода') };
  return fromSingBox(proxy, catalog);
}
