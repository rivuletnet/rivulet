import { tr } from '../locale';
// JSON-RPC 2.0 over a WebSocket: requests with timeouts, the event subscription and
// reconnection. The daemon speaks the same protocol on its Unix socket; the method
// catalogue and types come from crates/control/schema/control.json.
import type {
  ConfigView,
  EventKind,
  MethodName,
  Methods,
  RpcError as RpcErrorBody,
  RuntimeState,
  Update,
} from './schema.gen';
import { expanded } from '../groups';

/** Error codes the daemon uses beside the JSON-RPC standard ones (crates/control/src/error.rs). */
export const ErrorCode = {
  GenerationConflict: -32001,
  InvalidConfig: -32002,
  NotFound: -32003,
  Unsupported: -32004,
  MessageTooLarge: -32005,
  FileChanged: -32006,
  /** The account's operation level does not allow the method or change. */
  Forbidden: -32007,
  Unreachable: -32008,
  /** Raised locally when no response arrives in time. */
  Timeout: -1,
  /** Raised locally when the connection closes before the response. */
  Disconnected: -2,
} as const;

export class RpcError extends Error {
  readonly code: number;
  readonly data: unknown;
  constructor(body: RpcErrorBody) {
    super(body.message);
    this.name = 'RpcError';
    this.code = body.code;
    this.data = body.data;
  }
}

/** The part of the browser `WebSocket` the client uses, so tests can supply their own. */
export interface SocketLike {
  readonly readyState: number;
  send(data: string): void;
  close(code?: number, reason?: string): void;
  onopen: ((ev: unknown) => void) | null;
  onclose: ((ev: { code: number }) => void) | null;
  onerror: ((ev: unknown) => void) | null;
  onmessage: ((ev: { data: unknown }) => void) | null;
}

export type ConnectionStatus =
  /** Connecting for the first time, or again after a drop. */
  | 'connecting'
  | 'open'
  /** Waiting before the next attempt. */
  | 'retrying'
  /** The session is no longer valid; the user must sign in again. */
  | 'unauthorized'
  | 'stopped';

export interface RpcOptions {
  url: string;
  createSocket?: (url: string) => SocketLike;
  /** Per-request timeout. */
  timeoutMs?: number;
  /** First and longest delay between reconnection attempts. */
  retryMinMs?: number;
  retryMaxMs?: number;
  /**
   * Event kinds to subscribe to after every connect. Empty means every kind except the
   * high-volume `traffic` and `log`, which the daemon only sends when named.
   */
  kinds?: EventKind[];
  /**
   * Consulted after a connection attempt fails before opening. Returning false stops
   * reconnecting and reports `unauthorized`; the browser hides the HTTP status of a
   * refused WebSocket handshake, so the caller checks the session another way.
   */
  stillAuthorized?: () => Promise<boolean>;
  random?: () => number;
}

type Params<M extends MethodName> = Methods[M]['params'];
type Result<M extends MethodName> = Methods[M]['result'];
type ParamArgs<M extends MethodName> =
  Record<string, never> extends Params<M> ? [params?: Params<M>] : [params: Params<M>];

interface Pending {
  method: string;
  resolve: (v: unknown) => void;
  reject: (e: unknown) => void;
  timer: ReturnType<typeof setTimeout>;
  frame: string;
  sent: boolean;
}

const OPEN = 1;

/** Methods that wait for the network longer than others wait for an answer. */
const PATIENT: Partial<Record<MethodName, number>> = { 'diagnose.run': 45_000 };

export class RpcClient {
  private readonly opts: Required<Omit<RpcOptions, 'stillAuthorized'>> & Pick<RpcOptions, 'stillAuthorized'>;
  private socket: SocketLike | null = null;
  private nextId = 1;
  private readonly pending = new Map<number, Pending>();
  private readonly eventListeners = new Set<(u: Update) => void>();
  private readonly statusListeners = new Set<(s: ConnectionStatus) => void>();
  private readonly openListeners = new Set<() => void>();
  private retryTimer: ReturnType<typeof setTimeout> | null = null;
  private attempt = 0;
  private _status: ConnectionStatus = 'stopped';

  constructor(options: RpcOptions) {
    this.opts = {
      createSocket: (url) => new WebSocket(url) as unknown as SocketLike,
      timeoutMs: 15_000,
      retryMinMs: 500,
      retryMaxMs: 15_000,
      kinds: [],
      random: Math.random,
      ...options,
    };
  }

  get status(): ConnectionStatus {
    return this._status;
  }

  /** Consecutive failed attempts since the last open connection. */
  get attempts(): number {
    return this.attempt;
  }

  start(): void {
    if (this._status !== 'stopped' && this._status !== 'unauthorized') return;
    this.attempt = 0;
    this.connect();
  }

  stop(): void {
    this.setStatus('stopped');
    if (this.retryTimer) clearTimeout(this.retryTimer);
    this.retryTimer = null;
    const s = this.socket;
    this.socket = null;
    if (s) {
      s.onclose = null;
      s.close(1000);
    }
    this.failAll(tr('连接已关闭', 'Connection closed', 'Подключение закрыто'));
  }

  /** Calls a method. Calls made while disconnected wait for the connection, within the timeout. */
  call<M extends MethodName>(method: M, ...args: ParamArgs<M>): Promise<Result<M>> {
    const id = this.nextId++;
    const params = args[0] ?? {};
    const frame = JSON.stringify({ jsonrpc: '2.0', id, method, params });
    return new Promise<Result<M>>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(
          new RpcError({
            code: ErrorCode.Timeout,
            message: tr('$1 超时', '$1 timed out', 'Истекло время ожидания: $1', method),
          }),
        );
      }, PATIENT[method] ?? this.opts.timeoutMs);
      const p: Pending = {
        method,
        resolve: resolve as (v: unknown) => void,
        reject,
        timer,
        frame,
        sent: false,
      };
      this.pending.set(id, p);
      this.flush();
    });
  }

  /**
   * The configuration in effect. It comes in pages (`config.get`): one of a few thousand nodes
   * does not fit in a message.
   */
  async config(): Promise<ConfigView> {
    let text = '';
    let revision = '';
    let offset = 0;
    for (;;) {
      const page = await this.call('config.get', { offset });
      if (offset === 0) {
        text = '';
        revision = page.revision;
      } else if (page.revision !== revision) {
        // It changed in between.
        offset = 0;
        continue;
      }
      text += page.text;
      if (page.next == null) return JSON.parse(text) as ConfigView;
      offset = page.next;
    }
  }

  /** What runs, with every member of every group by its name. */
  async state(): Promise<RuntimeState> {
    return expanded(await this.call('state.get'));
  }

  onEvent(listener: (u: Update) => void): () => void {
    this.eventListeners.add(listener);
    return () => this.eventListeners.delete(listener);
  }

  onStatus(listener: (s: ConnectionStatus) => void): () => void {
    this.statusListeners.add(listener);
    return () => this.statusListeners.delete(listener);
  }

  /** Runs after every successful connect, including reconnects, once the subscription is sent. */
  onOpen(listener: () => void): () => void {
    this.openListeners.add(listener);
    return () => this.openListeners.delete(listener);
  }

  private setStatus(s: ConnectionStatus): void {
    if (this._status === s) return;
    this._status = s;
    for (const l of this.statusListeners) l(s);
  }

  private connect(): void {
    this.retryTimer = null;
    this.setStatus('connecting');
    let opened = false;
    let socket: SocketLike;
    try {
      socket = this.opts.createSocket(this.opts.url);
    } catch {
      this.scheduleRetry(false);
      return;
    }
    this.socket = socket;
    socket.onopen = () => {
      opened = true;
      this.attempt = 0;
      this.setStatus('open');
      this.sendRaw({
        jsonrpc: '2.0',
        id: this.nextId++,
        method: 'events.subscribe',
        params: this.opts.kinds.length ? { kinds: this.opts.kinds } : {},
      });
      this.flush();
      for (const l of this.openListeners) l();
    };
    socket.onmessage = (ev) => {
      if (typeof ev.data === 'string') this.receive(ev.data);
    };
    socket.onerror = () => {
      // `onclose` follows and handles the retry.
    };
    socket.onclose = (ev) => {
      if (this.socket !== socket) return;
      this.socket = null;
      // Requests already on the wire will never be answered by this connection.
      for (const [id, p] of this.pending) {
        if (p.sent) {
          clearTimeout(p.timer);
          this.pending.delete(id);
          p.reject(
            new RpcError({
              code: ErrorCode.Disconnected,
              message: tr('与内核的连接断开了', 'Disconnected from the core', 'Соединение с ядром потеряно'),
            }),
          );
        }
      }
      // 1008 (policy): the daemon ended the connection because the session did.
      this.scheduleRetry(opened && ev.code !== 1008);
    };
  }

  private scheduleRetry(wasOpen: boolean): void {
    if (this._status === 'stopped') return;
    this.attempt++;
    const check = wasOpen ? undefined : this.opts.stillAuthorized;
    const go = () => {
      const base = Math.min(this.opts.retryMaxMs, this.opts.retryMinMs * 2 ** Math.min(this.attempt - 1, 10));
      const delay = Math.round(base * (0.75 + 0.5 * this.opts.random()));
      this.setStatus('retrying');
      this.retryTimer = setTimeout(() => this.connect(), delay);
    };
    if (check) {
      check().then(
        (ok) => {
          if (this._status === 'stopped') return;
          if (ok) go();
          else {
            this.setStatus('unauthorized');
            this.failAll(tr('登录已失效', 'Session expired', 'Сеанс истёк'));
          }
        },
        () => go(),
      );
    } else go();
  }

  private flush(): void {
    const s = this.socket;
    if (!s || s.readyState !== OPEN || this._status !== 'open') return;
    for (const p of this.pending.values()) {
      if (!p.sent) {
        p.sent = true;
        s.send(p.frame);
      }
    }
  }

  private sendRaw(msg: unknown): void {
    this.socket?.send(JSON.stringify(msg));
  }

  private failAll(message: string): void {
    for (const [id, p] of this.pending) {
      clearTimeout(p.timer);
      this.pending.delete(id);
      p.reject(new RpcError({ code: ErrorCode.Disconnected, message }));
    }
  }

  private receive(text: string): void {
    let parsed: unknown;
    try {
      parsed = JSON.parse(text);
    } catch {
      return;
    }
    const messages = Array.isArray(parsed) ? parsed : [parsed];
    for (const m of messages) this.dispatch(m as Record<string, unknown>);
  }

  private dispatch(m: Record<string, unknown>): void {
    if (m.method === 'events.notification') {
      const update = m.params as Update;
      for (const l of this.eventListeners) l(update);
      return;
    }
    if (typeof m.id !== 'number') return;
    const p = this.pending.get(m.id);
    if (!p) return;
    this.pending.delete(m.id);
    clearTimeout(p.timer);
    if (m.error) p.reject(new RpcError(m.error as RpcErrorBody));
    else p.resolve(m.result);
  }
}
