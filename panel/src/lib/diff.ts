// Line diff for the configuration preview: common prefix and suffix are trimmed, the
// middle is aligned by longest common subsequence, and the result is cut into hunks.

export type LineKind = 'same' | 'add' | 'del';

export interface DiffLine {
  kind: LineKind;
  text: string;
  /** One-based line numbers in the old and new text; null on the side without the line. */
  old: number | null;
  new: number | null;
}

export interface Hunk {
  lines: DiffLine[];
  /** Unchanged lines skipped before this hunk. */
  skippedBefore: number;
}

export function diffLines(before: string, after: string): DiffLine[] {
  const a = before.split('\n');
  const b = after.split('\n');
  if (a.at(-1) === '' && b.at(-1) === '') {
    a.pop();
    b.pop();
  }
  let start = 0;
  while (start < a.length && start < b.length && a[start] === b[start]) start++;
  let endA = a.length;
  let endB = b.length;
  while (endA > start && endB > start && a[endA - 1] === b[endB - 1]) {
    endA--;
    endB--;
  }
  const midA = a.slice(start, endA);
  const midB = b.slice(start, endB);
  const n = midA.length;
  const m = midB.length;
  // lcs[i][j]: length of the LCS of midA[i..] and midB[j..].
  const lcs: Uint32Array[] = Array.from({ length: n + 1 }, () => new Uint32Array(m + 1));
  for (let i = n - 1; i >= 0; i--) {
    const row = lcs[i] as Uint32Array;
    const below = lcs[i + 1] as Uint32Array;
    for (let j = m - 1; j >= 0; j--) {
      row[j] =
        midA[i] === midB[j]
          ? (below[j + 1] as number) + 1
          : Math.max(below[j] as number, row[j + 1] as number);
    }
  }
  const out: DiffLine[] = [];
  for (let i = 0; i < start; i++) out.push({ kind: 'same', text: a[i] as string, old: i + 1, new: i + 1 });
  let i = 0;
  let j = 0;
  while (i < n || j < m) {
    if (i < n && j < m && midA[i] === midB[j]) {
      out.push({ kind: 'same', text: midA[i] as string, old: start + i + 1, new: start + j + 1 });
      i++;
      j++;
    } else if (j < m && (i >= n || (lcs[i]?.[j + 1] ?? 0) >= (lcs[i + 1]?.[j] ?? 0))) {
      out.push({ kind: 'add', text: midB[j] as string, old: null, new: start + j + 1 });
      j++;
    } else {
      out.push({ kind: 'del', text: midA[i] as string, old: start + i + 1, new: null });
      i++;
    }
  }
  for (let k = 0; k < a.length - endA; k++) {
    out.push({ kind: 'same', text: a[endA + k] as string, old: endA + k + 1, new: endB + k + 1 });
  }
  // Within a changed block show removals before additions, as unified diffs do.
  for (let s = 0; s < out.length;) {
    if (out[s]?.kind === 'same') {
      s++;
      continue;
    }
    let e = s;
    while (e < out.length && out[e]?.kind !== 'same') e++;
    const block = out.slice(s, e);
    out.splice(s, e - s, ...block.filter((l) => l.kind === 'del'), ...block.filter((l) => l.kind === 'add'));
    s = e;
  }
  return out;
}

export function hunks(lines: DiffLine[], context = 3): Hunk[] {
  const changed = lines.map((l, i) => (l.kind === 'same' ? -1 : i)).filter((i) => i >= 0);
  if (changed.length === 0) return [];
  const ranges: [number, number][] = [];
  for (const i of changed) {
    const lo = Math.max(0, i - context);
    const hi = Math.min(lines.length - 1, i + context);
    const last = ranges.at(-1);
    if (last && lo <= last[1] + 1) last[1] = Math.max(last[1], hi);
    else ranges.push([lo, hi]);
  }
  let prevEnd = -1;
  return ranges.map(([lo, hi]) => {
    const h = { lines: lines.slice(lo, hi + 1), skippedBefore: lo - prevEnd - 1 };
    prevEnd = hi;
    return h;
  });
}

export function countChanges(lines: DiffLine[]): { added: number; removed: number } {
  let added = 0;
  let removed = 0;
  for (const l of lines) {
    if (l.kind === 'add') added++;
    else if (l.kind === 'del') removed++;
  }
  return { added, removed };
}
