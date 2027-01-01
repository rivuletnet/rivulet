import { language, tr } from './locale.ts';
// The configuration's JSON Schema, as `config.schema` returns it: which fields a place
// takes, what they mean and whether a value fits. Only the keywords the kernel's schema
// uses are understood; anything else is accepted.

import type { Path } from './jsonc';

type SchemaText = Record<string, { en: string; ru: string }>;
let labels: SchemaText = {};

/** Loaded along with config.schema. A missing translation never disables editing. */
export async function loadSchemaText(): Promise<void> {
  if (language === 'zh') return;
  try {
    labels = (await import('../../../apps/schema-text.json', { with: { type: 'json' } })).default;
  } catch {
    // Offline or older deployments can still show the schema's own labels.
  }
}

export function schemaText(value: string): string {
  return language === 'zh' ? value : (labels[value]?.[language] ?? value);
}

export type Schema = { [key: string]: unknown } | boolean;
type Obj = Record<string, unknown>;

const isObj = (v: unknown): v is Obj => typeof v === 'object' && v !== null && !Array.isArray(v);

/** The keys are serialized protocol values. Only the schema's display names are localized. */
export function addEnumTitles(schema: Obj, titles: Record<string, string>): void {
  const names = schema['x-rivulet-enum-titles'];
  if (!Array.isArray(schema.enum) || !Array.isArray(names)) return;
  schema.enum.forEach((v, i) => {
    if (typeof names[i] === 'string') titles[JSON.stringify(v)] = schemaText(names[i]);
  });
}

export interface Issue {
  path: Path;
  message: string;
  /** The issue is about a property name rather than its value. */
  key?: boolean;
  missing?: string;
}

export interface FieldInfo {
  name: string;
  description: string;
  required: boolean;
  schema: Schema;
}

export class SchemaIndex {
  readonly root: Schema;
  constructor(root: Schema) {
    this.root = root;
  }

  /** Follows `$ref` to the definition it names. */
  resolve(s: Schema): Schema {
    let cur = s;
    for (let i = 0; i < 16 && isObj(cur) && typeof cur.$ref === 'string'; i++) {
      const ref = cur.$ref;
      if (!ref.startsWith('#/')) return true;
      let target: unknown = this.root;
      for (const seg of ref.slice(2).split('/')) target = isObj(target) ? target[seg] : undefined;
      const { $ref: _ref, ...rest } = cur;
      cur = Object.keys(rest).length
        ? { ...(isObj(target) ? target : {}), ...rest }
        : ((target as Schema | undefined) ?? true);
    }
    return cur;
  }

  /**
   * The schemas that apply to `value`, with `oneOf`/`anyOf` narrowed to the branches it
   * fits (an outbound's `type` picks its branch) and `if`/`then`/`else` decided.
   */
  branches(s: Schema, value: unknown): Obj[] {
    const r = this.resolve(s);
    if (!isObj(r)) return [];
    const out: Obj[] = [r];
    for (const key of ['oneOf', 'anyOf'] as const) {
      const list = r[key];
      if (!Array.isArray(list)) continue;
      const fitting = list.filter((b: Schema) => this.fits(b, value));
      // Nothing fits (yet): every branch whose type matches stays possible.
      const chosen = fitting.length ? fitting : list.filter((b: Schema) => typeFits(this.resolve(b), value));
      for (const b of chosen) out.push(...this.branches(b as Schema, value));
    }
    if (Array.isArray(r.allOf)) for (const b of r.allOf) out.push(...this.branches(b as Schema, value));
    if (r.if !== undefined) {
      const next = this.fits(r.if as Schema, value) ? r.then : r.else;
      if (next !== undefined) out.push(...this.branches(next as Schema, value));
    }
    return out;
  }

  /** A branch fits when its discriminating `const` fields agree and its type matches. */
  private fits(s: Schema, value: unknown): boolean {
    const r = this.resolve(s);
    if (!isObj(r)) return r !== false;
    if (!typeFits(r, value)) return false;
    if (isObj(value) && isObj(r.properties)) {
      for (const [k, p] of Object.entries(r.properties)) {
        const rp = this.resolve(p as Schema);
        if (isObj(rp) && 'const' in rp && k in value && value[k] !== rp.const) return false;
        if (
          isObj(rp) &&
          'const' in rp &&
          !(k in value) &&
          Array.isArray(r.required) &&
          r.required.includes(k)
        )
          return false;
      }
    }
    return this.check(r, value, [], true).length === 0;
  }

  /** The schemas for the value at `path` inside `doc`. */
  at(path: Path, doc: unknown): Obj[] {
    let schemas = this.branches(this.root, doc);
    let value = doc;
    for (const seg of path) {
      const child =
        isObj(value) || Array.isArray(value) ? (value as Record<string | number, unknown>)[seg] : undefined;
      const next: Obj[] = [];
      for (const s of schemas) {
        const sub = childSchema(s, seg);
        if (sub !== undefined) next.push(...this.branches(sub, child));
      }
      schemas = next;
      value = child;
    }
    return schemas;
  }

  /** Fields an object at `path` may have, required ones first. */
  fields(path: Path, doc: unknown): FieldInfo[] {
    const out = new Map<string, FieldInfo>();
    for (const s of this.at(path, doc)) {
      if (!isObj(s.properties)) continue;
      const required = Array.isArray(s.required) ? (s.required as string[]) : [];
      for (const [name, p] of Object.entries(s.properties)) {
        const prev = out.get(name);
        const description = describe(this.resolve(p as Schema));
        out.set(name, {
          name,
          description: prev?.description || description,
          required: (prev?.required ?? false) || required.includes(name),
          schema: p as Schema,
        });
      }
    }
    return [...out.values()].sort((a, b) => Number(b.required) - Number(a.required));
  }

  /** What the value at `path` is for, from the schema's descriptions. */
  description(path: Path, doc: unknown): string {
    for (const s of this.at(path, doc)) {
      const d = describe(s);
      if (d) return d;
    }
    return '';
  }

  /** Values the place at `path` takes from a fixed list: enum and const values, booleans. */
  choices(path: Path, doc: unknown, titles?: Record<string, string>): unknown[] {
    const out: unknown[] = [];
    const add = (v: unknown) => !out.some((x) => x === v) && out.push(v);
    const visit = (s: Schema, depth: number) => {
      const r = this.resolve(s);
      if (!isObj(r) || depth > 4) return;
      if ('const' in r) add(r.const);
      if (Array.isArray(r.enum)) {
        r.enum.forEach(add);
        if (titles) addEnumTitles(r, titles);
      }
      if (r.type === 'boolean') [true, false].forEach(add);
      for (const k of ['oneOf', 'anyOf'])
        if (Array.isArray(r[k])) for (const b of r[k] as Schema[]) visit(b, depth + 1);
    };
    // The discriminator: every branch's `type` const, before one is chosen.
    const parentPath = path.slice(0, -1);
    const last = path.at(-1);
    if (typeof last === 'string') {
      for (const s of this.atRaw(parentPath, doc)) {
        for (const key of ['oneOf', 'anyOf']) {
          if (!Array.isArray(s[key])) continue;
          for (const b of s[key] as Schema[]) {
            const rb = this.resolve(b);
            const p = isObj(rb) && isObj(rb.properties) ? this.resolve(rb.properties[last] as Schema) : null;
            if (isObj(p) && 'const' in p) add(p.const);
          }
        }
      }
    }
    for (const s of this.at(path, doc)) visit(s, 0);
    return out;
  }

  /** Like `at`, without narrowing the last step's branches. */
  private atRaw(path: Path, doc: unknown): Obj[] {
    if (!path.length) {
      const r = this.resolve(this.root);
      return isObj(r) ? [r] : [];
    }
    const parent = this.at(path.slice(0, -1), doc);
    const seg = path.at(-1) as string | number;
    const out: Obj[] = [];
    for (const s of parent) {
      const sub = childSchema(s, seg);
      const r = sub === undefined ? undefined : this.resolve(sub);
      if (isObj(r)) out.push(r);
    }
    return out;
  }

  /** Everything wrong with `value`, by path. */
  validate(value: unknown): Issue[] {
    return this.check(this.root, value, [], false);
  }

  /** Everything wrong with `value` as a value of `s` (a `$ref` into the schema, say), by path. */
  validateAs(s: Schema, value: unknown): Issue[] {
    return this.check(s, value, [], false);
  }

  private check(s: Schema, value: unknown, path: Path, quick: boolean): Issue[] {
    const r = this.resolve(s);
    if (r === true || r === undefined) return [];
    if (r === false)
      return [{ path, message: tr('这里不允许有值', 'No value allowed here', 'Значение здесь недопустимо') }];
    const issues: Issue[] = [];
    const fail = (message: string, at = path, key = false, missing?: string) =>
      issues.push({ path: at, message, key, missing });

    if (!typeFits(r, value)) {
      fail(tr('应该是$1', 'Expected $1', 'Ожидается: $1', typeLabel(r)));
      return issues;
    }
    if ('const' in r && value !== r.const)
      fail(tr('应该是 $1', 'Expected $1', 'Ожидается: $1', JSON.stringify(r.const)));
    if (Array.isArray(r.enum) && !r.enum.includes(value))
      fail(
        tr(
          '只能是 $1 之一',
          'Choose one of: $1',
          'Выберите одно из значений: $1',
          r.enum.map((v) => JSON.stringify(v)).join(tr('、', ', ', ', ')),
        ),
      );
    if (typeof value === 'number') {
      if (typeof r.minimum === 'number' && value < r.minimum) fail(rangeText(r, value));
      else if (typeof r.maximum === 'number' && value > r.maximum) fail(rangeText(r, value));
    }
    if (typeof value === 'string') {
      const n = [...value].length;
      if (typeof r.minLength === 'number' && n < r.minLength)
        fail(
          r.minLength === 1
            ? tr('不能为空', 'Cannot be empty', 'Не может быть пустым')
            : tr('至少 $1 个字符', 'Minimum length: $1', 'Минимальная длина: $1', r.minLength),
        );
      if (typeof r.maxLength === 'number' && n > r.maxLength)
        fail(tr('最多 $1 个字符', 'Maximum length: $1', 'Максимальная длина: $1', r.maxLength));
      if (typeof r.pattern === 'string') {
        try {
          if (!new RegExp(r.pattern, 'u').test(value))
            fail(
              tr(
                '格式不对（要符合 $1）',
                'Invalid format (expected $1)',
                'Неверный формат (ожидается $1)',
                r.pattern,
              ),
            );
        } catch {
          // A pattern this browser cannot compile is left to the kernel.
        }
      }
    }
    if (Array.isArray(value)) {
      if (typeof r.minItems === 'number' && value.length < r.minItems)
        fail(
          r.minItems === 1
            ? tr('至少要有一项', 'At least one item required', 'Нужен хотя бы один элемент')
            : tr('至少要有 $1 项', 'Minimum item count: $1', 'Минимум элементов: $1', r.minItems),
        );
      if (typeof r.maxItems === 'number' && value.length > r.maxItems)
        fail(tr('最多 $1 项', 'Maximum item count: $1', 'Максимум элементов: $1', r.maxItems));
      if (r.items !== undefined)
        value.forEach((v, i) => issues.push(...this.check(r.items as Schema, v, [...path, i], quick)));
    }
    if (isObj(value)) {
      const props = isObj(r.properties) ? r.properties : {};
      for (const k of Array.isArray(r.required) ? (r.required as string[]) : [])
        if (!(k in value))
          fail(
            tr('缺少必填字段 $1', 'Missing required field $1', 'Отсутствует обязательное поле $1', k),
            path,
            false,
            k,
          );
      const n = Object.keys(value).length;
      if (typeof r.minProperties === 'number' && n < r.minProperties)
        fail(tr('至少要有 $1 个字段', 'Minimum field count: $1', 'Минимум полей: $1', r.minProperties));
      if (typeof r.maxProperties === 'number' && n > r.maxProperties)
        fail(tr('最多 $1 个字段', 'Maximum field count: $1', 'Максимум полей: $1', r.maxProperties));
      for (const [k, v] of Object.entries(value)) {
        if (k in props) issues.push(...this.check(props[k] as Schema, v, [...path, k], quick));
        else if (r.additionalProperties === false) {
          // In a branch of oneOf, the branch decides; the message names the field.
          fail(tr('不认识的字段 $1', 'Unknown field $1', 'Неизвестное поле $1', k), [...path, k], true);
        } else if (isObj(r.additionalProperties))
          issues.push(...this.check(r.additionalProperties, v, [...path, k], quick));
      }
    }
    if (quick && issues.length) return issues;
    for (const key of ['oneOf', 'anyOf'] as const) {
      const list = r[key];
      if (!Array.isArray(list)) continue;
      const results = (list as Schema[]).map((b) => this.check(b, value, path, quick));
      const passing = results.filter((x) => !x.length).length;
      if (key === 'oneOf' ? passing === 1 : passing >= 1) continue;
      if (key === 'oneOf' && passing > 1) {
        fail(
          tr(
            '同时符合多种写法，无法确定是哪一种',
            'Matches multiple formats. Cannot determine which to use',
            'Подходит под несколько форматов. Нельзя выбрать однозначно',
          ),
        );
        continue;
      }
      // Report the branch the value meant: the one its discriminator picks, else the closest.
      const meant = (list as Schema[]).findIndex((b) => this.discriminated(b, value));
      // Otherwise the first branch of the value's type (`[]` for "a string or a list").
      const typed = (list as Schema[]).findIndex((b) => typeFits(this.resolve(b), value));
      const best =
        meant >= 0
          ? meant
          : typed >= 0
            ? typed
            : results.reduce((bi, x, i) => (x.length < (results[bi] as Issue[]).length ? i : bi), 0);
      const fallback = results[best] ?? [];
      if (meant < 0 && isObj(value) && this.hasDiscriminator(list as Schema[])) {
        const field = this.discriminatorField(list as Schema[]);
        const allowed = (list as Schema[])
          .map((b) => this.constOf(b, field))
          .filter((v) => v !== undefined)
          .map((v) => JSON.stringify(v));
        fail(
          field in value
            ? tr(
                '$1 只能是 $2 之一',
                'Allowed values for $1: $2',
                'Допустимые значения для $1: $2',
                field,
                allowed.join(tr('、', ', ', ', ')),
              )
            : tr('缺少必填字段 $1', 'Missing required field $1', 'Отсутствует обязательное поле $1', field),
          field in value ? [...path, field] : path,
          false,
          field in value ? undefined : field,
        );
      } else issues.push(...fallback);
    }
    if (r.not !== undefined && this.check(r.not as Schema, value, path, true).length === 0) {
      fail(notText(this.resolve(r.not as Schema)));
    }
    if (r.if !== undefined) {
      const holds = this.check(r.if as Schema, value, path, true).length === 0;
      const next = holds ? r.then : r.else;
      if (next !== undefined) issues.push(...this.check(next as Schema, value, path, quick));
    }
    return issues;
  }

  private discriminatorField(list: Schema[]): string {
    for (const b of list) {
      const r = this.resolve(b);
      if (!isObj(r) || !isObj(r.properties)) continue;
      for (const [k, p] of Object.entries(r.properties)) {
        const rp = this.resolve(p as Schema);
        if (isObj(rp) && 'const' in rp) return k;
      }
    }
    return 'type';
  }

  private hasDiscriminator(list: Schema[]): boolean {
    const field = this.discriminatorField(list);
    return list.every((b) => this.constOf(b, field) !== undefined);
  }

  private constOf(b: Schema, field: string): unknown {
    const r = this.resolve(b);
    const p = isObj(r) && isObj(r.properties) ? this.resolve(r.properties[field] as Schema) : null;
    return isObj(p) && 'const' in p ? p.const : undefined;
  }

  private discriminated(b: Schema, value: unknown): boolean {
    if (!isObj(value)) return false;
    const r = this.resolve(b);
    if (!isObj(r) || !isObj(r.properties)) return false;
    let found = false;
    for (const [k, p] of Object.entries(r.properties)) {
      const rp = this.resolve(p as Schema);
      if (!isObj(rp) || !('const' in rp)) continue;
      if (value[k] !== rp.const) return false;
      found = true;
    }
    return found;
  }
}

function childSchema(s: Obj, seg: string | number): Schema | undefined {
  if (typeof seg === 'number') {
    if (s.items !== undefined && !Array.isArray(s.items)) return s.items as Schema;
    return undefined;
  }
  if (isObj(s.properties) && seg in s.properties) return s.properties[seg] as Schema;
  if (isObj(s.additionalProperties)) return s.additionalProperties;
  return undefined;
}

function typeFits(s: Schema, value: unknown): boolean {
  if (!isObj(s) || s.type === undefined) return true;
  const types = Array.isArray(s.type) ? (s.type as string[]) : [s.type as string];
  return types.some((t) => {
    switch (t) {
      case 'object':
        return isObj(value);
      case 'array':
        return Array.isArray(value);
      case 'string':
        return typeof value === 'string';
      case 'integer':
        return typeof value === 'number' && Number.isInteger(value);
      case 'number':
        return typeof value === 'number';
      case 'boolean':
        return typeof value === 'boolean';
      case 'null':
        return value === null;
      default:
        return true;
    }
  });
}

const TYPE_LABELS: Record<string, string> = {
  object: tr('对象 { … }', 'object { … }', 'объект { … }'),
  array: tr('数组 [ … ]', 'array [ … ]', 'массив [ … ]'),
  string: tr('字符串', 'string', 'строка'),
  integer: tr('整数', 'integer', 'целое число'),
  number: tr('数字', 'number', 'число'),
  boolean: tr('true 或 false', 'true or false', 'true или false'),
  null: 'null',
};

function typeLabel(s: Obj): string {
  const types = Array.isArray(s.type) ? (s.type as string[]) : [s.type as string];
  return types.map((t) => TYPE_LABELS[t] ?? t).join(tr('或', ' or ', ' или '));
}

function rangeText(r: Obj, value: number): string {
  if (typeof r.minimum === 'number' && typeof r.maximum === 'number')
    return tr(
      '要在 $1–$2 之间（现在是 $3）',
      'Must be between $1 and $2 (currently $3)',
      'Нужно значение от $1 до $2 (сейчас $3)',
      r.minimum,
      r.maximum,
      value,
    );
  if (typeof r.minimum === 'number')
    return tr(
      '不能小于 $1（现在是 $2）',
      'Minimum $1 (currently $2)',
      'Минимум $1 (сейчас $2)',
      r.minimum,
      value,
    );
  return tr(
    '不能大于 $1（现在是 $2）',
    'Maximum $1 (currently $2)',
    'Максимум $1 (сейчас $2)',
    String(r.maximum),
    value,
  );
}

function notText(s: Schema): string {
  if (isObj(s) && Array.isArray(s.required))
    return tr(
      '不能有字段 $1',
      'Fields not allowed: $1',
      'Недопустимые поля: $1',
      (s.required as string[]).join(tr('、', ', ', ', ')),
    );
  return tr('这种写法不允许', 'This format is not allowed', 'Недопустимый формат');
}

/** A schema's description, without the Markdown backticks. */
export function describe(s: Schema): string {
  return isObj(s) && typeof s.description === 'string' ? schemaText(s.description) : '';
}

/** Plain text for a description: Markdown code spans unwrapped. */
export function plain(text: string): string {
  return text.replace(/`([^`]*)`/g, '$1');
}

/** Where an issue at `path` points in the document: the value, or its key. */
export function issueText(issue: Issue): string {
  const where = issue.path.length ? issue.path.join('.') : tr('配置', 'Configuration', 'Конфигурация');
  return tr('$1：$2', '$1: $2', '$1: $2', where, issue.message);
}
