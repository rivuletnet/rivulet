import { tr } from './locale';
// Groups as the kernel runs them (`state.get` `groups`): manual ones choose a member when
// told to, automatic ones (`urltest`, `fallback`) choose their TCP and UDP members by
// probing. Subscriptions bring groups of their own that the file does not list.
import type { GroupStatus, GroupSwitch, RuntimeState, SubscriptionNode } from './api/schema.gen';
import { ago } from './format';
import { phrase } from './reasons';
import * as text from './text.gen';

const GROUP_RECOVERED = text.word['group_switch_reason.recovered'] ?? 'recovered';

/** An automatic group: the kernel picks its members, `selector.select` is refused. */
export function isAuto(status: GroupStatus | undefined): boolean {
  return !!status && !status.manual;
}

/**
 * Every member of every group by its name: the kernel names a subscription all of whose
 * nodes are members once, not each of them again.
 */
export function expanded(state: RuntimeState): RuntimeState {
  const groups = Object.entries(state.groups ?? {}).map(([name, { subscriptions, ...group }]) => {
    let taken = 0;
    const members = (subscriptions ?? []).flatMap((whole) => [
      ...group.members.slice(taken, (taken = whole.at)),
      ...(state.subscriptions?.[whole.name] ?? []).map((n) => n.name),
    ]);
    return [name, { ...group, members: [...members, ...group.members.slice(taken)] }];
  });
  return { ...state, groups: Object.fromEntries(groups) };
}

/** The nodes subscriptions brought, by tag, with the names they show. */
export function importedNodes(state: RuntimeState | null): Map<string, SubscriptionNode & { shown: string }> {
  const nodes = Object.entries(state?.subscriptions ?? {}).flatMap(([source, list]) =>
    list.map((n) => {
      const short = n.name.startsWith(`${source}/`) ? n.name.slice(source.length + 1) : n.name;
      return [n.name, { ...n, shown: n.label ?? short }] as const;
    }),
  );
  return new Map(nodes);
}

/** The members a group has now; the configured ones before the kernel says. */
export function membersOf(status: GroupStatus | undefined, configured: readonly string[]): string[] {
  return status?.members?.length ? status.members : [...configured];
}

/** Groups in the file's order, then those only the kernel knows (a subscription's own). */
export function groupNames(configured: readonly string[], runtime: Record<string, GroupStatus>): string[] {
  const own = new Set(configured);
  return [...configured, ...Object.keys(runtime).filter((g) => !own.has(g))];
}

export interface AutoLine {
  /** The TCP member's name, or `—` when nothing is usable. */
  tcp: string;
  /** The UDP member's name when it is not the TCP one. */
  udp: string | null;
  /** `探测于 2 分钟前` or `还没探测`. */
  probe: string;
  inUse: boolean;
}

/** What an automatic group uses now and when it last measured; `name` is what a tag shows. */
export function autoLine(status: GroupStatus, now: number, name: (tag: string) => string): AutoLine {
  const tcp = status.tcp ?? null;
  const udp = status.udp ?? null;
  return {
    tcp: tcp ? name(tcp) : '—',
    udp: udp && udp !== tcp ? name(udp) : null,
    probe: status.last_probe_ms
      ? tr('探测于 $1', 'Probed $1', 'Проверка $1', ago(status.last_probe_ms, now))
      : tr('还没探测', 'Not probed yet', 'Ещё не проверено'),
    inUse: status.in_use,
  };
}

const SWITCH_REASONS: Record<GroupSwitch['reason'], string> = {
  probe: tr('探测', 'Probe', 'Проверка'),
  failure: tr('原节点失败', 'Previous node failed', 'Сбой предыдущего узла'),
  recovered: GROUP_RECOVERED,
};

/** A line for 最近: `自动选择 的 TCP 换到 香港 01（探测）`. */
export function groupSwitchText(s: GroupSwitch, name: (tag: string) => string): string {
  if (s.network === 'udp' && !s.member) return phrase('group.no_udp_member', { group: s.group }) ?? s.group;
  const to = s.member ? name(s.member) : tr('无可用节点', 'No available nodes', 'Нет доступных узлов');
  return tr(
    '$1 的 $2 换到 $3（$4）',
    '$1 switched $2 to $3 ($4)',
    '$1: $2 переключён на $3 ($4)',
    s.group,
    s.network === 'udp' ? 'UDP' : 'TCP',
    to,
    SWITCH_REASONS[s.reason] ?? s.reason,
  );
}
