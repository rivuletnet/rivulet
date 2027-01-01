// Which columns the connections' table has room for. Only the window's size and the question
// change them. What a connection moves now stays longest; what the details also tell goes
// first.
import { language } from '../locale';
import type { Order, Show } from './pool';

export type Field =
  | 'state'
  | 'source'
  | 'target'
  | 'protocol'
  | 'rule'
  | 'exit'
  | 'result'
  | 'down'
  | 'up'
  | 'bytes'
  | 'latency'
  | 'elapsed'
  | 'number'
  | 'time';

const FIELDS: readonly Field[] = [
  'state',
  'source',
  'target',
  'protocol',
  'rule',
  'exit',
  'result',
  'down',
  'up',
  'bytes',
  'latency',
  'elapsed',
  'number',
  'time',
];

export interface Column {
  readonly id: Field;
  readonly width: number;
}

export const GAP = 10;
/** Wide enough for the target before anything that only adds to it. */
const TARGET = 128;
const ROOM = 214;

export function columnsFor(
  width: number,
  show: Show,
  order: Order,
  source: boolean,
  precise: boolean,
): Column[] {
  // What failed or was refused moves nothing: its reason takes the place of the rates.
  const over = show === 'failed' || show === 'rejected';
  const sizes = new Map<Field, number>();
  let left = width - 28 + GAP;
  const assign = (field: Field, size: number) => {
    sizes.set(field, size);
    left -= size + GAP;
  };
  const fit = (field: Field, size: number, leaving = 0) => {
    if (!sizes.has(field) && left >= size + GAP + leaving) assign(field, size);
  };
  assign('state', 13);
  assign('target', TARGET);
  if (over) assign('result', 118);
  else {
    assign('down', 72);
    assign('up', 72);
  }
  const latency = language === 'ru' ? 86 : language === 'en' ? 68 : 60;
  if (order === 'bytes') assign('bytes', 66);
  if (order === 'latency') assign('latency', latency);
  fit('exit', 98);
  fit('time', precise ? 84 : 58);
  if (!over) fit('latency', latency);
  // In the order they matter: none shows before those ahead of it.
  const spare = ROOM - TARGET;
  let fits = true;
  for (const [field, size] of [
    ['protocol', language === 'zh' ? 44 : 58],
    ['source', 96],
    ['rule', 82],
    ['bytes', 66],
    ['elapsed', 72],
  ] as const) {
    if (sizes.has(field) || (field === 'source' && !source)) continue;
    fits &&= left >= size + GAP + spare;
    if (fits) assign(field, size);
  }
  if (fits) fit('number', 46, spare);
  for (const field of ['source', 'rule', 'exit'] as const) {
    const size = sizes.get(field);
    if (size === undefined || left <= spare) continue;
    const extra = Math.min(90, Math.round((left - spare) * 0.3));
    sizes.set(field, size + extra);
    left -= extra;
  }
  sizes.set('target', TARGET + left);
  return FIELDS.flatMap((id) => {
    const size = sizes.get(id);
    return size === undefined ? [] : [{ id, width: size }];
  });
}
