// A simulated Tailscale endpoint for the mock kernel: it starts needing login, is
// "approved" a few seconds after `tailscale.login`, then reports a tailnet whose peers
// come and go. Placeholder names and documentation addresses only.
import type {
  TaildropFile,
  TailscalePeer,
  TailscalePingResult,
  TailscalePingType,
  TailscaleStatus,
} from '../src/lib/api/schema.gen.ts';
import { hash } from './telemetry.ts';

const SUFFIX = 'example.ts.net';
const HOUR = 3600_000;

type PeerSeed = Omit<TailscalePeer, 'id' | 'name' | 'subnets_accepted' | 'addresses'> & { n: number };

const PEERS: PeerSeed[] = [
  {
    n: 2,
    hostname: 'nas',
    os: 'linux',
    online: true,
    path: 'relay',
    relay: 'hkg',
    exit_node: false,
    subnets: ['192.168.50.0/24'],
    tags: ['tag:server'],
  },
  {
    n: 3,
    hostname: 'studio-mac',
    os: 'macOS',
    online: true,
    path: 'direct',
    relay: 'tyo',
    direct_address: '192.168.1.23:41641',
    exit_node: false,
  },
  { n: 4, hostname: 'phone', os: 'iOS', online: true, path: 'idle', exit_node: false },
  {
    n: 5,
    hostname: 'home-router',
    os: 'linux',
    online: true,
    path: 'relay',
    relay: 'tyo',
    exit_node: true,
    subnets: ['10.10.0.0/16', '192.168.1.0/24'],
    tags: ['tag:router'],
  },
  {
    n: 6,
    hostname: 'build-01',
    os: 'linux',
    online: true,
    path: 'idle',
    exit_node: false,
    tags: ['tag:ci', 'tag:server'],
  },
  { n: 7, hostname: 'media-box', os: 'linux', online: true, path: 'idle', exit_node: false },
  { n: 8, hostname: 'old-laptop', os: 'windows', online: false, path: 'idle', exit_node: false },
  { n: 9, hostname: 'tablet', os: 'android', online: false, path: 'idle', exit_node: false },
  {
    n: 10,
    hostname: 'vps-sg',
    os: 'linux',
    online: true,
    path: 'relay',
    relay: 'sin',
    exit_node: true,
    tags: ['tag:exit'],
  },
  { n: 11, hostname: 'printer-bridge', os: 'linux', online: null, path: 'idle', exit_node: false },
];

export interface MockTailscaleOptions {
  tag: string;
  now: () => number;
  /** Start logged in rather than waiting for approval. */
  /** The state to start in; `needs_login` by default. */
  start?: 'needs_login' | 'needs_approval' | 'running';
}

export class MockTailscale {
  readonly tag: string;
  private readonly now: () => number;
  private state: TailscaleStatus['state'];
  private approveAt: number | null = null;
  private registerAt: number | null = null;
  private readonly started: number;
  /** The exit node chosen with `tailscale.set_exit_node`; the mock's setting names none. */
  private chosenExit: string | null = null;
  /** Whether `tailscale.set_exit_node` chose none. */
  private exitOff = false;

  constructor(options: MockTailscaleOptions) {
    this.tag = options.tag;
    this.now = options.now;
    this.started = this.now();
    this.state = options.start ?? 'needs_login';
    // Waiting for an admin from the start: approved a while later.
    if (this.state === 'needs_approval') this.approveAt = this.now() + 60_000;
  }

  /** Files waiting in the inbox. */
  readonly waiting: TaildropFile[] = [
    { name: 'ts', filename: 'IMG_2041.HEIC', size: 2_480_113, received_ms: Date.now() - 300_000 },
    { name: 'ts', filename: '会议记录.pdf', size: 184_220, received_ms: Date.now() - 60_000 },
  ];

  status(): TailscaleStatus {
    if (this.state !== 'running') {
      return {
        name: this.tag,
        state: this.state,
        login_url:
          this.state === 'needs_login' ? 'https://headscale.example.com/register/nodekey:5f2c0e7a91b3' : null,
        error: null,
        peers: [],
      };
    }
    const t = this.now();
    const tick = Math.floor(t / 15_000);
    return {
      name: this.tag,
      state: 'running',
      error: null,
      home_relay: 'tyo',
      magic_dns_suffix: SUFFIX,
      node: {
        hostname: 'sandbox-mac',
        name: `sandbox-mac.${SUFFIX}`,
        addresses: ['100.64.0.1', 'fd7a:115c:a1e0::1'],
        user: 'admin@example.com',
        key_expiry_ms: this.started + 150 * 24 * HOUR,
      },
      // Two files a phone sent wait for the app or the command line.
      taildrop: { enabled: true, waiting: this.waiting.length, to_directory: false },
      // The home router maps the direct port with UPnP.
      port_mapping: {
        upnp: true,
        nat_pmp: false,
        pcp: false,
        protocol: 'upnp',
        external_address: '203.0.113.10:41641',
      },
      exit_node_off: this.exitOff,
      exit_node: this.chosenExit
        ? {
            selector: this.chosenExit,
            peer: this.exitPeer()?.hostname ? `${this.exitPeer()?.hostname}.${SUFFIX}` : null,
            usable: this.exitPeer() !== undefined,
            problem: this.exitPeer() ? null : 'no such peer',
            allow_lan_access: false,
            chosen: true,
          }
        : null,
      peers: PEERS.map((p) => {
        // Peers that idle start relaying now and then, as traffic comes and goes.
        const busy = p.online && hash(p.n * 31 + tick) > 0.6;
        const path = p.path === 'idle' && busy ? 'relay' : p.path;
        const { n, ...rest } = p;
        return {
          ...rest,
          id: `n${n}`,
          name: `${p.hostname}.${SUFFIX}`,
          addresses: [`100.64.0.${n}`, `fd7a:115c:a1e0::${n}`],
          path,
          relay: path === 'relay' ? (p.relay ?? 'tyo') : null,
          subnets: p.subnets ?? [],
          subnets_accepted: true,
          tags: p.tags ?? [],
          // A few milliseconds across the LAN, wobbling a little.
          latency_ms: path === 'direct' ? Math.round((2 + hash(n + tick) * 3) * 1000) / 1000 : null,
          exit_node_in_use: this.exitPeer()?.n === n,
          last_seen_ms: p.online === false ? t - (n === 8 ? 3 * 24 * HOUR : 2 * HOUR) : null,
        };
      }),
    };
  }

  private exitPeer(): PeerSeed | undefined {
    const chosen = this.chosenExit;
    if (!chosen) return undefined;
    return PEERS.find(
      (p) =>
        p.exit_node &&
        (p.hostname === chosen || `${p.hostname}.${SUFFIX}` === chosen || `100.64.0.${p.n}` === chosen),
    );
  }

  /** Chooses the exit node (`null` drops the choice). */
  setExitNode(node: string | null, off = false): TailscaleStatus {
    this.chosenExit = off ? null : node?.trim() || null;
    this.exitOff = off;
    return this.status();
  }

  /** One ping of a peer: a few milliseconds, direct or over the peer's relay. */
  ping(peer: string, type: TailscalePingType | null | undefined): TailscalePingResult | null {
    const seed = PEERS.find(
      (p) =>
        p.online && (p.hostname === peer || `${p.hostname}.${SUFFIX}` === peer || `100.64.0.${p.n}` === peer),
    );
    if (!seed) return null;
    const direct = seed.path === 'direct';
    return {
      peer: `${seed.hostname}.${SUFFIX}`,
      ip: `100.64.0.${seed.n}`,
      node_ip: `100.64.0.${seed.n}`,
      latency_ms: Math.round((direct ? 2 : 38) + hash(seed.n + this.now()) * 4),
      direct_address: (type ?? 'disco') === 'disco' && direct ? (seed.direct_address ?? null) : null,
      relay: (type ?? 'disco') === 'disco' && !direct ? (seed.relay ?? 'tyo') : null,
      peerapi_port: type === 'tsmp' || type === 'peerapi' ? 41000 + seed.n : null,
    };
  }

  /** Asks to log in: approval arrives a few seconds later, as if someone opened the link. */
  login(): TailscaleStatus {
    // Logging in registers the node; the tailnet then wants an admin's approval, which
    // comes a few seconds later.
    if (this.state === 'needs_login' && this.approveAt === null) {
      this.registerAt = this.now() + 1500;
      this.approveAt = this.now() + 6000;
    }
    return this.status();
  }

  /** Advances time; returns true when the status changed enough to announce. */
  tick(): boolean {
    if (this.registerAt !== null && this.now() >= this.registerAt) {
      this.registerAt = null;
      this.state = 'needs_approval';
      return true;
    }
    if (this.approveAt !== null && this.now() >= this.approveAt) {
      this.approveAt = null;
      this.state = 'running';
      return true;
    }
    return this.state === 'running' && Math.floor(this.now() / 1000) % 15 === 0;
  }
}
