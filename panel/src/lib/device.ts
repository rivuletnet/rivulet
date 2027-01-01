import { tr } from './locale.ts';
// This device's settings (`device.get`): the local proxy, TUN, the endpoints' identities on
// this machine, and the control section the panel may only read. Forms come from the
// configuration schema's `$defs/device`; an endpoint setting says which types it applies to
// (`x-rivulet-types`).
import type { FieldSpec } from './catalog.ts';

type Obj = Record<string, unknown>;
const isObj = (v: unknown): v is Obj => typeof v === 'object' && v !== null && !Array.isArray(v);
const same = (a: unknown, b: unknown) => JSON.stringify(a ?? null) === JSON.stringify(b ?? null);

/** Only an existing, enabled listener participates in capture or panel access. */
export function activeListener(value: unknown): Obj | null {
  return isObj(value) && value.enabled !== false ? value : null;
}

/** The switch keeps the saved port even if the form has an unconfirmed edit. */
export function toggleProxy(draft: unknown, saved: unknown, on: boolean): Obj {
  const proxy = isObj(draft) ? draft : {};
  const port = isObj(saved) ? saved.port : undefined;
  return { ...withField(proxy, 'enabled', on ? undefined : false), port: port ?? 7488 };
}

/** Where each part of the device document is described in the configuration schema. */
export const DEVICE_SCHEMA = {
  proxy: { $ref: '#/$defs/device/properties/proxy' },
  tun: { $ref: '#/$defs/device/properties/tun' },
  endpoint: { $ref: '#/$defs/device/properties/endpoints/additionalProperties' },
  peer: {
    $ref: '#/$defs/device/properties/endpoints/additionalProperties/properties/peers/additionalProperties',
  },
} as const;

/** The parts this page edits; `control` goes through the file or the local socket only. */
export const EDITED = ['proxy', 'tun'] as const;

/**
 * The top-level replacements `device.set` takes to turn `base` into `draft`: changed parts
 * whole (null removes one), and only the endpoint identities that changed.
 */
export function deviceChanges(base: unknown, draft: unknown): Obj {
  const b = isObj(base) ? base : {};
  const d = isObj(draft) ? draft : {};
  const out: Obj = {};
  for (const key of EDITED) if (!same(b[key], d[key])) out[key] = d[key] ?? null;
  const be = isObj(b.endpoints) ? b.endpoints : {};
  const de = isObj(d.endpoints) ? d.endpoints : {};
  const endpoints: Obj = {};
  for (const name of new Set([...Object.keys(be), ...Object.keys(de)]))
    if (!same(be[name], de[name])) endpoints[name] = de[name] ?? null;
  if (Object.keys(endpoints).length) out.endpoints = endpoints;
  return out;
}

/** `value` with `key` set, or removed when undefined; an empty object becomes undefined. */
export function withField(value: unknown, key: string, v: unknown): Obj | undefined {
  const next: Obj = { ...(isObj(value) ? value : {}) };
  if (v === undefined) Reflect.deleteProperty(next, key);
  else next[key] = v;
  return Object.keys(next).length ? next : undefined;
}

/** Names other settings refer to, like a listener's `name`: kept under "更多" with a value. */
const TUCKED = new Set(['name']);

/**
 * The fields with a value first, in the schema's order; the rest for "更多", names that
 * rules refer to leading.
 */
export function splitFields(
  fields: readonly FieldSpec[],
  valueOf: (name: string) => unknown,
): { set: FieldSpec[]; more: FieldSpec[] } {
  const set = fields.filter((f) => !TUCKED.has(f.name) && (valueOf(f.name) !== undefined || f.required));
  const rest = fields.filter((f) => !set.includes(f));
  return {
    set,
    more: [...rest.filter((f) => TUCKED.has(f.name)), ...rest.filter((f) => !TUCKED.has(f.name))],
  };
}

/** A port of `0` means one picked at start: the form shows it empty, as "自动". */
export function shownValue(
  name: string,
  value: unknown,
): { value: unknown; placeholder: string | undefined } {
  return name === 'listen_port' && value === 0
    ? { value: undefined, placeholder: tr('自动', 'Automatic', 'Авто') }
    : { value, placeholder: undefined };
}

/** A field a pre-shared key per peer stands in for: `peers/<public key>`. */
const PEER = 'peers/';

/**
 * The identity fields of an endpoint of `type` (all of them when the type is unknown), with
 * `peers` spelled out as one pre-shared key per peer the configuration lists.
 */
export function endpointFields(
  fields: readonly FieldSpec[],
  peerField: FieldSpec | undefined,
  type: string | null,
  config: unknown,
  name: string,
): FieldSpec[] {
  const applies = (f: FieldSpec) => {
    const types = isObj(f.schema) ? f.schema['x-rivulet-types'] : undefined;
    return type === null || !Array.isArray(types) || types.includes(type);
  };
  const own = fields.filter(applies);
  const out = own.filter((f) => f.name !== 'peers');
  if (!peerField || !own.some((f) => f.name === 'peers')) return out;
  const endpoint =
    isObj(config) && Array.isArray(config.endpoints)
      ? config.endpoints.find((e) => isObj(e) && e.name === name)
      : undefined;
  const peers = isObj(endpoint) && Array.isArray(endpoint.peers) ? endpoint.peers.filter(isObj) : [];
  for (const p of peers) {
    if (typeof p.public_key !== 'string' || !p.public_key) continue;
    const at = typeof p.address === 'string' ? p.address : `${p.public_key.slice(0, 8)}…`;
    out.push({ ...peerField, name: `${PEER}${p.public_key}`, title: `${peerField.title} · ${at}` });
  }
  return out;
}

/** An identity's value for a field of {@link endpointFields}. */
export function identityValue(id: unknown, name: string): unknown {
  if (!isObj(id)) return undefined;
  if (!name.startsWith(PEER)) return id[name];
  const peer = isObj(id.peers) ? id.peers[name.slice(PEER.length)] : undefined;
  return isObj(peer) ? peer.pre_shared_key : undefined;
}

/** `id` with a field of {@link endpointFields} set, or removed when undefined. */
export function withIdentity(id: unknown, name: string, v: unknown): Obj | undefined {
  if (!name.startsWith(PEER)) return withField(id, name, v);
  const key = name.slice(PEER.length);
  const peers = isObj(id) && isObj(id.peers) ? id.peers : undefined;
  return withField(id, 'peers', withField(peers, key, withField(peers?.[key], 'pre_shared_key', v)));
}

export interface EndpointEntry {
  name: string;
  /** The endpoint's type, when the configuration in use has it. */
  type: string | null;
}

/**
 * Endpoints with an identity on this device: those of the configuration in use, then
 * identities kept for endpoints of other configurations.
 */
export function endpointEntries(config: unknown, device: unknown): EndpointEntry[] {
  const configured = isObj(config) && Array.isArray(config.endpoints) ? config.endpoints.filter(isObj) : [];
  const out: EndpointEntry[] = configured.map((e) => ({
    name: String(e.name ?? ''),
    type: typeof e.type === 'string' ? e.type : null,
  }));
  const ids = isObj(device) && isObj(device.endpoints) ? Object.keys(device.endpoints) : [];
  for (const name of ids) if (!out.some((e) => e.name === name)) out.push({ name, type: null });
  return out.filter((e) => e.name);
}

export interface PanelFacts {
  /** `127.0.0.1:7489`, or null when the HTTP port is off. */
  listen: string | null;
  tls: boolean;
  /** `24 小时`. */
  session: string | null;
  accounts: number;
}

function duration(s: number): string {
  if (s % 86_400 === 0) return tr('$1 天', '$1 d', '$1 дн.', s / 86_400);
  if (s % 3600 === 0) return tr('$1 小时', '$1 h', '$1 ч', s / 3600);
  if (s % 60 === 0) return tr('$1 分钟', '$1 min', '$1 мин', s / 60);
  return tr('$1 秒', '$1 s', '$1 с', s);
}

/** What the control section says about the panel, read only. */
export function panelFacts(device: unknown): PanelFacts {
  const control = isObj(device) && isObj(device.control) ? device.control : {};
  const http = activeListener(control.http);
  const host = typeof http?.listen === 'string' ? http.listen : '127.0.0.1';
  const port = typeof http?.listen_port === 'number' ? http.listen_port : null;
  const ttl = typeof http?.session_ttl === 'string' ? http.session_ttl : '1d';
  const scale: Record<string, number> = { ms: 0.001, s: 1, m: 60, h: 3600, d: 86400 };
  const seconds = parseInt(ttl, 10) * (scale[ttl.replace(/^\d+/, '')] ?? 1);
  return {
    listen: http && port !== null ? `${host.includes(':') ? `[${host}]` : host}:${port}` : null,
    tls: !!http && isObj(http.tls),
    session: http ? duration(seconds) : null,
    accounts: Array.isArray(control.accounts) ? control.accounts.length : 0,
  };
}
