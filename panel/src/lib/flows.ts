import type { ProtocolObservation } from './api/schema.gen';
// How a flow is named: by its host name when one is known, the address second.
import type { DomainSource } from './api/schema.gen';
import { splitHostPort } from './format';

export interface Named {
  destination: string;
  domain?: string | null;
  domain_source?: DomainSource | null;
}

/** The address behind a name that came from elsewhere (FakeIP, reverse lookup, sniffing), else null. */
export function addressOf(f: Named): string | null {
  const { host } = splitHostPort(f.destination);
  return f.domain && f.domain !== host ? host : null;
}

export function sniffLabel(sniff: ProtocolObservation): string {
  return `${sniff.protocol?.toUpperCase() ?? '未识别'} · ${sniff.elapsed_ms} 毫秒`;
}
