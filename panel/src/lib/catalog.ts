// Component types as the configuration schema describes them: display names, roles, the
// server and port fields, secrets, which fields come first in a form. The panel has no
// code of its own per protocol; a type the kernel adds shows up here.

import { SchemaIndex, describe, schemaText, type Schema } from './schema';

type Obj = Record<string, unknown>;
const isObj = (v: unknown): v is Obj => typeof v === 'object' && v !== null && !Array.isArray(v);

/** How interfaces treat a node, group or endpoint type (`x-rivulet-role`). */
export type Role = 'node' | 'group' | 'direct' | 'block' | 'endpoint';
/** The one value a field's schema allows (`const`, or an `enum` of one), if so. */
function single(v: unknown): { value: unknown } | undefined {
  if (!isObj(v)) return undefined;
  if ('const' in v) return { value: v.const };
  if (Array.isArray(v.enum) && v.enum.length === 1) return { value: v.enum[0] };
  return undefined;
}

const ROLES: readonly Role[] = ['node', 'group', 'direct', 'block', 'endpoint'];

export interface FieldSpec {
  name: string;
  /** The label forms show (`title`), else the field's name. */
  title: string;
  description: string;
  required: boolean;
  /** A password or key, masked (`x-rivulet-secret`). */
  secret: boolean;
  /** Names a node, group or endpoint (`x-rivulet-reference`). */
  reference: boolean;
  default: unknown;
  schema: Schema;
}

/** Which section of the profile a type's components live in. */
export type Kind = 'node' | 'group' | 'endpoint';
export const KINDS: readonly Kind[] = ['node', 'group', 'endpoint'];
/** The profile section of a kind: `nodes`, `groups`, `endpoints`. */
export const sectionOf = (kind: Kind) => `${kind}s` as 'nodes' | 'groups' | 'endpoints';

export interface TypeSpec {
  kind: Kind;
  type: string;
  title: string;
  description: string;
  role: Role;
  /** The display name over TLS (`x-rivulet-tls-title`), like `HTTPS`. */
  tlsTitle: string | null;
  /** The field holding the server's `host:port`, for nodes. */
  server: string | null;
  /** Fields a form shows first, in order (`x-rivulet-primary`, required ones included). */
  primary: FieldSpec[];
  /** Every other field but `type` and `name`, for "更多". */
  more: FieldSpec[];
  fields: Map<string, FieldSpec>;
}

export class Catalog {
  readonly index: SchemaIndex | null;
  private readonly types = new Map<string, TypeSpec>();

  constructor(schema: unknown) {
    this.index = isObj(schema) ? new SchemaIndex(schema) : null;
    const defs = isObj(schema) && isObj(schema.$defs) ? schema.$defs : {};
    for (const kind of KINDS) {
      const def = defs[kind];
      const branches = isObj(def) && Array.isArray(def.oneOf) ? (def.oneOf as unknown[]) : [];
      for (const b of branches) {
        const spec = isObj(b) ? this.typeSpec(kind, b) : null;
        // Sections share names, not types; the first definition wins.
        if (spec && !this.types.has(spec.type)) this.types.set(spec.type, spec);
      }
    }
  }

  private typeSpec(kind: TypeSpec['kind'], b: Obj): TypeSpec | null {
    const props = isObj(b.properties) ? b.properties : {};
    const typeProp = this.resolve(props.type);
    const type = isObj(typeProp) && typeof typeProp.const === 'string' ? typeProp.const : null;
    if (!type) return null;
    const fields = new Map(this.fieldsOf(b).map((f) => [f.name, f]));
    const names = Array.isArray(b['x-rivulet-primary']) ? (b['x-rivulet-primary'] as unknown[]) : [];
    const primary = names.flatMap((n) => fields.get(String(n)) ?? []);
    // Required fields belong up front even if the schema forgot to say so.
    for (const f of fields.values())
      if (f.required && f.name !== 'type' && f.name !== 'name' && !primary.includes(f)) primary.push(f);
    const more = [...fields.values()].filter(
      (f) => f.name !== 'type' && f.name !== 'name' && !primary.includes(f),
    );
    const role = String(b['x-rivulet-role'] ?? '');
    const str = (v: unknown) => (typeof v === 'string' && v in props ? v : null);
    return {
      kind,
      type,
      title: typeof b.title === 'string' && b.title ? schemaText(b.title) : type,
      description: describe(b),
      role: (ROLES as readonly string[]).includes(role) ? (role as Role) : kind,
      tlsTitle: typeof b['x-rivulet-tls-title'] === 'string' ? b['x-rivulet-tls-title'] : null,
      server: str(b['x-rivulet-server']),
      primary,
      more,
      fields,
    };
  }

  private resolve(s: unknown): Schema {
    return this.index ? this.index.resolve(s as Schema) : (s as Schema);
  }

  /** The fields of an object schema that allow one value only, with that value. */
  fixed(s: Schema): Record<string, unknown> {
    const r = this.resolve(s);
    if (!isObj(r) || !isObj(r.properties)) return {};
    const out: Record<string, unknown> = {};
    for (const [name, p] of Object.entries(r.properties)) {
      const one = single(this.resolve(p));
      if (name !== 'type' && one !== undefined) out[name] = one.value;
    }
    return out;
  }

  /** The fields of an object schema, in the schema's order, with what forms need. */
  fieldsOf(s: Schema): FieldSpec[] {
    const r = this.resolve(s);
    if (!isObj(r) || !isObj(r.properties)) return [];
    const required = Array.isArray(r.required) ? (r.required as string[]) : [];
    // A field with one valid value (like `tls.enabled` of a protocol that always uses TLS)
    // has nothing to choose; no form shows it.
    return Object.entries(r.properties)
      .filter(([name, p]) => name === 'type' || single(this.resolve(p)) === undefined)
      .map(([name, p]) => {
        const own = isObj(p) ? p : {};
        const resolved = this.resolve(p);
        const rp = isObj(resolved) ? resolved : {};
        return {
          name,
          title:
            typeof own.title === 'string'
              ? schemaText(own.title)
              : typeof rp.title === 'string'
                ? schemaText(rp.title)
                : name,
          description: describe(own) || describe(rp),
          required: required.includes(name),
          secret: own['x-rivulet-secret'] === true || rp['x-rivulet-secret'] === true,
          reference: own['x-rivulet-reference'] === 'outbound' || rp['x-rivulet-reference'] === 'outbound',
          default: rp.default,
          schema: p as Schema,
        };
      });
  }

  /** The type's description from the schema, or undefined when the schema has no such type. */
  spec(type: string): TypeSpec | undefined {
    return this.types.get(type);
  }

  /** Node, group and endpoint types with this role, in the schema's order. */
  ofRole(role: Role): TypeSpec[] {
    return [...this.types.values()].filter((t) => t.role === role);
  }

  /** What a type is for interfaces. A type the schema does not know is treated as a node. */
  role(type: string): Role {
    return this.types.get(type)?.role ?? 'node';
  }

  /** The type's display name, or the type itself when the schema has none. */
  label(type: string): string {
    return this.types.get(type)?.title ?? type;
  }

  /** The display name of a component: its type's, or the one over TLS when it has TLS on. */
  labelOf(o: Obj): string {
    const type = typeOf(o);
    const spec = this.types.get(type);
    if (spec?.tlsTitle && isObj(o.tls) && o.tls.enabled === true) return spec.tlsTitle;
    return spec?.title ?? type;
  }

  /** The server of a node as written (`host:port`, IPv6 in brackets), or null. */
  address(o: Obj): string | null {
    const spec = this.types.get(typeOf(o));
    const server = spec?.server ? o[spec.server] : undefined;
    return typeof server === 'string' && server ? server : null;
  }

  /** The host of a node, without the port or brackets, or null. */
  host(o: Obj): string | null {
    const server = this.address(o);
    return server ? splitHostPort(server).host : null;
  }

  /**
   * The fields of a nested settings object (`tls`, `multiplex`), its primary ones first, or
   * none for other fields.
   */
  subfields(f: FieldSpec): FieldSpec[] {
    const r = this.resolve(f.schema);
    if (!isObj(r) || r.type !== 'object' || !isObj(r.properties)) return [];
    const first = Array.isArray(r['x-rivulet-primary']) ? (r['x-rivulet-primary'] as unknown[]) : [];
    const rank = (name: string) => (first.includes(name) ? first.indexOf(name) : first.length);
    return this.fieldsOf(r).sort((a, b) => rank(a.name) - rank(b.name));
  }
}

/** A catalog that knows no types, until the schema arrives. */
export const NO_CATALOG = new Catalog(null);

export type InputKind = 'select' | 'bool' | 'int' | 'string' | 'secret' | 'list' | 'json';

/** The display name of a choice: its `x-rivulet-enum-titles` entry, or the value itself. */
export function choiceLabel(titles: Record<string, string>, v: unknown): string {
  return titles[JSON.stringify(v)] ?? String(v);
}

/**
 * How a field is edited, from its schema: a list of choices, a switch, a number, text…
 * `titles` has the display names of choices (`x-rivulet-enum-titles`), by their JSON.
 */
export function inputKind(
  index: SchemaIndex,
  s: Schema,
  secret: boolean,
): { kind: InputKind; choices: unknown[]; titles: Record<string, string> } {
  const types: string[] = [];
  const choices: unknown[] = [];
  const titles: Record<string, string> = {};
  let itemsAreStrings = false;
  const visit = (x: Schema, depth: number) => {
    const r = index.resolve(x);
    if (!isObj(r) || depth > 4) return;
    if (typeof r.type === 'string') types.push(r.type);
    if (Array.isArray(r.type)) types.push(...(r.type as string[]));
    if ('const' in r) choices.push(r.const);
    if (Array.isArray(r.enum)) {
      choices.push(...r.enum);
      const names = r['x-rivulet-enum-titles'];
      if (Array.isArray(names))
        r.enum.forEach((v, i) => {
          if (typeof names[i] === 'string') titles[JSON.stringify(v)] = schemaText(names[i]);
        });
    }
    if (r.type === 'array' && isObj(index.resolve(r.items as Schema))) {
      const it = index.resolve(r.items as Schema) as Obj;
      if (it.type === 'string' || Array.isArray(it.enum)) itemsAreStrings = true;
    }
    for (const k of ['anyOf', 'oneOf'])
      if (Array.isArray(r[k])) for (const b of r[k] as Schema[]) visit(b, depth + 1);
  };
  visit(s, 0);
  const kind = ((): InputKind => {
    if (choices.length && !types.includes('array')) return 'select';
    if (types.includes('boolean')) return 'bool';
    if (types.includes('array') && itemsAreStrings) return 'list';
    if (types.includes('object') || types.includes('array')) return 'json';
    if (types.includes('integer') || types.includes('number')) return 'int';
    if (types.includes('string')) return secret ? 'secret' : 'string';
    return 'json';
  })();
  return { kind, choices: kind === 'select' || kind === 'list' ? choices : [], titles };
}

/** A starting value for a field: its default, the first choice, or an empty value of its type. */
export function blank(index: SchemaIndex | null, s: Schema): unknown {
  const r = index ? index.resolve(s) : s;
  if (!isObj(r)) return '';
  if (r.default !== undefined) return r.default;
  if ('const' in r) return r.const;
  if (Array.isArray(r.enum) && r.enum.length) return r.enum[0];
  const first = Array.isArray(r.anyOf) ? (r.anyOf as Schema[])[0] : undefined;
  switch (Array.isArray(r.type) ? r.type[0] : r.type) {
    case 'object':
      return {};
    case 'array':
      return [];
    case 'boolean':
      return false;
    case 'integer':
    case 'number':
      return typeof r.minimum === 'number' ? r.minimum : 0;
    case 'string':
      return '';
    default:
      return first !== undefined ? blank(index, first) : '';
  }
}

/** A new component of a type, with its required fields filled in so that it can be edited. */
export function newComponent(spec: TypeSpec, name: string, index: SchemaIndex | null = null): Obj {
  const out: Obj = { type: spec.type, name };
  for (const f of spec.primary) {
    if (f.name === spec.server) out[f.name] = 'example.com:443';
    else if (f.required) out[f.name] = blank(index, f.schema);
  }
  return out;
}

/** A component's type; a group without one is a selector. */
export function typeOf(o: Obj, kind?: Kind): string {
  if (typeof o.type === 'string') return o.type;
  return kind === 'group' || (kind === undefined && Array.isArray(o.members)) ? 'selector' : '';
}

/** `host` and `port` of `host:port`, `[v6]:port` or a host alone. */
export function splitHostPort(s: string): { host: string; port: number | null } {
  const v6 = /^\[([^\]]*)\](?::(\d+))?$/.exec(s);
  if (v6) return { host: v6[1] ?? '', port: v6[2] ? Number(v6[2]) : null };
  const i = s.lastIndexOf(':');
  if (i > 0 && s.indexOf(':') === i && /^\d+$/.test(s.slice(i + 1)))
    return { host: s.slice(0, i), port: Number(s.slice(i + 1)) };
  return { host: s, port: null };
}
