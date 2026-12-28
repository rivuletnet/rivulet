// An app whose QUIC was refused for it to go on over TCP tries again, for the same name and
// for others, and none of the tries is a connection to anyone but the kernel. One that cannot
// get through tries again as well. The tries of one app for one name are one connection to
// the reader, listed where the first one was. The cases every client keeps to are in
// `apps/cases/fallbacks.json`.
import { splitHostPort } from '../format';
import type { Row } from './rows';

interface Marks {
  readonly app: string | null;
  readonly exit: string | null;
  readonly network: string | null;
}

interface Run {
  readonly rows: Row[];
  marks: Marks;
}

const marksOf = (row: Row): Marks => ({
  app: row.source.key === 'system/unknown' ? null : row.source.key,
  exit: row.flow.route.outbound || null,
  network: row.flow.network_id || null,
});

/** What the kernel does not say of one, or not yet, does not tell it from the others. */
const same = (a: string | null, b: string | null): boolean => a === null || b === null || a === b;

const alike = (a: Marks, b: Marks): boolean =>
  same(a.app, b.app) && same(a.exit, b.exit) && same(a.network, b.network);

const said = (m: Marks): number => [m.app, m.exit, m.network].filter((v) => v !== null).length;

/** The first that says the most, from the first try to the last. */
function rowOf({ rows }: Run): Row {
  const first = rows[0] as Row;
  if (rows.length === 1) return first;
  const best = rows.reduce((a, b) => (said(marksOf(b)) > said(marksOf(a)) ? b : a));
  return {
    ...best,
    // The one it was, however many more come.
    key: first.key,
    started: first.started,
    ended: Math.max(...rows.map((r) => r.ended ?? r.started)),
    tries: rows.map((r) => ({ id: r.id, at: r.started, port: splitHostPort(r.flow.source).port ?? '' })),
  };
}

/** What tells the tries of one kind from those of another; null for one that is no such try. */
function repeated(row: Row): string | null {
  if (row.fellBack) return '';
  const { end, timing } = row.flow;
  return row.status === 'failed' ? `${end?.code ?? ''}/${timing?.failed_stage ?? ''}` : null;
}

/** The rows with the tries of one app for one name that came to the same in one row. */
export function joined(all: readonly Row[]): readonly Row[] {
  const tries = all.filter((r) => repeated(r) !== null);
  if (tries.length < 2) return all;
  const runs = new Map<string, Run>();
  const byName = new Map<string, Run[]>();
  for (const row of tries.sort((a, b) => a.started - b.started || a.id - b.id)) {
    const name = `${row.to.key}\0${row.port ?? ''}\0${repeated(row)}`;
    const known = byName.get(name) ?? [];
    byName.set(name, known);
    const marks = marksOf(row);
    // The latest one it can be of.
    const run = known.findLast((r) => alike(r.marks, marks));
    if (run) {
      run.rows.push(row);
      run.marks = {
        app: run.marks.app ?? marks.app,
        exit: run.marks.exit ?? marks.exit,
        network: run.marks.network ?? marks.network,
      };
    } else {
      const fresh: Run = { rows: [row], marks };
      known.push(fresh);
      runs.set(row.key, fresh);
    }
  }
  return all.flatMap((r) => {
    if (repeated(r) === null) return [r];
    const run = runs.get(r.key);
    return run ? [rowOf(run)] : [];
  });
}
