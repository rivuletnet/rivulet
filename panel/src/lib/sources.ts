// How node subscriptions and the managed configuration's provider read on the
// configuration page, and the subscription cleaning steps (`process`) as rows to edit. The
// words follow the Apps (`Sources.kt`, `ConfigText.kt`).
import type {
  ConfigImportFormat,
  ManagedFailure,
  ManagedStatus,
  ProcessEffect,
  ProcessStep,
  RuleSetErrorKind,
  SkipReason,
  SortOrder,
  SubscriptionStatus,
  UserInfo,
} from './api/schema.gen';
import { ago, planSize, span } from './format';
import * as text from './text.gen';
import { bare } from './words';

const CATEGORIES: Record<RuleSetErrorKind, string> = {
  timeout: text.word['io_kind.timed out'] ?? 'timeout',
  address: bare('download.address'),
  connect: bare('download.connect'),
  tls: bare('download.tls'),
  http: bare('download.http'),
  status: bare('download.status/unknown'),
  redirect: '重定向',
  too_large: bare('download.too_large'),
  invalid_content: bare('rule_set.invalid_content'),
  read: bare('resource.read'),
  cache: '缓存出错',
};

/** A failure in a few words: its category, else the kernel's text shortened. */
export function shortError(error: string | null | undefined, category?: RuleSetErrorKind | null): string {
  if (category) return CATEGORIES[category] ?? category;
  if (!error) return '原因不明';
  return error.length <= 16 ? error : `${error.slice(0, 16)}…`;
}

const SKIP_REASONS: Record<SkipReason, string> = {
  unsupported_type: bare('subscription.unsupported_type'),
  unsupported_field: bare('subscription.unsupported_option'),
  invalid_field: bare('subscription.invalid_field'),
};

export function skipReason(r: SkipReason): string {
  return SKIP_REASONS[r] ?? r;
}

/** `2026-12-31`, local time. */
function date(ms: number): string {
  const d = new Date(ms);
  const p = (n: number) => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}`;
}

export interface Quota {
  /** Used, 0 to 1. */
  used: number;
  /** `剩余 12.0 GB · 到期 2026-12-31`. */
  text: string;
}

/** The provider's quota header, when it has a total. */
export function quota(u: UserInfo | null | undefined): Quota | null {
  const total = u?.total ?? 0;
  if (!u || total <= 0) return null;
  const usedBytes = (u.upload ?? 0) + (u.download ?? 0);
  let text = `剩余 ${planSize(Math.max(0, total - usedBytes))}`;
  if (u.expire && u.expire > 0) text += ` · 到期 ${date(u.expire * 1000)}`;
  return { used: Math.min(1, usedBytes / total), text };
}

/** What is left and until when, `剩余 150 GB / 200 GB · 2026-12-31 到期`; null when the provider says neither. */
export function plan(u: UserInfo | null | undefined): string | null {
  const total = u?.total ?? 0;
  const parts: string[] = [];
  if (u && total > 0)
    parts.push(
      `剩余 ${planSize(Math.max(0, total - (u.upload ?? 0) - (u.download ?? 0)))} / ${planSize(total)}`,
    );
  if (u?.expire && u.expire > 0) parts.push(`${date(u.expire * 1000)} 到期`);
  return parts.length ? parts.join(' · ') : null;
}

export interface SubscriptionView {
  kind: string;
  /** `42 个节点 · 跳过 3`. */
  nodes: string;
  /** `更新于 3 小时前`, or a failure. */
  status: string;
  tone: 'ok' | 'danger' | 'muted';
  /** `下次 9 小时后`. */
  next: string | null;
  /** `每 12 小时更新`. */
  interval: string | null;
  /** Each reason nodes were skipped: `协议不支持 2`, with an example in the title. */
  skipped: { text: string; example: string }[];
  quota: Quota | null;
  /** What is left and until when, as {@link plan} says it. */
  plan: string | null;
}

/** When a provider last answered, whether it had anything new or not; after a failed check, when its content came. */
export function currentMs(
  checked: number | null | undefined,
  updated: number | null | undefined,
  failed: boolean,
): number | null {
  return (failed ? updated : (checked ?? updated)) ?? null;
}

export function downloadRefused(code: string | undefined): boolean {
  return code === 'download.refused' || code === 'download.not_found';
}

export function cachedDownload(
  code: string | undefined,
  updated: number | null | undefined,
  now: number,
): string | null {
  if (updated == null || !downloadRefused(code)) return null;
  const age = now - updated;
  const time = age >= 86_400_000 ? `${Math.floor(age / 86_400_000)} 天前` : ago(updated, now);
  return text.fill(text.message['download.cached'] ?? '', { time });
}

export function subscriptionView(s: SubscriptionStatus, now: number): SubscriptionView {
  const skippedCount = s.skipped.reduce((a, x) => a + x.count, 0);
  const cached = cachedDownload(s.code, s.updated_ms, now);
  const failed = !!(s.category || s.error || s.code);
  const at = currentMs(s.checked_ms, s.updated_ms, failed);
  const updated = at ? `更新于 ${ago(at, now)}` : bare('rule_set.not_downloaded');
  return {
    kind: s.type === 'local' ? '本地' : '远程',
    nodes: `${s.nodes} 个节点${skippedCount ? ` · 跳过 ${skippedCount}` : ''}`,
    status: cached ?? (failed ? `更新失败：${shortError(s.error, s.category)}` : updated),
    tone: cached ? 'muted' : failed ? 'danger' : at ? 'ok' : 'muted',
    next: s.type === 'remote' && s.next_update_ms ? `下次 ${span(s.next_update_ms - now)}后` : null,
    interval: s.update_interval_ms ? `每 ${span(s.update_interval_ms)}更新` : null,
    skipped: s.skipped.map((x) => ({ text: `${skipReason(x.reason)} ${x.count}`, example: x.example })),
    quota: quota(s.userinfo),
    plan: plan(s.userinfo),
  };
}

const FORMATS: Record<ConfigImportFormat, string> = {
  rivulet: 'Rivulet',
  clash: 'Clash',
  sing_box: 'sing-box',
  surge: 'Surge',
};

export function formatLabel(f: ConfigImportFormat | null | undefined): string | null {
  return f ? (FORMATS[f] ?? f) : null;
}

/** The host of a provider's address, for lines that name it. */
export function host(url: string): string {
  try {
    return new URL(url).host || url;
  } catch {
    return url;
  }
}

/** `更新失败：超时 · 25 分钟后重试`. */
export function managedFailureText(f: ManagedFailure, now: number): string {
  return `更新失败：${shortError(f.error, f.category)} · ${span(Math.max(0, f.next_attempt_ms - now))}后重试`;
}

/** Items of the provider's profile that could not be taken. */
export function managedSkipped(m: ManagedStatus): number {
  const r = m.report;
  if (!r) return 0;
  return new Set([
    ...r.items.filter((i) => i.status === 'skipped').map((i) => i.location),
    ...r.geo_rules.map((g) => g.location),
  ]).size;
}

// --- cleaning steps

export type StepKind = 'include' | 'exclude' | 'rename' | 'dedupe' | 'sort';

export const STEP_KINDS: { kind: StepKind; label: string }[] = [
  { kind: 'include', label: '保留' },
  { kind: 'exclude', label: '去掉' },
  { kind: 'rename', label: '改名' },
  { kind: 'dedupe', label: '去重' },
  { kind: 'sort', label: '排序' },
];

/** One step as the form edits it. */
export interface StepRow {
  kind: StepKind;
  /** The regular expression of `include` and `exclude`. */
  pattern: string;
  /** Replacements of `rename`, in order. */
  renames: { pattern: string; replace: string }[];
  order: SortOrder;
}

export function newStep(kind: StepKind): StepRow {
  return {
    kind,
    pattern: '',
    renames: kind === 'rename' ? [{ pattern: '', replace: '' }] : [],
    order: 'name',
  };
}

export function stepRow(s: ProcessStep): StepRow {
  if ('include' in s) return { ...newStep('include'), pattern: s.include };
  if ('exclude' in s) return { ...newStep('exclude'), pattern: s.exclude };
  if ('rename' in s) return { ...newStep('rename'), renames: s.rename.map((r) => ({ ...r })) };
  if ('dedupe' in s) return newStep('dedupe');
  return { ...newStep('sort'), order: s.sort };
}

export function stepOf(r: StepRow): ProcessStep {
  switch (r.kind) {
    case 'include':
      return { include: r.pattern };
    case 'exclude':
      return { exclude: r.pattern };
    case 'rename':
      return { rename: r.renames.map((x) => ({ pattern: x.pattern, replace: x.replace })) };
    case 'dedupe':
      return { dedupe: true };
    case 'sort':
      return { sort: r.order };
  }
}

/** What keeps a step from being run: `缺正则`, or a pattern JavaScript cannot read either. */
export function stepProblem(r: StepRow): string | null {
  const patterns =
    r.kind === 'include' || r.kind === 'exclude'
      ? [r.pattern]
      : r.kind === 'rename'
        ? r.renames.map((x) => x.pattern)
        : [];
  if (r.kind === 'rename' && patterns.length === 0) return '缺正则';
  for (const p of patterns) if (!p) return '缺正则';
  return null;
}

/** The steps a subscription has in a configuration document. */
export function configuredSteps(config: unknown, name: string): ProcessStep[] {
  const subs = (config as { subscriptions?: unknown })?.subscriptions;
  if (!Array.isArray(subs)) return [];
  const s = subs.find((x) => (x as { name?: unknown })?.name === name) as { process?: unknown } | undefined;
  return Array.isArray(s?.process) ? (s.process as ProcessStep[]) : [];
}

/** A subscription's entry in a configuration document. */
export function subscriptionEntry(config: unknown, name: string): Record<string, unknown> | null {
  const subs = (config as { subscriptions?: unknown })?.subscriptions;
  if (!Array.isArray(subs)) return null;
  const s = subs.find((x) => (x as { name?: unknown })?.name === name);
  return s && typeof s === 'object' ? (s as Record<string, unknown>) : null;
}

/** What a step did, in a few words: `去掉 4`, `改名 12`, `移动 3`. */
export function effectText(e: ProcessEffect): string {
  if ('include' in e) return `去掉 ${e.include}`;
  if ('exclude' in e) return `去掉 ${e.exclude}`;
  if ('dedupe' in e) return `去掉 ${e.dedupe}`;
  if ('rename' in e)
    return `改名 ${e.rename.changed.length}${e.rename.errors ? ` · 跳过 ${e.rename.errors}` : ''}`;
  return `移动 ${e.sort.moved}`;
}

/** The names before and after a rename step. */
export function renamed(e: ProcessEffect | null | undefined): { before: string; after: string }[] {
  return e && 'rename' in e ? e.rename.changed : [];
}

/**
 * Effects line up with steps while the steps are as the kernel last ran them; a step that
 * differs, and every step after it, has no effect to show.
 */
export function alignEffects(
  saved: readonly ProcessStep[],
  draft: readonly ProcessStep[],
  effects: readonly ProcessEffect[],
): (ProcessEffect | null)[] {
  let same = true;
  return draft.map((d, i) => {
    same = same && i < saved.length && JSON.stringify(saved[i]) === JSON.stringify(d);
    return same ? (effects[i] ?? null) : null;
  });
}
