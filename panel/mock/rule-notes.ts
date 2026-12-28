// The sample file uses // lines between rules and inside their braces.
// Production gets both arrays from config.get, including overlay positions.
import type { RuleBlock, RuleComment } from '../src/lib/api/schema.gen.ts';
import { nodeAt, parse, toValue } from '../src/lib/jsonc.ts';

const lines = (s: string) => [...s.matchAll(/^\s*\/\/ ?(.*)$/gm)].map((m) => m[1]).join('\n');
const note = (s: string) =>
  s
    ? s
        .split('\n')
        .map((l) => '    // ' + l + '\n')
        .join('')
    : '';

function layout(text: string) {
  const array = nodeAt(parse(text).root, ['rules']);
  if (array?.kind !== 'array') return [];
  return array.items.map((item, i) => {
    const start = array.items[i - 1]?.to ?? array.from + 1;
    const gap = text.slice(start, item.from);
    const space = gap.indexOf('\n\n');
    const inside = text.slice(item.from, item.to);
    const above = lines(gap.slice(space < 0 ? 0 : space));
    const below = space < 0 ? '' : lines(gap.slice(0, space));
    return { item, start, above, below, spaced: space >= 0, beside: lines(inside), end: array.to - 1 };
  });
}

export function ruleNotes(text: string, rules: unknown[]) {
  const file = layout(text);
  const rule_blocks: RuleBlock[] = [];
  const rule_comments: RuleComment[] = [];
  let index = 0;
  for (const [i, r] of file.entries()) {
    const found = rules.findIndex(
      (value, j) => j >= index && JSON.stringify(value) === JSON.stringify(toValue(r.item)),
    );
    if (found < 0) continue;
    index = found + 1;
    if (!i || r.spaced || r.above)
      rule_blocks.push({ first: found, above: r.above || null, spaced: r.spaced });
    const block = rule_blocks.at(-1);
    const below = file[i + 1]?.below ?? lines(text.slice(r.item.to, r.end));
    if (block && below) block.below = below;
    if (r.beside) rule_comments.push({ index: found, text: r.beside, beside: r.beside });
  }
  return { rule_blocks, rule_comments };
}

export function editGroup(text: string, first: number, above?: string, below?: string) {
  const rows = layout(text);
  const r = rows[first];
  if (!r) return text;
  if (above !== undefined) {
    const prefix = text.slice(0, r.start) + (first ? ',\n' + note(r.below) + '\n' : '\n');
    return prefix + note(above) + '    ' + text.slice(r.item.from);
  }
  const next = rows.slice(first + 1).find((row) => row.spaced || row.above);
  const start = next?.start ?? rows.at(-1)?.item.to;
  if (start === undefined) return text;
  return (
    text.slice(0, start) +
    (next ? ',' : '') +
    '\n' +
    note(below ?? '') +
    (next ? '\n' + note(next.above) + '    ' + text.slice(next.item.from) : '  ' + text.slice(r.end))
  );
}

export function editComment(text: string, index: number, comment?: string) {
  const row = layout(text)[index];
  if (!row || !comment) return text;
  const at = row.item.from + 1;
  return (
    text.slice(0, at) +
    '\n' +
    note(comment).trimEnd().replace(/^ {4}/gm, '      ') +
    '\n      ' +
    text.slice(at).trimStart()
  );
}
export function commentAt(text: string, index: number) {
  return layout(text)[index]?.beside;
}
