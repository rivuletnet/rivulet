// Sign-in over HTTP, as crates/control/src/http.rs serves it. The daemon sets an HttpOnly,
// SameSite=Strict session cookie that the browser sends with the WebSocket handshake.
import type { Level } from './schema.gen';

export const ENDPOINTS = {
  session: 'api/session',
  login: 'api/login',
  logout: 'api/logout',
  socket: 'api/control',
} as const;

export interface Session {
  username: string;
  /** Highest operation level this account may use. */
  level: Level;
  /** When the session ends, Unix milliseconds. */
  expires_at_ms?: number;
}

export type LoginResult =
  | { ok: true; session: Session }
  | { ok: false; reason: 'credentials' }
  | { ok: false; reason: 'rate_limited'; retryAfterSeconds: number }
  | { ok: false; reason: 'origin' }
  | { ok: false; reason: 'network'; message: string };

function url(path: string): string {
  return new URL(path, document.baseURI).toString();
}

/** The WebSocket address next to the page, `ws:` or `wss:` to match it. */
export function socketUrl(): string {
  const u = new URL(ENDPOINTS.socket, document.baseURI);
  u.protocol = u.protocol === 'https:' ? 'wss:' : 'ws:';
  return u.toString();
}

/** The current session, or null when signed out. Network failures throw. */
export async function currentSession(): Promise<Session | null> {
  const res = await fetch(url(ENDPOINTS.session), { credentials: 'same-origin' });
  if (res.status === 401) return null;
  if (!res.ok) throw new Error(`HTTP ${res.status}`);
  return (await res.json()) as Session;
}

export async function login(username: string, password: string): Promise<LoginResult> {
  let res: Response;
  try {
    res = await fetch(url(ENDPOINTS.login), {
      method: 'POST',
      credentials: 'same-origin',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ username, password }),
    });
  } catch (e) {
    return { ok: false, reason: 'network', message: e instanceof Error ? e.message : String(e) };
  }
  if (res.ok) return { ok: true, session: (await res.json()) as Session };
  if (res.status === 429) {
    const after = Number(res.headers.get('retry-after'));
    return {
      ok: false,
      reason: 'rate_limited',
      retryAfterSeconds: Number.isFinite(after) && after > 0 ? after : 30,
    };
  }
  if (res.status === 401) return { ok: false, reason: 'credentials' };
  // The daemon refuses sign-ins from a page served by another origin.
  if (res.status === 403) return { ok: false, reason: 'origin' };
  return { ok: false, reason: 'network', message: `HTTP ${res.status}` };
}

export async function logout(): Promise<void> {
  await fetch(url(ENDPOINTS.logout), { method: 'POST', credentials: 'same-origin' }).catch(() => undefined);
}

const ORDER: Level[] = ['read_only', 'test_traffic', 'modify_state', 'destructive'];

/** Whether an account limited to `max` may call a method that needs `needed`. */
export function allows(max: Level, needed: Level): boolean {
  return ORDER.indexOf(max) >= ORDER.indexOf(needed);
}
