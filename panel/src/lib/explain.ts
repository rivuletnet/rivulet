import { tr } from './locale';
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
  if (list.length <= max) return list.join(tr('、', ', ', ', '));
  return tr(
    '$1 等 $2 个',
    '$1 ($2 total)',
    '$1 (всего $2)',
    list.slice(0, max).join(tr('、', ', ', ', ')),
    list.length,
  );
}

const suffixMatches = (host: string, suffix: string) => {
  const s = suffix.replace(/^\./, '');
  return host === s || host.endsWith('.' + s);
};

/** Why a rule that matched did so, from its conditions and the destination. */
export function matchedWhy(rule: Obj | undefined, destination: string, mode: string | null): string {
  if (!rule)
    return tr(
      '没有规则命中，使用 final',
      'No rule matched. Using final',
      'Совпадений нет. Применяется final',
    );
  const { host, port } = splitHostPort(destination);
  const suffix = strings(rule.domain_suffix).find((s) => suffixMatches(host, s));
  if (suffix)
    return tr(
      '域名后缀 $1 命中',
      'Matched domain suffix $1',
      'Совпал суффикс домена $1',
      suffix.replace(/^\./, ''),
    );
  if (strings(rule.domain).includes(host))
    return tr('域名 $1 命中', 'Matched domain $1', 'Совпал домен $1', host);
  const keyword = strings(rule.domain_keyword).find((k) => host.includes(k));
  if (keyword) return tr('域名包含 $1', 'Domain contains $1', 'Домен содержит $1', keyword);
  if (rule.rule_set !== undefined)
    return tr('在规则集 $1 里', 'In rule set $1', 'В наборе правил $1', short(strings(rule.rule_set)));
  if (rule.ip_is_private === true)
    return tr('目标是私有地址', 'Destination is a private address', 'Цель — частный адрес');
  if (rule.ip_cidr !== undefined)
    return tr('目标在 $1 里', 'Destination in $1', 'Цель входит в $1', short(strings(rule.ip_cidr)));
  if (rule.mode !== undefined)
    return tr('当前模式是$1', 'Mode is $1', 'Режим: $1', modeLabel(mode ?? strings(rule.mode)[0] ?? ''));
  if (rule.network !== undefined)
    return tr(
      '网络是 $1',
      'Network is $1',
      'Сеть: $1',
      short(strings(rule.network).map((n) => n.toUpperCase())),
    );
  if (rule.ip_protocol !== undefined)
    return tr('IP 协议是 $1', 'IP protocol is $1', 'Протокол IP: $1', short(protocols(rule.ip_protocol)));
  if (rule.inbound !== undefined)
    return tr('来自入站 $1', 'From inbound $1', 'Через вход $1', short(strings(rule.inbound)));
  if (rule.port !== undefined && port) return tr('端口 $1', 'Port $1', 'Порт $1', port);
  return tr('条件全部满足', 'All conditions met', 'Все условия выполнены');
}

/** Why a rule did not match, from the failed condition the kernel reports. */
export function missedWhy(reason: string | null, rule: Obj | undefined): string {
  const r = rule ?? {};
  if (reason === 'LAN target not specified')
    return tr(
      '没有写明这个局域网目标',
      'This LAN destination is not specified',
      'Эта цель в локальной сети не указана',
    );
  if (reason === 'Tailscale target not specified')
    return tr(
      '没有写明这个 Tailscale 目标',
      'This Tailscale destination is not specified',
      'Эта цель Tailscale не указана',
    );
  // A condition the rule does not have itself failed inside one of its rule sets.
  const own = reason === null || reason in r || reason === 'resolve_disabled' || reason === 'disabled';
  if (!own && r.rule_set !== undefined && !['any', 'all', 'not', 'candidates_disagree'].includes(reason)) {
    return tr('不在规则集 $1 里', 'Not in rule set $1', 'Нет в наборе правил $1', short(strings(r.rule_set)));
  }
  switch (reason) {
    case 'mode':
      return tr(
        '当前模式不是$1',
        'Mode is not $1',
        'Режим отличается от «$1»',
        short(strings(r.mode).map(modeLabel)),
      );
    case 'network':
      return tr(
        '网络不是 $1',
        'Network is not $1',
        'Сеть отличается от «$1»',
        short(strings(r.network).map((n) => n.toUpperCase())),
      );
    case 'ip_protocol':
      return tr(
        'IP 协议不是 $1',
        'IP protocol is not $1',
        'Протокол IP отличается от $1',
        short(protocols(r.ip_protocol)),
      );
    case 'inbound':
      return tr(
        '不是从入站 $1 进来的',
        'Not from inbound $1',
        'Вход отличается от $1',
        short(strings(r.inbound)),
      );
    case 'port':
    case 'port_range':
      return tr('端口不符', 'Port mismatch', 'Порт не совпал');
    case 'source_port':
    case 'source_port_range':
      return tr('来源端口不符', 'Source port mismatch', 'Порт источника не совпал');
    case 'domain':
      return tr('域名不是 $1', 'Domain is not $1', 'Домен отличается от $1', short(strings(r.domain)));
    case 'domain_suffix':
      return tr(
        '域名后缀不是 $1',
        'Domain suffix is not $1',
        'Суффикс домена отличается от $1',
        short(strings(r.domain_suffix)),
      );
    case 'domain_keyword':
      return tr(
        '域名不包含 $1',
        'Domain does not contain $1',
        'Домен не содержит $1',
        short(strings(r.domain_keyword)),
      );
    case 'domain_wildcard':
    case 'domain_regex':
      return tr(
        '域名不符合规则里的模式',
        'Domain does not match the rule pattern',
        'Домен не соответствует шаблону правила',
      );
    case 'rule_set':
      return tr(
        '不在规则集 $1 里',
        'Not in rule set $1',
        'Нет в наборе правил $1',
        short(strings(r.rule_set)),
      );
    case 'ip_is_private':
      return tr(
        '目标不是私有地址',
        'Destination is not a private address',
        'Цель не является частным адресом',
      );
    case 'ip_cidr':
      return tr('目标不在 $1 里', 'Destination outside $1', 'Цель вне $1', short(strings(r.ip_cidr)));
    case 'source_ip_cidr':
    case 'source_ip_is_private':
      return tr('来源地址不符', 'Source address mismatch', 'Адрес источника не совпал');
    case 'resolve_disabled':
      return tr(
        '目标是域名且规则不解析，IP 条件不成立',
        'The rule does not resolve this domain, so the IP condition fails',
        'Правило не разрешает домен, поэтому условие по IP не выполнено',
      );
    case 'auth_user':
      return tr('认证用户不符', 'Authenticated user mismatch', 'Пользователь не совпал');
    case 'any':
    case 'all':
    case 'not':
      return tr('组合条件不成立', 'Combined condition not met', 'Составное условие не выполнено');
    case 'candidates_disagree':
      return tr(
        '同一地址对应的几个域名结论不一致',
        'Domains sharing an address gave conflicting results',
        'Результаты для доменов с одним адресом расходятся',
      );
    case 'disabled':
      return tr('已停用', 'Disabled', 'Отключено');
    case null:
      return tr('条件不成立', 'Condition not met', 'Условие не выполнено');
    default:
      return tr('条件 $1 不成立', 'Condition $1 not met', 'Условие $1 не выполнено', reason);
  }
}

/** `api.example.com 解析为 203.0.113.7（remote-dns，24 ms）`. */
export function describeResolution(r: Obj): string {
  const servers = strings(r.servers);
  const how = [
    servers.join(tr('、', ', ', ', ')),
    typeof r.elapsed_ms === 'number' ? `${r.elapsed_ms} ${tr('ms', 'ms', 'мс')}` : '',
  ]
    .filter(Boolean)
    .join(tr('，', ', ', ', '));
  const result = r.result;
  const what =
    isObj(result) && Array.isArray(result.addresses)
      ? tr(
          '解析为 $1',
          'Resolved to $1',
          'Получен адрес $1',
          result.addresses.map(String).join(tr('、', ', ', ', ')),
        )
      : isObj(result) && 'failed' in result
        ? tr(
            '解析失败（$1）',
            'Resolution failed ($1)',
            'Ошибка разрешения имени ($1)',
            String(result.failed),
          )
        : tr('解析后没有地址', 'No addresses returned', 'Запрос не вернул адресов');
  return `${String(r.name ?? '')} ${what}${how ? tr('（$1）', ' ($1)', ' ($1)', how) : ''}`;
}

function ruleName(index: number, name: unknown, config: RuleView[]): string {
  if (typeof name === 'string' && name) return name;
  return config[index]?.name ?? tr('规则 $1', 'Rule $1', 'Правило $1', index + 1);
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
      ? tr(
          '应用查询 · $1 · $2 毫秒',
          'App query · $1 · $2 ms',
          'Запрос приложения · $1 · $2 мс',
          typeof owner === 'string'
            ? owner
            : tr(
                '未识别（$1）',
                'Unrecognized ($1)',
                'Не распознано ($1)',
                lookup.reason ?? tr('未知原因', 'Unknown reason', 'Причина неизвестна'),
              ),
          lookup.elapsed_ms,
        )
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
        why:
          e.need === 'resolve'
            ? tr(
                '要解析域名才能判断，解释到这里为止',
                'DNS resolution required to continue',
                'Для продолжения нужно разрешить домен',
              )
            : tr(
                '要识别连接里的域名才能判断',
                'Need to identify the domain in the connection',
                'Нужно определить домен в подключении',
              ),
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
            name: tr('推导规则', 'Inferred rule', 'Вычисленное правило'),
            result: 'matched',
            why: tr(
              '使用目标的默认去向 $1',
              'Using default route for destination: $1',
              'Маршрут цели по умолчанию: $1',
              key,
            ),
          }
        : {
            index: null,
            name: tr('最终', 'Final', 'Итог'),
            result: 'matched',
            why: tr(
              '没有规则命中，使用 final',
              'No rule matched. Using final',
              'Совпадений нет. Применяется final',
            ),
          };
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
  if (reason.startsWith('inferred route.lan_direct '))
    return tr('局域网直连', 'Direct LAN access', 'Напрямую по локальной сети');
  if (reason.startsWith('final')) return tr('最终', 'Final', 'Итог');
  const m = /^rule (\d+)(?: \(([^)]*)\))?/.exec(reason);
  if (m) return m[2] ?? tr('规则 $1', 'Rule $1', 'Правило $1', m[1]);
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
