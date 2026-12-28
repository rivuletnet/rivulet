// Vite plugin for `npm run dev`: sign-in endpoints and the JSON-RPC WebSocket, backed by
// the mock kernel, so the panel runs without a daemon.
import { randomBytes } from 'node:crypto';
import type { IncomingMessage, ServerResponse } from 'node:http';
import type { Duplex } from 'node:stream';
import type { Plugin } from 'vite';
import { WebSocketServer, type WebSocket } from 'ws';
import type { EventKind, Level } from '../src/lib/api/schema.gen.ts';
import { METHOD_LEVELS } from '../src/lib/api/schema.gen.ts';
import { MockKernel, MockRpcError, accepts } from './kernel.ts';

/** Placeholder accounts of the mock kernel. */
export const MOCK_ACCOUNTS: Record<string, { password: string; level: Level }> = {
  admin: { password: 'admin', level: 'destructive' },
  viewer: { password: 'viewer', level: 'read_only' },
};

const COOKIE = 'rivulet_session';
const ORDER: Level[] = ['read_only', 'test_traffic', 'modify_state', 'destructive'];

interface Session {
  username: string;
  level: Level;
  expires: number;
}

function cookie(req: IncomingMessage): string | null {
  const header = req.headers.cookie ?? '';
  for (const part of header.split(';')) {
    const [k, v] = part.trim().split('=');
    if (k === COOKIE && v) return v;
  }
  return null;
}

function json(
  res: ServerResponse,
  status: number,
  body: unknown,
  headers: Record<string, string> = {},
): void {
  res.writeHead(status, { 'content-type': 'application/json', ...headers });
  res.end(JSON.stringify(body));
}

async function body(req: IncomingMessage): Promise<unknown> {
  const chunks: Buffer[] = [];
  for await (const c of req) chunks.push(c as Buffer);
  try {
    return JSON.parse(Buffer.concat(chunks).toString('utf8'));
  } catch {
    return null;
  }
}

/** Removes `login_url` from Tailscale statuses anywhere in a value. */
function hideLoginUrls(v: unknown): unknown {
  if (Array.isArray(v)) return v.map(hideLoginUrls);
  if (v && typeof v === 'object') {
    const o = { ...(v as Record<string, unknown>) };
    if ('login_url' in o) o.login_url = null;
    for (const k of Object.keys(o)) if (k !== 'login_url') o[k] = hideLoginUrls(o[k]);
    return o;
  }
  return v;
}

export function mockKernel(): Plugin {
  // RIVULET_MOCK_TAILSCALE=running (or needs_approval) starts the Tailscale endpoint there.
  const start = process.env.RIVULET_MOCK_TAILSCALE;
  // RIVULET_MOCK_CAPTURE=drift: the system proxy was changed behind Rivulet's back.
  // RIVULET_MOCK_MANAGED=1: the configuration follows a provider.
  const kernel = new MockKernel({
    tailscale: start === 'running' || start === 'needs_approval' ? start : 'needs_login',
    capture: process.env.RIVULET_MOCK_CAPTURE === 'drift' ? 'drift' : undefined,
    managed: !!process.env.RIVULET_MOCK_MANAGED,
    // RIVULET_MOCK_CONCLUSIONS=fixture: the cross-client sample of conclusions.
    conclusions: process.env.RIVULET_MOCK_CONCLUSIONS === 'fixture' ? 'fixture' : undefined,
    // RIVULET_MOCK_CONNECTIONS=1500: how many connections; 0 for a few to example names.
    connections: Number(process.env.RIVULET_MOCK_CONNECTIONS ?? 200),
  });
  const sessions = new Map<string, Session>();
  const failures: number[] = [];
  const wss = new WebSocketServer({ noServer: true, maxPayload: 1024 * 1024 });
  const ticker = setInterval(() => kernel.tick(), 1000);
  ticker.unref();

  const session = (req: IncomingMessage): Session | null => {
    const id = cookie(req);
    const s = id ? sessions.get(id) : undefined;
    if (!s || s.expires < Date.now()) return null;
    return s;
  };

  const serve = (ws: WebSocket, s: Session) => {
    let kinds: EventKind[] | null = null;
    // Accounts below `modify_state` never see a login URL.
    const mayLogin = ORDER.indexOf(s.level) >= ORDER.indexOf('modify_state');
    const redact = <T>(v: T): T => (mayLogin ? v : (hideLoginUrls(v) as T));
    const off = kernel.onEvent((event) => {
      if (kinds === null || !accepts(kinds, event)) return;
      ws.send(
        JSON.stringify({ jsonrpc: '2.0', method: 'events.notification', params: { event: redact(event) } }),
      );
    });
    ws.on('close', off);
    ws.on('message', async (raw) => {
      let msg: { id?: number | string | null; method?: string; params?: unknown };
      try {
        msg = JSON.parse(String(raw));
      } catch {
        ws.send(
          JSON.stringify({ jsonrpc: '2.0', id: null, error: { code: -32700, message: 'Parse error' } }),
        );
        return;
      }
      const id = msg.id ?? null;
      const method = msg.method as keyof typeof METHOD_LEVELS;
      const reply = (payload: object) => {
        if (msg.id !== undefined) ws.send(JSON.stringify({ jsonrpc: '2.0', id, ...payload }));
      };
      if (!(method in METHOD_LEVELS)) {
        reply({ error: { code: -32601, message: 'Method not found' } });
        return;
      }
      // `route.explain` allowed to resolve generates test traffic.
      const needed =
        method === 'route.explain' && (msg.params as { resolve?: boolean } | undefined)?.resolve
          ? 'test_traffic'
          : METHOD_LEVELS[method];
      if (ORDER.indexOf(s.level) < ORDER.indexOf(needed)) {
        reply({
          error: { code: -32007, message: `operation level ${needed} is not allowed` },
        });
        return;
      }
      if (method === 'events.subscribe') {
        kinds = ((msg.params as { kinds?: EventKind[] } | undefined)?.kinds ?? []) as EventKind[];
        reply({ result: {} });
        return;
      }
      try {
        // Some methods (latency tests) answer later.
        const result = redact(await kernel.handle(method, (msg.params ?? {}) as never, s.username));
        // A little latency, as over a real network.
        setTimeout(() => reply({ result }), 15 + Math.random() * 40);
      } catch (e) {
        if (e instanceof MockRpcError) reply({ error: { code: e.code, message: e.message, data: e.data } });
        else reply({ error: { code: -32603, message: e instanceof Error ? e.message : String(e) } });
      }
    });
  };

  return {
    name: 'rivulet-mock-kernel',
    configureServer(server) {
      server.middlewares.use(async (req, res, next) => {
        const path = (req.url ?? '').split('?')[0];
        if (path === '/api/session' && req.method === 'GET') {
          const s = session(req);
          if (!s) return json(res, 401, { error: 'unauthorized' });
          return json(res, 200, { username: s.username, level: s.level, expires_at_ms: s.expires });
        }
        if (path === '/api/login' && req.method === 'POST') {
          const now = Date.now();
          while (failures.length && (failures[0] as number) < now - 60_000) failures.shift();
          if (failures.length >= 5) {
            const wait = Math.ceil(((failures[0] as number) + 60_000 - now) / 1000);
            return json(res, 429, { error: 'too many attempts' }, { 'retry-after': String(wait) });
          }
          const b = (await body(req)) as { username?: string; password?: string } | null;
          const account = b?.username ? MOCK_ACCOUNTS[b.username] : undefined;
          if (!account || account.password !== b?.password) {
            failures.push(now);
            return json(res, 401, { error: 'invalid credentials' });
          }
          const id = randomBytes(24).toString('base64url');
          const s = { username: b.username as string, level: account.level, expires: now + 12 * 3600_000 };
          sessions.set(id, s);
          return json(
            res,
            200,
            { username: s.username, level: s.level, expires_at_ms: s.expires },
            { 'set-cookie': `${COOKIE}=${id}; Path=/; HttpOnly; SameSite=Strict; Max-Age=43200` },
          );
        }
        if (path === '/api/logout' && req.method === 'POST') {
          const id = cookie(req);
          if (id) sessions.delete(id);
          return json(
            res,
            200,
            {},
            { 'set-cookie': `${COOKIE}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0` },
          );
        }
        next();
      });
      server.httpServer?.on('upgrade', (req: IncomingMessage, socket: Duplex, head: Buffer) => {
        if ((req.url ?? '').split('?')[0] !== '/api/control') return;
        const s = session(req);
        const origin = req.headers.origin;
        if (!s || (origin && new URL(origin).host !== req.headers.host)) {
          socket.end('HTTP/1.1 401 Unauthorized\r\nConnection: close\r\n\r\n');
          return;
        }
        wss.handleUpgrade(req, socket, head, (ws) => serve(ws, s));
      });
    },
  };
}
