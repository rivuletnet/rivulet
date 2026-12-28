// Checking an edited configuration text: syntax and the schema here, at once; the
// kernel's full check (`config.plan`) after a pause. Problems carry text offsets, so the
// editor can mark them and the "应用之前" pane can say which line.
import type { ConfigDiagnostic } from './api/schema.gen';
import { lineCol, nodeAt, offsetOf, parse, toValue, type ValueNode } from './jsonc';
import { reasonText } from './reasons';
import type { SchemaIndex } from './schema';

export interface Problem {
  from: number;
  to: number;
  line: number;
  message: string;
  /** Where it was found: here, or by the kernel. */
  source: 'local' | 'kernel';
}

export interface LocalCheck {
  root: ValueNode | null;
  /** The parsed document, when the syntax is right. */
  value: unknown;
  problems: Problem[];
}

export function checkLocally(text: string, schema: SchemaIndex | null): LocalCheck {
  const { root, errors } = parse(text);
  const problems: Problem[] = errors.map((e) => ({
    from: e.from,
    to: Math.max(e.to, e.from + 1),
    line: lineCol(text, e.from).line,
    message: e.message,
    source: 'local',
  }));
  const value = errors.length ? undefined : toValue(root);
  // The schema is checked on what parsed, too: a typo in one place hides nothing elsewhere.
  if (root && schema) {
    for (const issue of schema.validate(toValue(root))) {
      const node = nodeAt(root, issue.path);
      const parent = nodeAt(root, issue.path.slice(0, -1));
      const key = issue.path.at(-1);
      // An unknown field is marked on its name; everything else on its value.
      const prop =
        issue.key && parent?.kind === 'object' ? parent.props.findLast((p) => p.key === key) : undefined;
      const from = prop ? prop.keyFrom : (node?.from ?? 0);
      const to = prop ? prop.keyTo : (node?.to ?? from + 1);
      // Where the syntax is broken, the syntax error says it already.
      if (errors.some((e) => e.from >= from && e.from <= to)) continue;
      // `server_port 要在…`; an issue about a whole object names no field.
      const last = issue.path.at(-1);
      const field = typeof last === 'string' ? last : '';
      problems.push({
        from,
        to,
        line: lineCol(text, from).line,
        message: field && !issue.message.includes(field) ? `${field} ${issue.message}` : issue.message,
        source: 'local',
      });
    }
  }
  return { root, value, problems: dedupe(problems) };
}

/**
 * The kernel's diagnostics, placed by their line and column, or their path when they have
 * one. With `byPath`, the line and column refer to another text (the file the kernel
 * edited from a patch), so only the path places them.
 */
export function kernelProblems(text: string, list: ConfigDiagnostic[], byPath = false): Problem[] {
  const { root } = parse(text);
  return list.map((d) => {
    const path = d.path
      ? d.path
          .split('/')
          .slice(1)
          .map((s) => s.replace(/~1/g, '/').replace(/~0/g, '~'))
          .map((s) => (/^\d+$/.test(s) ? Number(s) : s))
      : null;
    const node = path ? nodeAt(root, path) : null;
    const from =
      node && (byPath || (d.line <= 1 && d.column <= 1))
        ? node.from
        : byPath
          ? 0
          : offsetOf(text, d.line, d.column);
    const to = node && node.from === from ? node.to : from + 1;
    return { from, to, line: lineCol(text, from).line, message: said(d), source: 'kernel' as const };
  });
}

/** What a diagnostic says, without the line and the place, which stand beside it. */
export function said(d: ConfigDiagnostic): string {
  const {
    line: _line,
    column: _column,
    path: _path,
    ...params
  } = (d.params ?? {}) as Record<string, unknown>;
  return reasonText(d.code, params, d.message);
}

function dedupe(list: Problem[]): Problem[] {
  const seen = new Set<string>();
  return list
    .sort((a, b) => a.from - b.from)
    .filter((p) => {
      const k = `${p.from}:${p.message}`;
      if (seen.has(k)) return false;
      seen.add(k);
      return true;
    });
}
