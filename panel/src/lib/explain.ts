// Turns a `route.explain` record (an opaque JSON object in the schema) into rows a person
// can read: each rule consulted, whether it matched and why, and where the flow goes.
import { modeLabel, rules as configRules, type RuleView } from './config-model';
import { splitHostPort } from './format';

export type RowResult = 'matched' | 'missed' | 'skipped' | 'pending';

export interface TraceRow {
  /** Zero-based user rule index, absent for inference or final. */
  inferred?: string;
  index: number | null;
  /** Display name: the rule's name, or `规则 n`. */
  name: string;
  result: RowResult;
  why: string;
}

export type Verdict =
  | { kind: 'route'; outbound: string; chain: string[] }
  | { kind: 'reject'; method: 'default' | 'drop' }
  | { kind: 'pending'; need: string }
  | { kind: 'error'; message: string };

export interface Explanation {
  destination: string;
  network: string | null;
  inbound: string | null;
  generation: number | null;
  rows: TraceRow[];
  verdict: Verdict | null;
  /** The matching rule, or null when `final` decided. */
  matched: TraceRow | null;
  resolution: string | null;
  process?: string;
}

type Obj = Record<string, unknown>;
const isObj = (v: unknown): v is Obj => typeof v === 'object' && v !== null && !Array.isArray(v);
const strings = (v: unknown): string[] =>
  Array.isArray(v) ? v.map(String) : v === undefined || v === null ? [] : [String(v)];

/** `ip_protocol` values for people: names upper-cased, numbers as written. */
function protocols(v: unknown): string[] {
  const list = Array.isArray(v) ? v : v === undefined ? [] : [v];
  return list.map((p) => String(p).toUpperCase());
}

function short(list: string[], max = 2): string {
  if (list.length <= max) return list.join('、');
  return `${list.slice(0, max).join('、')} 等 ${list.length} 个`;
}

const suffixMatches = (host: string, suffix: string) => {
  const s = suffix.replace(/^\./, '');
  return host === s || host.endsWith('.' + s);
};

/** Why a rule that matched did so, from its conditions and the destination. */
export function matchedWhy(rule: Obj | undefined, destination: string, mode: string | null): string {
  if (!rule) return '没有规则命中，使用 final';
  const { host, port } = splitHostPort(destination);
  const suffix = strings(rule.domain_suffix).find((s) => suffixMatches(host, s));
  if (suffix) return `域名后缀 ${suffix.replace(/^\./, '')} 命中`;
  if (strings(rule.domain).includes(host)) return `域名 ${host} 命中`;
  const keyword = strings(rule.domain_keyword).find((k) => host.includes(k));
  if (keyword) return `域名包含 ${keyword}`;
  if (rule.rule_set !== undefined) return `在规则集 ${short(strings(rule.rule_set))} 里`;
  if (rule.ip_is_private === true) return '目标是私有地址';
  if (rule.ip_cidr !== undefined) return `目标在 ${short(strings(rule.ip_cidr))} 里`;
  if (rule.mode !== undefined) return `当前模式是${modeLabel(mode ?? strings(rule.mode)[0] ?? '')}`;
  if (rule.network !== undefined) return `网络是 ${short(strings(rule.network).map((n) => n.toUpperCase()))}`;
  if (rule.ip_protocol !== undefined) return `IP 协议是 ${short(protocols(rule.ip_protocol))}`;
  if (rule.inbound !== undefined) return `来自入站 ${short(strings(rule.inbound))}`;
  if (rule.port !== undefined && port) return `端口 ${port}`;
  return '条件全部满足';
}

/** Why a rule did not match, from the failed condition the kernel reports. */
export function missedWhy(reason: string | null, rule: Obj | undefined): string {
  const r = rule ?? {};
  if (reason === 'LAN target not specified') return '没有写明这个局域网目标';
  if (reason === 'Tailscale target not specified') return '没有写明这个 Tailscale 目标';
  // A condition the rule does not have itself failed inside one of its rule sets.
  const own = reason === null || reason in r || reason === 'resolve_disabled' || reason === 'disabled';
  if (!own && r.rule_set !== undefined && !['any', 'all', 'not', 'candidates_disagree'].includes(reason)) {
    return `不在规则集 ${short(strings(r.rule_set))} 里`;
  }
  switch (reason) {
    case 'mode':
      return `当前模式不是${short(strings(r.mode).map(modeLabel))}`;
    case 'network':
      return `网络不是 ${short(strings(r.network).map((n) => n.toUpperCase()))}`;
    case 'ip_protocol':
      return `IP 协议不是 ${short(protocols(r.ip_protocol))}`;
    case 'inbound':
      return `不是从入站 ${short(strings(r.inbound))} 进来的`;
    case 'port':
    case 'port_range':
      return '端口不符';
    case 'source_port':
    case 'source_port_range':
      return '来源端口不符';
    case 'domain':
      return `域名不是 ${short(strings(r.domain))}`;
    case 'domain_suffix':
      return `域名后缀不是 ${short(strings(r.domain_suffix))}`;
    case 'domain_keyword':
      return `域名不包含 ${short(strings(r.domain_keyword))}`;
    case 'domain_wildcard':
    case 'domain_regex':
      return '域名不符合规则里的模式';
    case 'rule_set':
      return `不在规则集 ${short(strings(r.rule_set))} 里`;
    case 'ip_is_private':
      return '目标不是私有地址';
    case 'ip_cidr':
      return `目标不在 ${short(strings(r.ip_cidr))} 里`;
    case 'source_ip_cidr':
    case 'source_ip_is_private':
      return '来源地址不符';
    case 'resolve_disabled':
      return '目标是域名且规则不解析，IP 条件不成立';
    case 'auth_user':
      return '认证用户不符';
    case 'any':
    case 'all':
    case 'not':
      return '组合条件不成立';
    case 'candidates_disagree':
      return '同一地址对应的几个域名结论不一致';
    case 'disabled':
      return '已停用';
    case null:
      return '条件不成立';
    default:
      return `条件 ${reason} 不成立`;
  }
}

/** `api.example.com 解析为 203.0.113.7（remote-dns，24 ms）`. */
export function describeResolution(r: Obj): string {
  const servers = strings(r.servers);
  const how = [servers.join('、'), typeof r.elapsed_ms === 'number' ? `${r.elapsed_ms} ms` : '']
    .filter(Boolean)
    .join('，');
  const result = r.result;
  const what =
    isObj(result) && Array.isArray(result.addresses)
      ? `解析为 ${result.addresses.map(String).join('、')}`
      : isObj(result) && 'failed' in result
        ? `解析失败（${String(result.failed)}）`
        : '解析后没有地址';
  return `${String(r.name ?? '')} ${what}${how ? `（${how}）` : ''}`;
}

function ruleName(index: number, name: unknown, config: RuleView[]): string {
  if (typeof name === 'string' && name) return name;
  return config[index]?.name ?? `规则 ${index + 1}`;
}

export function explain(record: unknown, config: unknown): Explanation {
  const v = isObj(record) ? record : {};
  const configured = configRules(config);
  const destination = typeof v.destination === 'string' ? v.destination : '';
  const mode = typeof v.mode === 'string' ? v.mode : null;
  const trace = isObj(v.trace) ? v.trace : {};
  const events = Array.isArray(trace.events) ? trace.events.filter(isObj) : [];
  const lookup = events.find((event) => event.event === 'process');
  const identity = lookup && isObj(lookup.identity) ? lookup.identity : {};
  const owner = identity.package ?? identity.path ?? identity.name;
  const process =
    lookup && typeof lookup.elapsed_ms === 'number'
      ? `应用查询 · ${typeof owner === 'string' ? owner : `未识别（${lookup.reason ?? '未知原因'}）`} · ${lookup.elapsed_ms} 毫秒`
      : undefined;
  const rows: TraceRow[] = [];
  let matched: TraceRow | null = null;
  for (const e of events) {
    if (e.event === 'rule' && typeof e.rule === 'number') {
      const raw = configured[e.rule]?.raw;
      const result: RowResult =
        e.result === 'matched' ? 'matched' : e.result === 'skipped' ? 'skipped' : 'missed';
      const row: TraceRow = {
        index: e.rule,
        name: ruleName(e.rule, e.name, configured),
        result,
        why:
          result === 'matched'
            ? matchedWhy(raw, destination, mode)
            : missedWhy(typeof e.reason === 'string' ? e.reason : null, raw),
      };
      rows.push(row);
      if (result === 'matched') matched = row;
    } else if (e.event === 'requested' && typeof e.rule === 'number') {
      rows.push({
        index: e.rule,
        name: ruleName(e.rule, null, configured),
        result: 'pending',
        why: e.need === 'resolve' ? '要解析域名才能判断，解释到这里为止' : '要识别连接里的域名才能判断',
      });
    }
  }
  const decision = isObj(trace.decision) ? trace.decision : null;
  if (decision && decision.rule === null && !matched) {
    const key = decision.inferred;
    matched =
      typeof key === 'string'
        ? {
            index: null,
            inferred: key,
            name: '推导规则',
            result: 'matched',
            why: `使用目标的默认去向 ${key}`,
          }
        : { index: null, name: '最终', result: 'matched', why: '没有规则命中，使用 final' };
    rows.push(matched);
  }

  let verdict: Verdict | null = null;
  const route = isObj(v.route) ? v.route : null;
  const action = decision && isObj(decision.action) ? decision.action : null;
  if (route && typeof route.outbound === 'string') {
    verdict = { kind: 'route', outbound: route.outbound, chain: strings(route.chain) };
  } else if (route && typeof route.error === 'string') {
    verdict = { kind: 'error', message: route.error };
  } else if (action && 'reject' in action) {
    verdict = { kind: 'reject', method: action.reject === 'drop' ? 'drop' : 'default' };
  } else if (typeof v.pending === 'string') {
    verdict = { kind: 'pending', need: v.pending };
  }

  let resolution: string | null = null;
  if (isObj(v.resolution)) resolution = describeResolution(v.resolution);
  return {
    destination,
    network: typeof v.network === 'string' ? v.network : null,
    inbound: typeof v.inbound === 'string' ? v.inbound : null,
    generation: typeof v.generation === 'number' ? v.generation : null,
    rows,
    verdict,
    matched,
    resolution,
    ...(process ? { process } : {}),
  };
}

/**
 * `rule 4 (AI 服务), 节点选择 selects 东京 01` → `AI 服务`; `rule 4` → `规则 4` (the kernel
 * numbers rules from 1 here); `final` → `最终`.
 */
export function ruleFromSummary(reason: string): string {
  if (reason.startsWith('inferred route.lan_direct ')) return '局域网直连';
  if (reason.startsWith('final')) return '最终';
  const m = /^rule (\d+)(?: \(([^)]*)\))?/.exec(reason);
  if (m) return m[2] ?? `规则 ${m[1]}`;
  return reason;
}

/** Whether text typed into the command palette looks like a destination to explain. */
export function asDestination(text: string): string | null {
  const t = text.trim();
  if (!t || /\s/.test(t)) return null;
  const { host, port } = splitHostPort(t.replace(/^[a-z]+:\/\//i, '').replace(/\/.*$/, ''));
  const hostOk =
    /^[a-z0-9-]+(\.[a-z0-9-]+)+$/i.test(host) || /^\d+\.\d+\.\d+\.\d+$/.test(host) || host.includes(':');
  if (!hostOk) return null;
  const defaultPort = /^http:\/\//i.test(t) ? '80' : '443';
  return host.includes(':') ? `[${host}]:${port ?? defaultPort}` : `${host}:${port ?? defaultPort}`;
}
