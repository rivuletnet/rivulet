// The conclusions the mock kernel holds: by default the one its starting attention item makes;
// with `RIVULET_MOCK_CONCLUSIONS=fixture`, the cross-client sample (`apps/fixtures/conclusions`),
// moved so its 10:21 is now.
import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { Conclusion, ConclusionEnded, NetworkIdentity } from '../src/lib/api/schema.gen.ts';

const DIR = join(dirname(fileURLToPath(import.meta.url)), '..', '..', 'apps', 'fixtures', 'conclusions');
/** The sample's now: 2026-12-18 10:21 in UTC+8. */
const SAMPLE_NOW = Date.parse('2026-12-18T10:21:00+08:00');

const read = <T>(name: string): T => JSON.parse(readFileSync(join(DIR, name), 'utf8')) as T;

export interface Sample {
  holding: Conclusion[];
  ended: ConclusionEnded[];
  networks: NetworkIdentity[];
}

/** The sample's nodes and groups as the mock's configuration names them. */
const NAMES: Record<string, string> = {
  'company-naive': '东京 01',
  proxy: '节点选择',
  'hk-01': '香港 01',
  'hk-02': '香港 02',
  'jp-01': '东京 02',
  auto: '自动选择',
};
const named = (v: string) =>
  v
    .split(', ')
    .map((x) => NAMES[x] ?? x)
    .join(', ');

/** The sample, its times moved by `now - 10:21` and its nodes renamed to the mock's. */
export function sample(now: number): Sample {
  const by = now - SAMPLE_NOW;
  const move = <C extends Conclusion>(c: C): C => ({
    ...c,
    key: c.key.replace(c.object.name, named(c.object.name)),
    object: { ...c.object, name: named(c.object.name) },
    args: Object.fromEntries(
      Object.entries(c.args ?? {}).map(([k, v]) => [
        k,
        ['outbound', 'group', 'outbounds'].includes(k) ? named(v) : v,
      ]),
    ),
    since_ms: c.since_ms + by,
    evidence: { ...c.evidence, first_ms: c.evidence.first_ms + by, last_ms: c.evidence.last_ms + by },
    ...('ended_ms' in c ? { ended_ms: (c as unknown as ConclusionEnded).ended_ms + by } : {}),
  });
  return {
    holding: read<Conclusion[]>('conclusions.list.json').map(move),
    ended: read<ConclusionEnded[]>('conclusion_ended.json').map(move),
    networks: read<NetworkIdentity[]>('network.list.json'),
  };
}

/** The conclusion the mock's 「UDP 节点」 member failing makes. */
export function nodeDown(since: number): Conclusion {
  return {
    key: 'node_down:node:香港 02',
    kind: 'node_down',
    level: 'needs_you',
    object: { kind: 'node', name: '香港 02' },
    scope: 'node_instance',
    evidence: { count: 8, first_ms: since, last_ms: since },
    buttons: ['open_group'],
    args: { outbound: '香港 02', group: 'UDP 节点', stage: 'tls', failures: '8', window_ms: '42000' },
    text: 'conclusion.node_down',
    since_ms: since,
  };
}
