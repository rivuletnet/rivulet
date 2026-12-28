import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { MockKernel } from '../../../mock/kernel';
import { localKernel } from '../../../mock/local';
import type { Naming } from '../insight/rows';
import { FlowStore } from './flows.svelte';

const naming: Naming = { role: () => 'node', outbound: (o) => o };

describe('the connections kept here', () => {
  let mock: MockKernel;
  let store: FlowStore;
  beforeEach(async () => {
    vi.useFakeTimers({ now: new Date(2026, 11, 24, 12, 0, 0) });
    mock = new MockKernel({ connections: 1200, random: () => 0.5 });
    store = new FlowStore(localKernel(mock), naming, () => null);
    await store.load();
  });
  afterEach(() => vi.useRealTimers());

  const list = (scope: 'active' | 'closed') =>
    mock.handle('flows.list', { scope, limit: 5000 }, null).flows.map((f) => f.id);

  it('reads every page once', () => {
    expect(store.size).toBe(480);
    expect(store.incomplete).toBe(false);
    // Failures alike are one row.
    const ended = store.rows.filter((r) => r.kind === 'ended');
    expect(ended.reduce((n, r) => n + (r.tries?.length ?? 1), 0)).toBe(720);
    expect(new Set(store.rows.map((r) => r.key)).size).toBe(store.rows.length);
  });

  it('follows the events to where the kernel is', () => {
    mock.onEvent((e) => {
      if (e.kind === 'flow_opened') store.opened(e.data);
      if (e.kind === 'flow_closed') store.closed(e.data);
      if (e.kind === 'flow_rejected') store.rejected(e.data, e.generation);
      if (e.kind === 'traffic') store.traffic(e.data);
    });
    for (let i = 0; i < 20; i++) {
      vi.advanceTimersByTime(1000);
      mock.tick();
    }
    expect(store.open.map((f) => f.id).sort()).toEqual(list('active').sort());
    const moving = store.rows.find((r) => r.down > 0);
    const told = mock.handle('flows.list', { filter: { id: moving?.id } }, null).flows[0];
    expect(moving?.downloaded).toBe(told?.downloaded_bytes);
  });

  it('changes together what comes together', () => {
    const before = store.turn;
    const flow = store.open[0];
    if (!flow) throw new Error('no connection');
    for (let i = 0; i < 50; i++) store.opened({ ...flow, id: 100_000 + i });
    expect(store.turn).toBe(before);
    vi.advanceTimersByTime(300);
    expect(store.turn).toBe(before + 1);
    expect(store.size).toBe(530);
  });

  it('does not bring back what ended while the lists were read', async () => {
    const reading = store.load();
    const flow = store.open[0];
    if (!flow) throw new Error('no connection');
    store.closed({
      id: flow.id,
      reason: 'completed',
      route: flow.route,
      downloaded_bytes: 1,
      uploaded_bytes: 1,
    });
    await reading;
    expect(store.rows.filter((r) => r.id === flow.id).map((r) => r.kind)).toEqual(['ended']);
  });

  // QUIC refused for the app to go on over TCP: nothing went through the session.
  it('lists a session that was only refused once, and by its record', async () => {
    const some = store.open[0];
    if (!some) throw new Error('no connection');
    const route = { outbound: '', reason: 'routed per destination' };
    const session = { ...some, id: 9001, network: 'udp' as const, destination: '192.0.2.1:443', route };
    const why = {
      cause: 'observation' as const,
      code: 'route.quic_unreachable' as const,
      method: 'default' as const,
      reason: 'observation 2',
    };
    store.opened(session);
    store.rejected(
      { ...why, id: 9001, destination: '192.0.2.1:443', inbound: 'tun', network: 'udp', source: 's' },
      1,
    );
    const end = { reason: 'completed' as const, route, downloaded_bytes: 0, uploaded_bytes: 0 };
    store.closed({ ...end, id: 9001, only_refused: true });
    const record = {
      ...session,
      state: 'rejected' as const,
      app: 'org.example.app',
      origin: { kind: 'app' as const, key: 'org.example.app' },
      route: { outbound: 'tokyo', reason: 'final' },
      rejection: why,
    };
    const handle = mock.handle.bind(mock);
    vi.spyOn(mock, 'handle').mockImplementation(((method: string, params: never, by: never) =>
      method === 'flows.list'
        ? { flows: [record], total: 1 }
        : handle(method as never, params, by)) as never);
    await vi.advanceTimersByTimeAsync(1100);
    const rows = store.rows.filter((r) => r.id === 9001);
    expect(rows.map((r) => [r.fellBack, r.flow.app, r.flow.route.outbound])).toEqual([
      [true, 'org.example.app', 'tokyo'],
    ]);
  });

  it('lets go of what ended a quarter of an hour ago', () => {
    vi.advanceTimersByTime(16 * 60_000);
    store.tick();
    expect(store.rows.every((r) => r.kind === 'active')).toBe(true);
  });
});
