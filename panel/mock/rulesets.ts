// Simulated rule-set states: a local file, a remote set that updates, one that fails.
import type { RuleSetStatus } from '../src/lib/api/schema.gen.ts';

const HOUR = 3600_000;

export class MockRuleSets {
  private readonly now: () => number;
  private readonly sets: RuleSetStatus[];

  constructor(now: () => number) {
    this.now = now;
    const t = now();
    this.sets = [
      {
        name: 'ads',
        type: 'local',
        format: 'binary',
        source: 'rules/ads.srs',
        path: '/etc/rivulet/rules/ads.srs',
        entries: 3,
        items: {
          domain: 40,
          domain_suffix: 1_206,
          domain_keyword: 12,
          domain_regex: 2,
          ip_cidr: 0,
          source_ip_cidr: 0,
        },
        updated_at_ms: t - 5 * 24 * HOUR,
      },
      {
        name: 'geosite-cn',
        type: 'remote',
        format: 'binary',
        source: 'https://rules.example.com/geosite-cn.srs',
        path: '/var/cache/rivulet/rule-sets/geosite-cn.srs',
        entries: 1,
        items: {
          domain: 1_874,
          domain_suffix: 12_480,
          domain_keyword: 0,
          domain_regex: 0,
          ip_cidr: 0,
          source_ip_cidr: 0,
        },
        update_interval_ms: 24 * HOUR,
        result: 'updated',
        checked_at_ms: t - 3 * HOUR,
        updated_at_ms: t - 3 * HOUR,
        next_update_ms: t + 21 * HOUR,
      },
      {
        name: 'apple-cn',
        type: 'remote',
        format: 'source',
        source: 'https://rules.example.net/apple-cn.json',
        path: '/var/cache/rivulet/rule-sets/apple-cn.json',
        download_detour: '节点选择',
        entries: 2,
        items: {
          domain: 31,
          domain_suffix: 183,
          domain_keyword: 0,
          domain_regex: 0,
          ip_cidr: 0,
          source_ip_cidr: 0,
        },
        update_interval_ms: 12 * HOUR,
        result: 'failed',
        error: 'HTTP 404',
        checked_at_ms: t - 40 * 60_000,
        updated_at_ms: t - 2 * 24 * HOUR,
        next_update_ms: t + 11 * HOUR + 20 * 60_000,
      },
    ];
  }

  list(): RuleSetStatus[] {
    return structuredClone(this.sets);
  }

  /**
   * Checks the given sets now (all when empty): the remote one comes back unchanged, the
   * failing one fails again. Returns the new states and which ones changed or failed.
   */
  update(tags: string[]): { states: RuleSetStatus[]; updated: string[]; failed: string[] } {
    const t = this.now();
    const chosen = tags.length ? this.sets.filter((s) => tags.includes(s.name)) : this.sets;
    const updated: string[] = [];
    const failed: string[] = [];
    for (const s of chosen) {
      if (s.type === 'local') continue;
      s.checked_at_ms = t;
      s.next_update_ms = t + (s.update_interval_ms ?? 24 * HOUR);
      if (s.error) failed.push(s.name);
      else {
        s.result = 'not_modified';
        updated.push(s.name);
      }
    }
    return { states: structuredClone(chosen), updated, failed };
  }

  has(tag: string): boolean {
    return this.sets.some((s) => s.name === tag);
  }
}
