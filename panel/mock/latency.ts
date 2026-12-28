// Simulated latency tests: fixed profiles per node, results arriving one by one as the
// kernel's do, some slow and some failing.
import type { LatencyResult } from '../src/lib/api/schema.gen.ts';

export const TEST_URL = 'https://www.gstatic.com/generate_204';

type Profile = { ms: number } | { fail: NonNullable<LatencyResult['error']>; after: number };

const PROFILES: Record<string, Profile> = {
  '东京 01': { ms: 68 },
  '东京 02': { ms: 360 },
  '香港 01': { fail: { kind: 'tls', message: 'handshake failed' }, after: 900 },
  '香港 02': { ms: 96 },
  '新加坡 01': { fail: { kind: 'timeout', message: 'no response in 5 s' }, after: 2400 },
  '美国 01': { ms: 210 },
  direct: { ms: 23 },
  block: { fail: { kind: 'blocked', message: 'block outbound refuses every connection' }, after: 0 },
};

/** As the sample day of 洞察 has them: the first node slow, the others well. */
const INSIGHT: Record<string, Profile> = {
  ...PROFILES,
  '东京 01': { ms: 310 },
  '东京 02': { ms: 82 },
  '香港 01': { ms: 45 },
  '香港 02': { ms: 70 },
  '新加坡 01': { ms: 78 },
};

/** The result of testing `tag`, and how long the simulated test takes. */
export function simulate(
  tag: string,
  url: string,
  now: number,
  jitter: number,
  insight = false,
): { result: LatencyResult; takes: number } {
  const p = (insight ? INSIGHT : PROFILES)[tag] ?? { ms: 120 };
  if ('fail' in p) {
    return { result: { outbound: tag, url, tested_at_ms: now + p.after, error: p.fail }, takes: p.after };
  }
  // The profile is the unified latency (one round trip); a new connection here costs
  // about four more, split over the stages like a Naive node's.
  const ms = Math.max(0, Math.round(p.ms * (0.9 + 0.2 * jitter)));
  const segments = { resolve_ms: 0, connect_ms: 3 * ms, handshake_ms: ms, request_ms: ms };
  const cold = segments.connect_ms + segments.handshake_ms + segments.request_ms;
  return {
    result: {
      outbound: tag,
      url,
      tested_at_ms: now + cold + ms + 300,
      cold_ms: cold,
      unified_ms: ms,
      segments,
      status: 204,
    },
    // Slower than real so the progress shows.
    takes: cold + ms + 300,
  };
}

/** Earlier results the kernel kept, so the panel shows something before any test. */
export function seeded(tags: string[], now: number, insight = false): LatencyResult[] {
  return tags.map((tag) => ({ ...simulate(tag, TEST_URL, now - 25 * 60_000, 0.5, insight).result }));
}
