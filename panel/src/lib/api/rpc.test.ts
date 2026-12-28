import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ErrorCode, RpcClient, RpcError, type SocketLike } from './rpc';

class FakeSocket implements SocketLike {
  readyState = 0;
  sent: Record<string, unknown>[] = [];
  onopen: ((ev: unknown) => void) | null = null;
  onclose: ((ev: { code: number }) => void) | null = null;
  onerror: ((ev: unknown) => void) | null = null;
  onmessage: ((ev: { data: unknown }) => void) | null = null;
  send(data: string) {
    this.sent.push(JSON.parse(data));
  }
  close() {
    this.readyState = 3;
    this.onclose?.({ code: 1000 });
  }
  open() {
    this.readyState = 1;
    this.onopen?.({});
  }
  drop(code = 1006) {
    this.readyState = 3;
    this.onclose?.({ code });
  }
  reply(msg: unknown) {
    this.onmessage?.({ data: JSON.stringify(msg) });
  }
  requests(method: string) {
    return this.sent.filter((m) => m.method === method);
  }
}

let sockets: FakeSocket[];
const latest = () => sockets.at(-1) as FakeSocket;

function client(extra: Partial<ConstructorParameters<typeof RpcClient>[0]> = {}) {
  return new RpcClient({
    url: 'ws://localhost/api/ws',
    createSocket: () => {
      const s = new FakeSocket();
      sockets.push(s);
      return s;
    },
    timeoutMs: 1000,
    retryMinMs: 100,
    retryMaxMs: 800,
    random: () => 0.5,
    ...extra,
  });
}

beforeEach(() => {
  vi.useFakeTimers();
  sockets = [];
});
afterEach(() => {
  vi.useRealTimers();
});

it('puts the pages of a configuration together, over again when it changed in between', async () => {
  const c = client();
  c.start();
  latest().open();
  const view = c.config();
  const text = JSON.stringify({ generation: 8, note: '香港 01' });
  const half = text.length - 5;
  const pages = [
    { generation: 7, revision: 'a', text: '{"gen', next: 5 },
    { generation: 8, revision: 'b', text: text.slice(5, half), next: half },
    { generation: 8, revision: 'b', text: text.slice(0, half), next: half },
    { generation: 8, revision: 'b', text: text.slice(half) },
  ];
  const offsets: unknown[] = [];
  for (const [i, result] of pages.entries()) {
    await vi.advanceTimersByTimeAsync(0);
    const request = latest().requests('config.get')[i];
    offsets.push((request?.params as { offset: number }).offset);
    latest().reply({ jsonrpc: '2.0', id: request?.id, result });
  }
  expect(await view).toEqual({ generation: 8, note: '香港 01' });
  expect(offsets).toEqual([0, 5, 0, half]);
  c.stop();
});

describe('RpcClient', () => {
  it('subscribes on open, sends queued calls and resolves results', async () => {
    const c = client({ kinds: ['flow_opened'] });
    const p = c.call('state.get');
    c.start();
    expect(latest().sent).toHaveLength(0);
    latest().open();
    expect(latest().sent[0]).toMatchObject({
      method: 'events.subscribe',
      params: { kinds: ['flow_opened'] },
    });
    const req = latest().requests('state.get')[0] as { id: number };
    latest().reply({ jsonrpc: '2.0', id: req.id, result: { mode: 'rule', selectors: {}, components: [] } });
    await expect(p).resolves.toMatchObject({ mode: 'rule' });
  });

  // What waits for the network is answered when it is done, after what was asked later.
  it('gives every answer to its request, in any order', async () => {
    const c = client();
    c.start();
    latest().open();
    const calls = ['one.example', 'two.example'].map((service) => c.call('insight.icon', { service }));
    for (const { id, params } of latest().requests('insight.icon').reverse()) {
      latest().reply({ jsonrpc: '2.0', id, result: { domain: (params as { service: string }).service } });
    }
    expect((await Promise.all(calls)).map((icon) => icon.domain)).toEqual(['one.example', 'two.example']);
  });

  it('rejects with the daemon error', async () => {
    const c = client();
    c.start();
    latest().open();
    const p = c.call('flows.close', { selection: { flow_id: 9 } });
    const req = latest().requests('flows.close')[0] as { id: number };
    latest().reply({ jsonrpc: '2.0', id: req.id, error: { code: ErrorCode.NotFound, message: 'flow 9' } });
    const e = await p.catch((x: unknown) => x);
    expect(e).toBeInstanceOf(RpcError);
    expect((e as RpcError).code).toBe(ErrorCode.NotFound);
  });

  it('times out requests without an answer', async () => {
    const c = client();
    c.start();
    latest().open();
    const p = c.call('stats.get');
    vi.advanceTimersByTime(1001);
    await expect(p).rejects.toMatchObject({ code: ErrorCode.Timeout });
  });

  it('delivers notifications, including batches', () => {
    const c = client();
    const seen: unknown[] = [];
    c.onEvent((u) => seen.push(u));
    c.start();
    latest().open();
    latest().reply([
      { jsonrpc: '2.0', method: 'events.notification', params: { event: { kind: 'warning', data: 'x' } } },
      { jsonrpc: '2.0', method: 'events.notification', params: { lost: 3 } },
    ]);
    expect(seen).toEqual([{ event: { kind: 'warning', data: 'x' } }, { lost: 3 }]);
  });

  it('fails in-flight calls on disconnect, reconnects with backoff and resubscribes', async () => {
    const c = client();
    const statuses: string[] = [];
    c.onStatus((s) => statuses.push(s));
    let opens = 0;
    c.onOpen(() => opens++);
    c.start();
    latest().open();
    const p = c.call('stats.get');
    latest().drop();
    await expect(p).rejects.toMatchObject({ code: ErrorCode.Disconnected });
    expect(c.status).toBe('retrying');
    vi.advanceTimersByTime(100);
    expect(sockets).toHaveLength(2);
    latest().drop(); // second attempt fails before opening
    vi.advanceTimersByTime(150);
    expect(sockets).toHaveLength(2);
    vi.advanceTimersByTime(60);
    expect(sockets).toHaveLength(3);
    latest().open();
    expect(latest().requests('events.subscribe')).toHaveLength(1);
    expect(opens).toBe(2);
    expect(statuses).toContain('connecting');
  });

  it('stops and reports unauthorized when the session is gone', async () => {
    const c = client({ stillAuthorized: async () => false });
    c.start();
    latest().drop();
    await vi.runOnlyPendingTimersAsync();
    expect(c.status).toBe('unauthorized');
    vi.advanceTimersByTime(10_000);
    expect(sockets).toHaveLength(1);
  });

  it('checks the session when the daemon closes an open connection for policy', async () => {
    let checked = 0;
    const c = client({
      stillAuthorized: async () => {
        checked++;
        return false;
      },
    });
    c.start();
    latest().open();
    latest().drop(1008);
    await vi.runOnlyPendingTimersAsync();
    expect(checked).toBe(1);
    expect(c.status).toBe('unauthorized');
  });

  it('subscribes to the kinds it is given, traffic and log included', () => {
    const c = client({ kinds: ['traffic', 'log', 'flow_opened'] });
    c.start();
    latest().open();
    expect(latest().requests('events.subscribe')[0]).toMatchObject({
      params: { kinds: ['traffic', 'log', 'flow_opened'] },
    });
  });

  it('stop closes the socket and fails pending calls', async () => {
    const c = client();
    c.start();
    latest().open();
    const p = c.call('stats.get');
    c.stop();
    await expect(p).rejects.toBeInstanceOf(RpcError);
    vi.advanceTimersByTime(10_000);
    expect(sockets).toHaveLength(1);
  });
});
