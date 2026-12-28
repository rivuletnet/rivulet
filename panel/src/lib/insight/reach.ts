// How the hosts that some connections went to are doing, by the rule the kernel tells at
// `FlowTiming.failed_stage`: a host tried many times is one, and one that works again none.
import * as text from '../text.gen';
import { legName } from './problems';
import { UNKNOWN_PROCESS, type Point, type Row } from './rows';

/** One of the hosts in trouble. */
export interface Trouble {
  host: string;
  /** The connections to it that failed, whatever came between them. */
  attempts: number;
  /** Where the last of them failed. */
  stage: string;
  /** Something had come from it each time. */
  broken: boolean;
}

/** The hosts of something in trouble, and whether that makes the whole of it fail. */
export interface Troubled {
  hosts: readonly Trouble[];
  fails: boolean;
}

interface Failure {
  readonly at: number;
  readonly row: Row;
}

interface Host {
  /** When the last connection that got through began. */
  through: number | null;
  failed: Failure[];
}

export class Reach {
  private readonly hosts = new Map<string, Host>();
  private readonly turnedAway = new Set<string>();

  add(row: Row): void {
    const name = row.host.toLowerCase();
    if (row.flow.end?.code === 'dns.blocked') {
      this.turnedAway.add(name);
      return;
    }
    const through = row.status !== 'failed' && row.kind !== 'rejected' && row.downloaded > 0;
    if (row.status !== 'failed' && !through) return;
    const host = this.hosts.get(name) ?? { through: null, failed: [] };
    this.hosts.set(name, host);
    if (through) host.through = Math.max(host.through ?? 0, row.started);
    else host.failed.push(...(row.tries?.map((t) => t.at) ?? [row.started]).map((at) => ({ at, row })));
  }

  /** `of` is what the connections have in common. */
  told(of: Pick<Point, 'axis' | 'key'>): Troubled {
    const hosts: Trouble[] = [];
    for (const [host, h] of this.hosts) {
      const since = lately(h);
      const [first, ...rest] = since;
      if (!first) continue;
      const last = rest.reduce((a, b) => (b.at > a.at ? b : a), first);
      hosts.push({
        host,
        attempts: h.failed.length,
        stage: failedAt(last.row),
        broken: since.every((f) => f.row.flow.timing?.failed_stage === 'transfer'),
      });
    }
    hosts.sort((a, b) => b.attempts - a.attempts || (a.host < b.host ? -1 : 1));
    // The host a person opens; one host alone says nothing of an outbound.
    const home = of.axis === 'site' && hosts.some((h) => h.host === of.key || h.host === `www.${of.key}`);
    // Connections whose app is not known have nothing in common.
    const mixed = of.axis === 'source' && of.key === UNKNOWN_PROCESS;
    const none = !mixed && [...this.hosts.values()].every((h) => h.through === null);
    return { hosts, fails: home || (none && hosts.length >= (of.axis === 'exit' ? 2 : 1)) };
  }

  /** The hosts the DNS server blocks. */
  get blocked(): number {
    return [...this.turnedAway].filter((h) => !this.hosts.has(h)).length;
  }
}

/** Those that failed since it last got through, once they are enough to say it is in trouble. */
function lately({ through, failed }: Host): Failure[] {
  if (through === null) return failed;
  const since = failed.filter((f) => f.at > through);
  return since.length >= 2 ? since : [];
}

const TRANSFER = text.stage.transfer ?? '';

function failedAt(row: Row): string {
  switch (row.flow.timing?.failed_stage) {
    case 'resolve':
      return text.stage.resolve ?? '';
    case 'connect':
      return legName(row.direct ? 'site' : 'node');
    case 'tls':
      return legName('node');
    case 'confirm':
      return legName('site');
    default:
      return TRANSFER;
  }
}

/** `3 个域名没连上`. */
export const troubledWords = (hosts: readonly Trouble[]): string =>
  text.fill(text.word[hosts.every((h) => h.broken) ? 'hosts.broken' : 'hosts.unreached'] ?? '', {
    count: String(hosts.length),
  });
