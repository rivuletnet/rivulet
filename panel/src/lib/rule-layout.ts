import { tr } from './locale';
import type { RuleBlock, RuleComment, RuleSetStatus } from './api/schema.gen';
import { describeConditions, type RuleOrigin } from './rule-edit';

export interface Group extends RuleBlock {
  fileFirst: number | null;
}

/** Block starts refer to effective positions. Only file rules can anchor a write. */
export function groups(list: RuleOrigin[], blocks: RuleBlock[] = []): Group[] {
  const starts = new Map(blocks.map((b) => [b.first, b]));
  let current: Group = { first: 0, fileFirst: null };
  return list.map((o) => {
    const block = starts.get(o.index);
    if (block) current = { ...block, fileFirst: null };
    current.fileFirst ??= o.fileIndex;
    return current;
  });
}

function source(rule: RuleOrigin['rule'], sets: RuleSetStatus[]) {
  const names = Array.isArray(rule.rule_set) ? rule.rule_set : [rule.rule_set];
  if (names.length !== 1 || !names[0]) return '';
  const set = sets.find((s) => s.name === names[0]);
  if (!set) return '';
  const origin = set.type === 'remote' ? tr('远程', 'Remote', 'Удалённый') : tr('本地', 'Local', 'Локальный');
  const i = set.items;
  if (!i) return origin;
  const domains = i.domain + i.domain_keyword + i.domain_regex + i.domain_suffix;
  const ip = i.ip_cidr + i.source_ip_cidr;
  return domains || ip
    ? origin +
        ' · ' +
        (domains && ip
          ? tr('域名和 IP', 'Domains and IPs', 'Домены и IP')
          : domains
            ? tr('域名', 'Domain', 'Домен')
            : 'IP')
    : origin;
}

export function ruleLines(o: RuleOrigin, comment: RuleComment | undefined, sets: RuleSetStatus[]) {
  const condition = describeConditions(o.rule);
  const name = String(o.rule.name ?? '').trim();
  if (!name && comment?.beside) return { title: condition, beside: comment.beside };
  return { title: name || condition, detail: name ? condition : source(o.rule, sets) };
}
