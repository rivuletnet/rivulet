import { describe, expect, it } from 'vitest';
import { countChanges, diffLines, hunks } from './diff';

describe('diffLines', () => {
  it('marks added and removed lines with both line numbers', () => {
    const lines = diffLines('a\nb\nc\n', 'a\nB\nc\nd\n');
    expect(lines.map((l) => `${l.kind}:${l.text}:${l.old ?? '-'}:${l.new ?? '-'}`)).toEqual([
      'same:a:1:1',
      'del:b:2:-',
      'add:B:-:2',
      'same:c:3:3',
      'add:d:-:4',
    ]);
    expect(countChanges(lines)).toEqual({ added: 2, removed: 1 });
  });

  it('returns only unchanged lines for equal texts', () => {
    expect(diffLines('x\ny', 'x\ny').every((l) => l.kind === 'same')).toBe(true);
  });
});

describe('hunks', () => {
  it('keeps context around changes and counts what it skips', () => {
    const before = Array.from({ length: 20 }, (_, i) => `line ${i + 1}`).join('\n');
    const after = before.replace('line 10', 'line ten');
    const h = hunks(diffLines(before, after), 2);
    expect(h).toHaveLength(1);
    expect(h[0]?.skippedBefore).toBe(7);
    expect(h[0]?.lines.map((l) => l.text)).toEqual([
      'line 8',
      'line 9',
      'line 10',
      'line ten',
      'line 11',
      'line 12',
    ]);
  });

  it('merges nearby changes into one hunk', () => {
    const before = 'a\nb\nc\nd\ne\nf';
    const after = 'A\nb\nc\nd\ne\nF';
    expect(hunks(diffLines(before, after), 2)).toHaveLength(1);
    expect(hunks(diffLines(before, after), 1)).toHaveLength(2);
  });
});
