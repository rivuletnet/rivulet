import { tr } from './locale.ts';
// A JSONC parser that keeps positions: the configuration editor needs to know what is under
// the cursor, where an error is, and how to change one value without touching the comments
// and formatting around it. It recovers from errors, so a half-typed document still has a
// tree to complete against.

export type Path = (string | number)[];

interface Base {
  from: number;
  to: number;
}
export interface ObjectNode extends Base {
  kind: 'object';
  props: Prop[];
  /** Whether the closing brace was found. */
  closed: boolean;
}
export interface ArrayNode extends Base {
  kind: 'array';
  items: ValueNode[];
  closed: boolean;
}
export interface ScalarNode extends Base {
  kind: 'string' | 'number' | 'boolean' | 'null';
  value: string | number | boolean | null;
}
export type ValueNode = ObjectNode | ArrayNode | ScalarNode;

export interface Prop {
  key: string;
  keyFrom: number;
  keyTo: number;
  /** The colon's position, if there is one. */
  colon: number | null;
  value: ValueNode | null;
}

export interface ParseError {
  from: number;
  to: number;
  message: string;
}

export interface Parsed {
  root: ValueNode | null;
  errors: ParseError[];
}

type Json = null | boolean | number | string | Json[] | { [key: string]: Json };

class Parser {
  pos = 0;
  errors: ParseError[] = [];
  readonly text: string;
  constructor(text: string) {
    this.text = text;
  }

  error(from: number, to: number, message: string): void {
    // One error per place is enough: recovery tends to report the same spot again.
    if (this.errors.some((e) => e.from === from)) return;
    this.errors.push({ from, to: Math.max(to, from), message });
  }

  /** Skips whitespace and comments. */
  skip(): void {
    const t = this.text;
    for (;;) {
      const c = t.charCodeAt(this.pos);
      if (c === 32 || c === 9 || c === 10 || c === 13 || c === 0xfeff) this.pos++;
      else if (c === 47 && t[this.pos + 1] === '/') {
        const end = t.indexOf('\n', this.pos);
        this.pos = end < 0 ? t.length : end;
      } else if (c === 47 && t[this.pos + 1] === '*') {
        const end = t.indexOf('*/', this.pos + 2);
        if (end < 0) {
          this.error(
            this.pos,
            t.length,
            tr(
              '注释没有结束（缺少 */）',
              'Unterminated comment (missing */)',
              'Незакрытый комментарий (нет */)',
            ),
          );
          this.pos = t.length;
        } else this.pos = end + 2;
      } else return;
    }
  }

  value(): ValueNode | null {
    this.skip();
    const t = this.text;
    const from = this.pos;
    const c = t[from];
    if (c === '{') return this.object();
    if (c === '[') return this.array();
    if (c === '"') {
      const s = this.string();
      return { kind: 'string', from, to: this.pos, value: s };
    }
    const m = /^-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?/.exec(t.slice(from, from + 64));
    if (m && m[0]) {
      this.pos += m[0].length;
      return { kind: 'number', from, to: this.pos, value: Number(m[0]) };
    }
    for (const [word, value] of [
      ['true', true],
      ['false', false],
      ['null', null],
    ] as const) {
      if (t.startsWith(word, from)) {
        this.pos += word.length;
        return { kind: value === null ? 'null' : 'boolean', from, to: this.pos, value };
      }
    }
    if (from >= t.length) {
      this.error(from, from, tr('这里缺少一个值', 'Missing value', 'Пропущено значение'));
      return null;
    }
    // Something else: take the word, so the error covers it.
    const word = /^[^\s,:{}[\]"]+/.exec(t.slice(from))?.[0] ?? c ?? '';
    this.error(
      from,
      from + Math.max(1, word.length),
      tr('不认识的值：$1', 'Unknown value: $1', 'Неизвестное значение: $1', word),
    );
    if (word.length) this.pos += word.length;
    return null;
  }

  string(): string {
    const t = this.text;
    const start = this.pos;
    this.pos++;
    let out = '';
    for (;;) {
      const c = t[this.pos];
      if (c === undefined || c === '\n') {
        this.error(
          start,
          this.pos,
          tr('字符串没有结束（缺少 "）', 'Unterminated string (missing ")', 'Незакрытая строка (нет ")'),
        );
        return out;
      }
      if (c === '"') {
        this.pos++;
        return out;
      }
      if (c === '\\') {
        const e = t[this.pos + 1];
        const map: Record<string, string> = { n: '\n', t: '\t', r: '\r', b: '\b', f: '\f', '/': '/' };
        if (e === 'u') {
          const hex = t.slice(this.pos + 2, this.pos + 6);
          if (/^[0-9a-fA-F]{4}$/.test(hex)) out += String.fromCharCode(parseInt(hex, 16));
          else
            this.error(
              this.pos,
              this.pos + 2,
              tr(
                '\\u 后面要有 4 位十六进制数',
                'Expected 4 hexadecimal digits after \\u',
                'После \\u нужны 4 шестнадцатеричные цифры',
              ),
            );
          this.pos += 6;
          continue;
        }
        if (e === '"' || e === '\\') out += e;
        else if (e && map[e]) out += map[e];
        else
          this.error(
            this.pos,
            this.pos + 2,
            tr(
              '不认识的转义：\\$1',
              'Unknown escape: \\$1',
              'Неизвестная escape-последовательность: \\$1',
              e ?? '',
            ),
          );
        this.pos += 2;
        continue;
      }
      out += c;
      this.pos++;
    }
  }

  object(): ObjectNode {
    const t = this.text;
    const node: ObjectNode = { kind: 'object', from: this.pos, to: this.pos, props: [], closed: false };
    this.pos++;
    let expectComma = false;
    for (;;) {
      this.skip();
      const c = t[this.pos];
      if (c === '}') {
        this.pos++;
        node.closed = true;
        break;
      }
      if (c === undefined) {
        this.error(
          node.from,
          node.from + 1,
          tr('对象没有结束（缺少 }）', 'Unterminated object (missing })', 'Незакрытый объект (нет })'),
        );
        break;
      }
      if (c === ',') {
        if (!expectComma)
          this.error(this.pos, this.pos + 1, tr('多余的逗号', 'Extra comma', 'Лишняя запятая'));
        this.pos++;
        expectComma = false;
        continue;
      }
      if (c === ']') {
        this.error(this.pos, this.pos + 1, tr('这里应该是 }', 'Expected }', 'Ожидается }'));
        break;
      }
      if (expectComma)
        this.error(
          this.pos,
          this.pos + 1,
          tr('前面缺少逗号', 'Missing comma before this field', 'Пропущена запятая перед полем'),
        );
      if (c !== '"') {
        const word = /^[^\s,:{}[\]"]+/.exec(t.slice(this.pos))?.[0] ?? c;
        this.error(
          this.pos,
          this.pos + word.length,
          tr(
            '字段名要用双引号括起来',
            'Enclose field names in double quotes',
            'Заключите имена полей в двойные кавычки',
          ),
        );
        this.pos += word.length;
        expectComma = false;
        continue;
      }
      const keyFrom = this.pos;
      const key = this.string();
      const prop: Prop = { key, keyFrom, keyTo: this.pos, colon: null, value: null };
      node.props.push(prop);
      this.skip();
      if (t[this.pos] === ':') {
        prop.colon = this.pos;
        this.pos++;
        this.skip();
        const next = t[this.pos];
        if (next === ',' || next === '}' || next === undefined)
          this.error(this.pos, this.pos, tr('这里缺少一个值', 'Missing value', 'Пропущено значение'));
        else prop.value = this.value();
      } else
        this.error(
          prop.keyTo,
          prop.keyTo,
          tr('字段名后面缺少冒号', 'Missing colon after field name', 'Нет двоеточия после имени поля'),
        );
      expectComma = true;
    }
    node.to = this.pos;
    return node;
  }

  array(): ArrayNode {
    const t = this.text;
    const node: ArrayNode = { kind: 'array', from: this.pos, to: this.pos, items: [], closed: false };
    this.pos++;
    let expectComma = false;
    for (;;) {
      this.skip();
      const c = t[this.pos];
      if (c === ']') {
        this.pos++;
        node.closed = true;
        break;
      }
      if (c === undefined) {
        this.error(
          node.from,
          node.from + 1,
          tr('数组没有结束（缺少 ]）', 'Unterminated array (missing ])', 'Незакрытый массив (нет ])'),
        );
        break;
      }
      if (c === ',') {
        if (!expectComma)
          this.error(this.pos, this.pos + 1, tr('多余的逗号', 'Extra comma', 'Лишняя запятая'));
        this.pos++;
        expectComma = false;
        continue;
      }
      if (c === '}') {
        this.error(this.pos, this.pos + 1, tr('这里应该是 ]', 'Expected ]', 'Ожидается ]'));
        break;
      }
      if (expectComma)
        this.error(
          this.pos,
          this.pos + 1,
          tr('前面缺少逗号', 'Missing comma before this field', 'Пропущена запятая перед полем'),
        );
      const before = this.pos;
      const v = this.value();
      if (v) node.items.push(v);
      if (this.pos === before) this.pos++;
      expectComma = true;
    }
    node.to = this.pos;
    return node;
  }
}

export function parse(text: string): Parsed {
  const p = new Parser(text);
  const root = p.value();
  p.skip();
  if (p.pos < text.length)
    p.error(
      p.pos,
      text.length,
      tr(
        '文档结束之后还有内容',
        'Trailing content after the document',
        'Лишние данные после конца документа',
      ),
    );
  return { root, errors: p.errors.sort((a, b) => a.from - b.from) };
}

/** The plain value of a node; properties without a value are left out. */
export function toValue(node: ValueNode | null): Json | undefined {
  if (!node) return undefined;
  if (node.kind === 'object') {
    const out: Record<string, Json> = {};
    for (const p of node.props) {
      const v = toValue(p.value);
      if (v !== undefined) out[p.key] = v;
    }
    return out;
  }
  if (node.kind === 'array') return node.items.map((i) => toValue(i)).filter((v) => v !== undefined);
  return node.value as Json;
}

/** The node at `path`, following the last property of a repeated key like JSON.parse. */
export function nodeAt(root: ValueNode | null, path: Path): ValueNode | null {
  let node = root;
  for (const seg of path) {
    if (!node) return null;
    if (node.kind === 'object' && typeof seg === 'string') {
      node = node.props.findLast((p) => p.key === seg)?.value ?? null;
    } else if (node.kind === 'array' && typeof seg === 'number') node = node.items[seg] ?? null;
    else return null;
  }
  return node;
}

export interface Location {
  /** `key`: typing a property name; `value`: typing a value. */
  where: 'key' | 'value';
  /** For `key`, the object's path; for `value`, the value's path. */
  path: Path;
  /** The object, for `key`. */
  object?: ObjectNode;
  /** The node under the cursor, for `value`, if there is one. */
  node?: ValueNode | null;
  /** The text range a completion replaces. */
  from: number;
  to: number;
}

/** What is at `offset`: a property name being typed, or a value. */
export function locate(root: ValueNode | null, offset: number): Location | null {
  if (!root || offset < root.from || offset > root.to) {
    return root ? null : { where: 'value', path: [], node: null, from: offset, to: offset };
  }
  const visit = (node: ValueNode, path: Path): Location | null => {
    const inside = offset > node.from && (offset < node.to || (!closedOf(node) && offset <= node.to));
    if (node.kind === 'object' && inside) {
      for (const p of node.props) {
        if (offset >= p.keyFrom && offset <= p.keyTo && (p.colon === null || offset <= p.keyTo)) {
          if (offset === p.keyTo && p.colon !== null) continue;
          return { where: 'key', path, object: node, from: p.keyFrom, to: p.keyTo };
        }
        const v = p.value;
        if (v && offset >= v.from && offset <= v.to) {
          const inner = v.kind === 'object' || v.kind === 'array' ? visit(v, [...path, p.key]) : null;
          return inner ?? { where: 'value', path: [...path, p.key], node: v, from: v.from, to: v.to };
        }
        // After the colon, before any value.
        if (!v && p.colon !== null && offset > p.colon) {
          const next = node.props[node.props.indexOf(p) + 1];
          if (!next || offset < next.keyFrom)
            return { where: 'value', path: [...path, p.key], node: null, from: offset, to: offset };
        }
      }
      return { where: 'key', path, object: node, from: offset, to: offset };
    }
    if (node.kind === 'array' && inside) {
      for (let i = 0; i < node.items.length; i++) {
        const v = node.items[i] as ValueNode;
        if (offset >= v.from && offset <= v.to) {
          const inner = v.kind === 'object' || v.kind === 'array' ? visit(v, [...path, i]) : null;
          return inner ?? { where: 'value', path: [...path, i], node: v, from: v.from, to: v.to };
        }
      }
      const index = node.items.filter((v) => v.to <= offset).length;
      return { where: 'value', path: [...path, index], node: null, from: offset, to: offset };
    }
    return null;
  };
  return visit(root, []) ?? { where: 'value', path: [], node: root, from: root.from, to: root.to };
}

function closedOf(node: ValueNode): boolean {
  return node.kind === 'object' || node.kind === 'array' ? node.closed : true;
}

/** 1-based line and column of an offset. */
export function lineCol(text: string, offset: number): { line: number; column: number } {
  let line = 1;
  let start = 0;
  for (let i = 0; i < offset && i < text.length; i++) {
    if (text.charCodeAt(i) === 10) {
      line++;
      start = i + 1;
    }
  }
  return { line, column: offset - start + 1 };
}

/** The offset of a 1-based line and column, clamped to the text. */
export function offsetOf(text: string, line: number, column: number): number {
  let offset = 0;
  for (let l = 1; l < line; l++) {
    const next = text.indexOf('\n', offset);
    if (next < 0) return text.length;
    offset = next + 1;
  }
  const end = text.indexOf('\n', offset);
  return Math.min(offset + Math.max(0, column - 1), end < 0 ? text.length : end);
}

// --- writing values back into the text

/** The leading whitespace of the line holding `offset`. */
function indentAt(text: string, offset: number): string {
  const start = text.lastIndexOf('\n', offset - 1) + 1;
  return /^[ \t]*/.exec(text.slice(start))?.[0] ?? '';
}

/** The document's indentation unit, guessed from its first indented line. */
export function indentUnit(text: string): string {
  const m = /\n([ \t]+)\S/.exec(text);
  if (!m?.[1]) return '  ';
  return m[1].startsWith('\t') ? '\t' : ' '.repeat(Math.min(m[1].length, 4));
}

/**
 * `value` as JSON text for a place indented by `indent`: short values on one line
 * (`{ "type": "direct", "tag": "direct" }`), longer ones spread over lines.
 */
export function format(value: unknown, indent: string, unit: string): string {
  const flat = flatText(value);
  if (flat !== null && indent.length + flat.length <= 96) return flat;
  if (Array.isArray(value)) {
    if (!value.length) return '[]';
    const inner = indent + unit;
    return `[\n${value.map((v) => inner + format(v, inner, unit)).join(',\n')}\n${indent}]`;
  }
  if (value && typeof value === 'object') {
    const entries = Object.entries(value);
    if (!entries.length) return '{}';
    const inner = indent + unit;
    const lines = entries.map(([k, v]) => `${inner}${JSON.stringify(k)}: ${format(v, inner, unit)}`);
    return `{\n${lines.join(',\n')}\n${indent}}`;
  }
  return JSON.stringify(value) ?? 'null';
}

/** One-line text for scalars, arrays of scalars and small flat objects; null otherwise. */
function flatText(value: unknown): string | null {
  if (value === null || typeof value !== 'object') return JSON.stringify(value) ?? 'null';
  if (Array.isArray(value)) {
    if (value.some((v) => v !== null && typeof v === 'object')) return null;
    return `[${value.map((v) => JSON.stringify(v)).join(', ')}]`;
  }
  const entries = Object.entries(value);
  if (!entries.length) return '{}';
  if (entries.length > 4 || entries.some(([, v]) => v !== null && typeof v === 'object' && !Array.isArray(v)))
    return null;
  const parts = entries.map(([k, v]) => {
    const f = flatText(v);
    return f === null ? null : `${JSON.stringify(k)}: ${f}`;
  });
  if (parts.some((p) => p === null)) return null;
  return `{ ${parts.join(', ')} }`;
}

export interface Edit {
  from: number;
  to: number;
  insert: string;
}

export function applyEdits(text: string, edits: Edit[]): string {
  let out = text;
  for (const e of [...edits].sort((a, b) => b.from - a.from))
    out = out.slice(0, e.from) + e.insert + out.slice(e.to);
  return out;
}

/**
 * The edit that sets the value at `path`: the node itself is replaced when it exists, a
 * missing property is added at the end of its object, an index one past the end is
 * appended. Everything else in the text stays as it was. Null when the parent is missing.
 */
export function setEdit(text: string, root: ValueNode | null, path: Path, value: unknown): Edit | null {
  const unit = indentUnit(text);
  const existing = nodeAt(root, path);
  if (existing) {
    return {
      from: existing.from,
      to: existing.to,
      insert: format(value, indentAt(text, existing.from), unit),
    };
  }
  if (!path.length) return { from: 0, to: text.length, insert: format(value, '', unit) + '\n' };
  const parent = nodeAt(root, path.slice(0, -1));
  const last = path.at(-1) as string | number;
  if (parent?.kind === 'object' && typeof last === 'string') {
    return insertInto(
      text,
      parent,
      parent.props.at(-1)?.value ?? null,
      `${JSON.stringify(last)}: `,
      value,
      unit,
    );
  }
  if (parent?.kind === 'array' && typeof last === 'number' && last === parent.items.length) {
    return insertInto(text, parent, parent.items.at(-1) ?? null, '', value, unit);
  }
  return null;
}

/** Appends a member after `last` (or into an empty container), matching the layout. */
function insertInto(
  text: string,
  parent: ObjectNode | ArrayNode,
  last: ValueNode | null,
  prefix: string,
  value: unknown,
  unit: string,
): Edit {
  const close = parent.closed ? parent.to - 1 : parent.to;
  const parentIndent = indentAt(text, parent.from);
  const multiline = text.slice(parent.from, close).includes('\n');
  if (!last) {
    if (!multiline && parent.kind === 'array') {
      return { from: parent.from + 1, to: close, insert: format(value, parentIndent, unit) };
    }
    const inner = parentIndent + unit;
    return {
      from: parent.from + 1,
      to: close,
      insert: `\n${inner}${prefix}${format(value, inner, unit)}\n${parentIndent}`,
    };
  }
  if (!multiline) {
    return { from: last.to, to: last.to, insert: `, ${prefix}${format(value, parentIndent, unit)}` };
  }
  const inner = indentAt(text, last.from);
  // After the last member, keeping any comment that follows it on its line.
  return { from: last.to, to: last.to, insert: `,\n${inner}${prefix}${format(value, inner, unit)}` };
}

/** The edit that removes the property or item at `path` with its comma; null if missing. */
export function removeEdit(text: string, root: ValueNode | null, path: Path): Edit | null {
  const parent = nodeAt(root, path.slice(0, -1));
  const last = path.at(-1);
  let spans: { from: number; to: number }[] = [];
  let index = -1;
  if (parent?.kind === 'object' && typeof last === 'string') {
    spans = parent.props.map((p) => ({ from: p.keyFrom, to: p.value?.to ?? p.keyTo }));
    index = parent.props.findLastIndex((p) => p.key === last);
  } else if (parent?.kind === 'array' && typeof last === 'number') {
    spans = parent.items.map((v) => ({ from: v.from, to: v.to }));
    index = last < spans.length ? last : -1;
  }
  const span = spans[index];
  if (!span) return null;
  const next = spans[index + 1];
  const prev = spans[index - 1];
  // Remove from the start of this line (when nothing else is on it) to the next member,
  // or back to the previous member's end when it is the last.
  if (next) {
    const lineStart = text.lastIndexOf('\n', span.from - 1) + 1;
    const from =
      /^[ \t]*$/.test(text.slice(lineStart, span.from)) && text.slice(span.to, next.from).includes('\n')
        ? lineStart
        : span.from;
    const to = from === lineStart ? text.lastIndexOf('\n', next.from - 1) + 1 : next.from;
    return { from, to, insert: '' };
  }
  if (prev) return { from: prev.to, to: span.to, insert: '' };
  const close = (parent as ObjectNode | ArrayNode).closed
    ? (parent as ValueNode).to - 1
    : (parent as ValueNode).to;
  return { from: (parent as ValueNode).from + 1, to: close, insert: '' };
}

/** `text` with the value at `path` set, or the text unchanged when the parent is missing. */
export function setIn(text: string, path: Path, value: unknown): string {
  const edit = setEdit(text, parse(text).root, path, value);
  return edit ? applyEdits(text, [edit]) : text;
}

export function removeIn(text: string, path: Path): string {
  const edit = removeEdit(text, parse(text).root, path);
  return edit ? applyEdits(text, [edit]) : text;
}
