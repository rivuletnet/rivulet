import { plural, tr } from './locale';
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
  if (!i) return r.entries > 0 || r.type === 'local' ? tr('$1 条', '$1', '$1', count(r.entries)) : '—';
  const domains = i.domain + i.domain_suffix + i.domain_keyword + i.domain_regex;
  const ips = i.ip_cidr + i.source_ip_cidr;
  const parts = [
    domains ? plural(domains, '个域名', ['domain', 'domains'], ['домен', 'домена', 'доменов']) : '',
    ips
      ? plural(ips, '个 IP 段', ['IP range', 'IP ranges'], ['диапазон IP', 'диапазона IP', 'диапазонов IP'])
      : '',
  ].filter(Boolean);
  if (parts.length) return parts.join(' · ');
  return r.entries > 0
    ? tr('$1 条', '$1', '$1', count(r.entries))
    : r.type === 'local'
      ? tr('空', 'Empty', 'Пусто')
      : '—';
}

export function ruleSetView(r: RuleSetStatus, now: number): RuleSetView {
  const entries = itemsText(r);
  if (r.type === 'local') {
    return {
      kind: tr('本地', 'Local', 'Локальный'),
      entries,
      status: r.updated_at_ms
        ? tr('文件修改于 $1', 'File modified $1', 'Файл изменён $1', ago(r.updated_at_ms, now))
        : tr('本地文件', 'Local file', 'Локальный файл'),
      tone: 'muted',
      next: null,
    };
  }
  const next = r.next_update_ms
    ? tr('下次检查 $1后', 'Next check in $1', 'Проверка через $1', span(r.next_update_ms - now))
    : tr('正在检查', 'Checking', 'Проверка');
  if (r.result === 'failed') {
    const cached = cachedDownload(r.code, r.updated_at_ms, now);
    if (cached)
      return { kind: tr('远程', 'Remote', 'Удалённый'), entries, status: cached, tone: 'muted', next };
    const since = r.updated_at_ms
      ? tr(
          '，仍在用 $1下载的内容',
          ', still using content downloaded $1',
          ', используются данные, загруженные $1',
          ago(r.updated_at_ms, now),
        )
      : tr('，现在按空规则集运行', ', running with an empty rule set', ', используется пустой набор правил');
    return {
      kind: tr('远程', 'Remote', 'Удалённый'),
      entries,
      status: tr(
        '更新失败：$1$2',
        'Update failed: $1$2',
        'Ошибка обновления: $1$2',
        r.error ?? tr('原因不明', 'Unknown cause', 'Причина неизвестна'),
        since,
      ),
      tone: 'danger',
      next,
    };
  }
  if (r.result === 'not_modified') {
    const checked = r.checked_at_ms
      ? tr(' · 检查于 $1', ' · checked $1', ' · проверено $1', ago(r.checked_at_ms, now))
      : '';
    return {
      kind: tr('远程', 'Remote', 'Удалённый'),
      entries,
      status: tr('已是最新$1', 'Up to date$1', 'Актуально$1', checked),
      tone: 'ok',
      next,
    };
  }
  if (r.result === 'updated') {
    return {
      kind: tr('远程', 'Remote', 'Удалённый'),
      entries,
      status: tr(
        '更新于 $1',
        'Updated $1',
        'Обновлено $1',
        ago(r.updated_at_ms ?? r.checked_at_ms ?? now, now),
      ),
      tone: 'ok',
      next,
    };
  }
  return {
    kind: tr('远程', 'Remote', 'Удалённый'),
    entries,
    status: r.updated_at_ms
      ? tr('内容下载于 $1', 'Downloaded $1', 'Загружено $1', ago(r.updated_at_ms, now))
      : bare('rule_set.not_downloaded'),
    tone: 'muted',
    next,
  };
}
