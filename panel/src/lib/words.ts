// The words the panel shows for the concepts the text table names (`apps/text.toml`): one
// name per concept, from the generated table, so labels, titles and sentences agree.
import { tr } from './locale.ts';
import * as text from './text.ts';

const w = (family: Readonly<Record<string, string>>, key: string): string => family[key] ?? key;

export const WORDS = {
  get app() {
    return w(text.objectKind, 'app');
  },
  get node() {
    return w(text.objectKind, 'node');
  },
  get group() {
    return w(text.objectKind, 'group');
  },
  get ruleSet() {
    return w(text.objectKind, 'rule_set');
  },
  get subscription() {
    return w(text.objectKind, 'subscription');
  },
  get endpoint() {
    return w(text.objectKind, 'endpoint');
  },
  get device() {
    return w(text.objectKind, 'device');
  },
  get network() {
    return w(text.objectKind, 'network');
  },
  get insecure() {
    return w(text.word, 'insecure');
  },
  get rule() {
    return w(text.word, 'mode.rule');
  },
  get global() {
    return w(text.word, 'mode.global');
  },
  get direct() {
    return w(text.word, 'mode.direct');
  },
  get upload() {
    return w(text.word, 'side.upload');
  },
  get download() {
    return w(text.word, 'side.download');
  },
  get off() {
    return w(text.word, 'switch.off');
  },
  get running() {
    return w(text.word, 'tailscale_state.running');
  },
  get systemProxy() {
    return w(text.word, 'capture_way.system_proxy');
  },
  get overlays() {
    return w(text.word, 'state_store.overlays');
  },
  get timeline() {
    return w(text.word, 'state_store.timeline');
  },
  get attention() {
    return w(text.word, 'state_store.attention');
  },
  get latencyTest() {
    return tr(w(text.word, 'group_switch_reason.probe'), 'Latency test', 'Проверка задержки');
  },
  get customize() {
    return tr(w(text.message, 'customize'), 'Switch to custom…', 'Настроить вручную…');
  },
  get traffic() {
    return text.fill(w(text.event, 'traffic'), {});
  },
  get login() {
    return w(text.button, 'login');
  },
  get passing() {
    return w(text.level, 'passing');
  },
  get expired() {
    return w(text.conclusionEnd, 'expired');
  },
  get added() {
    return w(text.reason, 'component.added');
  },
} as const;

/** A reason code's phrase with nothing filled in: `出站拒绝`. */
export const bare = (code: string): string => text.fill(w(text.reason, code), {});

/** A Tailscale login state. */
export const tailscaleState = (state: string): string => w(text.word, `tailscale_state.${state}`);

/** A latency test's stage: `解析`, `握手`, `请求`. */
export const latencyStage = (stage: string): string => w(text.word, `latency_stage.${stage}`);

/** `第 3 行` of a configuration. */
export const lineNumber = (n: number): string => text.fill(w(text.word, 'line'), { line: String(n) });

/** `第 3 条`: a rule by its 1-based number, in the table's words. */
export const ruleNumber = (n: number): string =>
  text
    .fill(w(text.reason, 'dns.rule_selected'), { rule_number: String(n) })
    .split(' · ')
    .at(-1) ?? String(n);
