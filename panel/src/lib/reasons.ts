import { tr } from './locale';
// The words for the kernel's reason codes (`crates/core/src/reason.rs`), from the text
// table (`apps/text.toml`): a code's phrase with its params filled in, as the table's
// header says the client works them out. A code the table does not have, or none at all,
// shows the kernel's English instead.
import { decimal, ago, size, timeOfDay } from './format';
import * as text from './text';

type Obj = Record<string, unknown>;
const isObj = (v: unknown): v is Obj => typeof v === 'object' && v !== null && !Array.isArray(v);

/** A param as text: a string or a number; a list of them joined with `、`. */
function plain(v: unknown): string | undefined {
  if (typeof v === 'string') return v || undefined;
  if (typeof v === 'number' && Number.isFinite(v)) return String(v);
  if (Array.isArray(v)) {
    const items = v.filter((x) => typeof x === 'string' || typeof x === 'number').map(String);
    return items.length ? items.join(tr('、', ', ', ', ')) : undefined;
  }
  return undefined;
}

const int = (p: Obj, key: string): number | undefined => {
  const v = p[key];
  return typeof v === 'number' && Number.isFinite(v) ? Math.trunc(v) : undefined;
};

/** `5 s`, `1.5 s`, `800 ms`. */
export function timeout(ms: number): string {
  if (ms < 1000) return `${ms} ${tr('ms', 'ms', 'мс')}`;
  if (ms % 1000 === 0) return `${ms / 1000} ${tr('s', 's', 'с')}`;
  return `${decimal((ms / 1000).toFixed(1))} ${tr('s', 's', 'с')}`;
}

/** `#4 ads`, `#4`, or the rule's name, or `默认` for the fallback. */
function rule(p: Obj): string {
  const i = int(p, 'rule');
  const name = plain(p.rule_name);
  if (i === undefined) return name ?? tr('默认', 'Default', 'По умолчанию');
  return `#${i + 1}${name ? ` ${name}` : ''}`;
}

/** A word of the table filling `{placeholder}`, or the value itself. */
const word = (prefix: string, v: unknown): string | undefined => {
  const s = plain(v);
  return s === undefined ? undefined : (text.word[`${prefix}.${s}`] ?? s);
};

/** `默认域 → 1.1.1.1`, a row per domain. */
function scopes(v: unknown): string | undefined {
  if (!isObj(v)) return undefined;
  const rows = Object.keys(v)
    .sort()
    .map(
      (domain) =>
        `${domain === '.' ? tr('默认域', 'Default domain', 'Домен по умолчанию') : domain} → ${plain(v[domain]) ?? ''}`,
    );
  return rows.length ? rows.join(tr('，', ', ', ', ')) : undefined;
}

/** The key's variant the params ask for (`dns.rejected/drop`), if the table has it. */
function variant(code: string, p: Obj): string {
  const pick = (v: string, when: boolean) => (when && text.reason[`${code}/${v}`] ? `${code}/${v}` : null);
  return (
    pick('no_route_table', p.route_table_visible === false) ??
    pick('observation', p.observation !== undefined && p.observation !== null) ??
    pick('no_physical_path', p.cause === 'no_physical_path') ??
    pick('drop', p.method === 'drop') ??
    pick('computer', !['ios', 'android', undefined].includes(plain(p.platform))) ??
    pick('unknown', (code === 'flow.relay_failed' ? p.io_kind : p.status) === undefined) ??
    code
  );
}

/** The values a code's placeholders take. */
function args(code: string, p: Obj): Record<string, string | undefined> {
  const out: Record<string, string | undefined> = {};
  for (const [k, v] of Object.entries(p)) out[k] = plain(v);
  const ms = int(p, 'timeout_ms');
  out.timeout = ms === undefined ? undefined : timeout(ms);
  const elapsed = int(p, 'elapsed_ms');
  out.elapsed = elapsed === undefined ? undefined : `${elapsed} ${tr('ms', 'ms', 'мс')}`;
  const seen = int(p, 'last_seen_ms');
  if (seen !== undefined) {
    const d = new Date(seen);
    out.seen = tr(
      '$1月$2日 $3',
      '$3, $1/$2',
      '$3, $2.$1',
      d.getMonth() + 1,
      d.getDate(),
      timeOfDay(seen).slice(0, 5),
    );
    out.ago = ago(seen);
  }
  const limit = int(p, 'limit_bytes');
  out.size_limit = limit === undefined ? undefined : size(limit);
  out.rule = rule(p);
  const n = int(p, 'rule');
  out.rule_number = n === undefined ? undefined : String(n + 1);
  const running = int(p, 'running_handover_version');
  const next = int(p, 'new_handover_version');
  out.versions = running !== undefined && next !== undefined ? `${running} → ${next}` : undefined;
  const line = int(p, 'line');
  const column = int(p, 'column');
  out.at = line === undefined ? undefined : column === undefined ? `${line}` : `${line}:${column}`;
  out.scopes = scopes(p.scopes);
  out.peer = word('peer', p.peer);
  out.side = word('side', p.side);
  out.io_kind = word('io_kind', p.io_kind);
  out.link_path = word('link_path', p.link_path);
  out.action = word('family_action', p.action);
  const stage = code.startsWith('latency.') ? 'latency_stage' : 'probe_stage';
  out.stage = word(stage, p.stage);
  const network = plain(p.network);
  out.network = network?.toUpperCase();
  return out;
}

/** The phrase for `code`; undefined for a code the table does not have, or one it leaves empty. */
export function phrase(code: string, params?: Obj | null): string | undefined {
  const p = params ?? {};
  const key = variant(code, p);
  const words = text.reason[key];
  if (words === undefined) return undefined;
  return text.fill(words, args(code, p)) || undefined;
}

/** The phrase for `code`, or `message` when there is no code or the table does not have it. */
export function reasonText(
  code: string | null | undefined,
  params: Obj | null | undefined,
  message: string,
): string {
  return (code ? phrase(code, params) : undefined) ?? message;
}
