import { tr } from './locale';
// Labels and summaries for Tailscale endpoints and their peers.
import type {
  Reason,
  TaildropStatus,
  TailscalePeer,
  TailscaleState,
  TailscaleStatus,
  TailscaleStatusUpdate,
} from './api/schema.gen';
import type { DotTone } from './components/Dot.svelte';
import { bare, tailscaleState, WORDS } from './words';

export const STATE_LABELS: Record<TailscaleState, string> = {
  starting: tailscaleState('starting'),
  needs_login: tailscaleState('needs_login'),
  needs_approval: tr('等待管理员批准', 'Awaiting admin approval', 'Ожидается одобрение'),
  running: tailscaleState('running'),
};

export type Tone = 'neutral' | 'ok' | 'overlay' | 'danger';

/** Running is fine, waiting for login needs the user, an error outranks both. */
export function stateTone(s: TailscaleStatus): Tone {
  if (s.error) return 'danger';
  if (s.state === 'running') return 'ok';
  // Both wait on a person: whoever opens the link, or the tailnet's admin.
  return s.state === 'needs_login' || s.state === 'needs_approval' ? 'overlay' : 'neutral';
}

export function dotTone(t: Tone): DotTone {
  return t === 'neutral' ? 'muted' : t;
}

/** The category of an error such as `control: connection refused`, or the whole text. */
export function errorCategory(error: string): string {
  const i = error.indexOf(':');
  return i > 0 ? error.slice(0, i) : error;
}

const ERROR_LABELS: Record<string, string> = {
  control: tr('连不上控制服务器', 'Cannot reach control server', 'Нет связи с сервером управления'),
  relay: tr('DERP 中继出错', 'DERP relay error', 'Ошибка ретранслятора DERP'),
  state: tr('状态目录出错', 'State directory error', 'Ошибка каталога состояния'),
  config: tr('配置有误', 'Invalid configuration', 'Ошибка конфигурации'),
};

export function errorLabel(error: string): string {
  return ERROR_LABELS[errorCategory(error)] ?? errorCategory(error);
}

export function wakeRelayLabel(reason: Reason): string {
  const { region, elapsed_ms } = reason.params;
  return [
    bare(reason.code),
    typeof region === 'number' && `DERP ${region}`,
    typeof elapsed_ms === 'number' && `${elapsed_ms} ${tr('ms', 'ms', 'мс')}`,
  ]
    .filter(Boolean)
    .join(' · ');
}

/** `中继 · tyo`, `直连`, `空闲`. */
export function pathLabel(p: TailscalePeer): string {
  if (p.path === 'direct') return WORDS.direct;
  if (p.path === 'relay')
    return p.relay
      ? tr('中继 · $1', 'Relay · $1', 'Ретранслятор · $1', p.relay)
      : tr('中继', 'Relay', 'Ретранслятор');
  return tr('空闲', 'Idle', 'Простой');
}

export function peerTone(p: TailscalePeer): DotTone {
  return p.online ? 'ok' : 'muted';
}

/** Online peers first, then by name, as the list shows them. */
export function sortPeers(peers: readonly TailscalePeer[]): TailscalePeer[] {
  return [...peers].sort((a, b) => Number(!!b.online) - Number(!!a.online) || a.name.localeCompare(b.name));
}

export function matchesPeer(p: TailscalePeer, query: string): boolean {
  const q = query.trim().toLowerCase();
  if (!q) return true;
  return [
    p.hostname,
    p.name,
    p.os ?? '',
    ...p.addresses,
    ...(p.subnets ?? []),
    ...(p.tags ?? []),
    p.relay ?? '',
  ].some((f) => f.toLowerCase().includes(q));
}

/** The MagicDNS name without the tailnet suffix, which the page shows once. */
export function shortName(name: string, suffix: string | null | undefined): string {
  return suffix && name.endsWith(`.${suffix}`) ? name.slice(0, -suffix.length - 1) : name;
}

export interface Summary {
  endpoints: number;
  /** The state that needs attention most across endpoints. */
  tone: Tone;
  label: string;
  online: number;
  peers: number;
  /** Whether any endpoint is logged in; peer counts mean nothing before that. */
  running: boolean;
}

export function summarize(statuses: readonly TailscaleStatus[]): Summary | null {
  if (statuses.length === 0) return null;
  const order: Tone[] = ['danger', 'overlay', 'neutral', 'ok'];
  const worst = [...statuses].sort((a, b) => order.indexOf(stateTone(a)) - order.indexOf(stateTone(b)))[0];
  const peers = statuses.flatMap((s) => s.peers ?? []);
  const tone = worst ? stateTone(worst) : 'neutral';
  return {
    endpoints: statuses.length,
    tone,
    label: worst ? (worst.error ? errorLabel(worst.error) : STATE_LABELS[worst.state]) : '',
    online: peers.filter((p) => p.online).length,
    peers: peers.length,
    running: statuses.some((s) => s.state === 'running'),
  };
}

/** Applies a `tailscale_status` event to the endpoint's last known state: top-level
 * fields as they are, the peers replaced when the event lists them all, merged by `id`
 * otherwise. */
export function applyUpdate(
  previous: TailscaleStatus | undefined,
  update: TailscaleStatusUpdate,
): TailscaleStatus {
  const { complete, removed, peers: changed, ...top } = update;
  if (complete || !previous) return { ...top, peers: changed ?? [] };
  const gone = new Set(removed ?? []);
  const byId = new Map((previous.peers ?? []).filter((p) => !gone.has(p.id)).map((p) => [p.id, p]));
  for (const p of changed ?? []) byId.set(p.id, p);
  return { ...top, peers: [...byId.values()].sort((a, b) => a.name.localeCompare(b.name)) };
}

/** The endpoint's Taildrop state in one line. The panel does not move files: files
 * waiting in the inbox are taken by the macOS app or `rivulet tailscale file get`. */
export function taildropLine(t: TaildropStatus): string {
  if (!t.enabled)
    return tr(
      'tailnet 没有为这台设备开启文件共享',
      'File sharing is disabled for this device on the tailnet',
      'Обмен файлами в сети tailnet для этого устройства выключен',
    );
  if (t.to_directory)
    return tr(
      '收到的文件直接放进 taildrop_directory',
      'Incoming files are saved directly to taildrop_directory',
      'Входящие файлы сохраняются в taildrop_directory',
    );
  if (t.waiting > 0)
    return tr(
      '收件箱里有 $1 个文件，用 App 或 rivulet tailscale file get <目录> 取走',
      'Inbox files: $1. Retrieve them in the app or run rivulet tailscale file get <directory>',
      'Файлов во входящих: $1. Заберите их в приложении или выполните rivulet tailscale file get <каталог>',
      t.waiting,
    );
  return tr('收件箱是空的', 'Inbox empty', 'Входящих файлов нет');
}
