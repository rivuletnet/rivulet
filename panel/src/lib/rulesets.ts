// How a rule set's state reads on the configuration page.
import type { RuleSetStatus } from './api/schema.gen';
import { ago, count, span } from './format';
import { cachedDownload } from './sources';
import { bare } from './words';

export type RuleSetTone = 'ok' | 'danger' | 'muted';

export interface RuleSetView {
  /** Where it comes from: `本地` or `远程`. */
  kind: string;
  entries: string;
  /** The last change or check, and how it went. */
  status: string;
  tone: RuleSetTone;
  /** When it is checked next (remote only). */
  next: string | null;
}

/**
 * What a rule set holds, by kind of value: `12,480 个域名 · 230 个 IP 段`. A sing-box
 * `.srs` keeps everything in one entry, so the entry count alone says little.
 */
export function itemsText(r: RuleSetStatus): string {
  const i = r.items;
  if (!i) return r.entries > 0 || r.type === 'local' ? `${count(r.entries)} 条` : '—';
  const domains = i.domain + i.domain_suffix + i.domain_keyword + i.domain_regex;
  const ips = i.ip_cidr + i.source_ip_cidr;
  const parts = [domains ? `${count(domains)} 个域名` : '', ips ? `${count(ips)} 个 IP 段` : ''].filter(
    Boolean,
  );
  if (parts.length) return parts.join(' · ');
  return r.entries > 0 ? `${count(r.entries)} 条` : r.type === 'local' ? '空' : '—';
}

export function ruleSetView(r: RuleSetStatus, now: number): RuleSetView {
  const entries = itemsText(r);
  if (r.type === 'local') {
    return {
      kind: '本地',
      entries,
      status: r.updated_at_ms ? `文件修改于 ${ago(r.updated_at_ms, now)}` : '本地文件',
      tone: 'muted',
      next: null,
    };
  }
  const next = r.next_update_ms ? `下次检查 ${span(r.next_update_ms - now)}后` : '正在检查';
  if (r.result === 'failed') {
    const cached = cachedDownload(r.code, r.updated_at_ms, now);
    if (cached) return { kind: '远程', entries, status: cached, tone: 'muted', next };
    const since = r.updated_at_ms
      ? `，仍在用 ${ago(r.updated_at_ms, now)}下载的内容`
      : '，现在按空规则集运行';
    return {
      kind: '远程',
      entries,
      status: `更新失败：${r.error ?? '原因不明'}${since}`,
      tone: 'danger',
      next,
    };
  }
  if (r.result === 'not_modified') {
    const checked = r.checked_at_ms ? ` · 检查于 ${ago(r.checked_at_ms, now)}` : '';
    return { kind: '远程', entries, status: `已是最新${checked}`, tone: 'ok', next };
  }
  if (r.result === 'updated') {
    return {
      kind: '远程',
      entries,
      status: `更新于 ${ago(r.updated_at_ms ?? r.checked_at_ms ?? now, now)}`,
      tone: 'ok',
      next,
    };
  }
  return {
    kind: '远程',
    entries,
    status: r.updated_at_ms ? `内容下载于 ${ago(r.updated_at_ms, now)}` : bare('rule_set.not_downloaded'),
    tone: 'muted',
    next,
  };
}
