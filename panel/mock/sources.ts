// Node subscriptions and the managed configuration's provider for the mock kernel: a
// subscription's downloaded nodes, the cleaning steps run on them as the kernel runs them,
// and a provider whose last check failed.
import type {
  ManagedStatus,
  ProcessEffect,
  ProcessStep,
  SubscriptionStatus,
} from '../src/lib/api/schema.gen.ts';

/** A downloaded node before cleaning: its stable tag and the name the provider gave it. */
export interface RawNode {
  tag: string;
  name: string;
}

/** The nodes `airport` serves, with the provider's notices among them. Placeholder names. */
const AIRPORT = [
  '🇭🇰 香港 A',
  '🇭🇰 香港 B',
  '🇯🇵 日本 A',
  '🇯🇵 日本 B',
  '剩余流量：120 GB',
  '🇸🇬 新加坡 A',
  '🇺🇸 美国 A',
  '🇺🇸 美国 A',
  '过期时间：2027-01-01',
  '🇹🇼 台湾 A',
  '🇰🇷 韩国 A',
];

export function rawNodes(subscription: string): RawNode[] {
  return AIRPORT.map((name, i) => ({ tag: `${subscription}/${i + 1}`, name }));
}

export interface Cleaned {
  /** The nodes left, in order, with their processed names. */
  nodes: RawNode[];
  effects: ProcessEffect[];
}

/** Runs cleaning steps as the kernel does: matches on the original names, renames in order. */
export function runSteps(raw: readonly RawNode[], steps: readonly ProcessStep[]): Cleaned {
  const original = new Map(raw.map((n) => [n.tag, n.name]));
  let nodes = raw.map((n) => ({ ...n }));
  const effects: ProcessEffect[] = [];
  const re = (p: string) => {
    try {
      return new RegExp(p, 'u');
    } catch {
      throw new Error(`invalid regular expression ${p}`);
    }
  };
  for (const s of steps) {
    if ('include' in s) {
      const r = re(s.include);
      const before = nodes.length;
      nodes = nodes.filter((n) => r.test(original.get(n.tag) ?? n.name));
      effects.push({ include: before - nodes.length });
    } else if ('exclude' in s) {
      const r = re(s.exclude);
      const before = nodes.length;
      nodes = nodes.filter((n) => !r.test(original.get(n.tag) ?? n.name));
      effects.push({ exclude: before - nodes.length });
    } else if ('rename' in s) {
      const changed: { before: string; after: string }[] = [];
      let errors = 0;
      const kept: RawNode[] = [];
      for (const n of nodes) {
        let name = n.name;
        for (const r of s.rename) name = name.replace(new RegExp(re(r.pattern).source, 'gu'), r.replace);
        if (!name.trim()) {
          errors++;
          continue;
        }
        if (name !== n.name) changed.push({ before: n.name, after: name });
        kept.push({ ...n, name });
      }
      nodes = kept;
      effects.push({ rename: { changed, errors } });
    } else if ('dedupe' in s) {
      const seen = new Set<string>();
      const before = nodes.length;
      nodes = nodes.filter((n) => (seen.has(n.name) ? false : (seen.add(n.name), true)));
      effects.push({ dedupe: before - nodes.length });
    } else if ('sort' in s) {
      const before = nodes.map((n) => n.tag);
      if (s.sort === 'name') nodes = [...nodes].sort((a, b) => a.name.localeCompare(b.name, 'zh'));
      else
        nodes = [...nodes].sort(
          (a, b) => raw.findIndex((x) => x.tag === a.tag) - raw.findIndex((x) => x.tag === b.tag),
        );
      const moved = nodes.filter((n, i) => before[i] !== n.tag).length;
      effects.push({ sort: { order: s.sort, moved } });
    }
  }
  return { nodes, effects };
}

/** A subscription's status from its configuration and the time it last downloaded. */
export function subscriptionStatus(
  entry: Record<string, unknown>,
  updated: number | null,
  now: number,
  failed: boolean,
): SubscriptionStatus {
  const name = String(entry.name);
  const remote = entry.type === 'remote';
  const steps = (Array.isArray(entry.process) ? entry.process : []) as ProcessStep[];
  const cleaned = runSteps(rawNodes(name), steps);
  return {
    name,
    type: remote ? 'remote' : 'local',
    nodes: cleaned.nodes.length,
    skipped: [
      { reason: 'unsupported_type', count: 2, example: 'vmess://…（协议不支持）' },
      { reason: 'invalid_field', count: 1, example: 'ss://…（加密方式不认识）' },
    ],
    process: cleaned.effects,
    updated_ms: updated,
    update_interval_ms: remote ? 86_400_000 : undefined,
    next_update_ms: remote && updated ? updated + 86_400_000 : null,
    userinfo: remote
      ? { upload: 3.2e9, download: 41.6e9, total: 200e9, expire: Math.floor((now + 21 * 86_400_000) / 1000) }
      : null,
    category: failed ? 'timeout' : null,
    error: failed ? 'download timed out after 30s' : null,
  };
}

/** The provider of a managed configuration, its last check having timed out. */
export function managedStatus(now: number): ManagedStatus {
  return {
    source: 'https://provider.example.com/rivulet/profile.yaml',
    format: 'clash',
    updated_at_ms: now - 5 * 3_600_000,
    checked_at_ms: now - 40 * 60_000,
    update_interval_ms: 12 * 3_600_000,
    failure: {
      category: 'timeout',
      error: 'download timed out after 30s',
      next_attempt_ms: now + 25 * 60_000,
    },
    report: {
      items: [
        {
          kind: 'rule',
          location: '/rules/12',
          reason: 'GEOIP rules need a database Rivulet does not have',
          status: 'skipped',
        },
        {
          kind: 'node',
          location: '/proxies/7',
          reason: 'protocol vmess is not supported',
          status: 'skipped',
        },
      ],
      geo_rules: [],
    },
  };
}
