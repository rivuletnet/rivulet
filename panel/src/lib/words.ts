// The words the panel shows for the concepts the text table names (`apps/text.toml`): one
// name per concept, from the generated table, so labels, titles and sentences agree.
import * as text from './text.gen';

const w = (family: Readonly<Record<string, string>>, key: string): string => family[key] ?? key;

export const WORDS = {
  app: w(text.objectKind, 'app'),
  node: w(text.objectKind, 'node'),
  group: w(text.objectKind, 'group'),
  ruleSet: w(text.objectKind, 'rule_set'),
  subscription: w(text.objectKind, 'subscription'),
  endpoint: w(text.objectKind, 'endpoint'),
  device: w(text.objectKind, 'device'),
  network: w(text.objectKind, 'network'),
  insecure: w(text.word, 'insecure'),
  rule: w(text.word, 'mode.rule'),
  global: w(text.word, 'mode.global'),
  direct: w(text.word, 'mode.direct'),
  upload: w(text.word, 'side.upload'),
  download: w(text.word, 'side.download'),
  off: w(text.word, 'switch.off'),
  running: w(text.word, 'tailscale_state.running'),
  systemProxy: w(text.word, 'capture_way.system_proxy'),
  overlays: w(text.word, 'state_store.overlays'),
  timeline: w(text.word, 'state_store.timeline'),
  attention: w(text.word, 'state_store.attention'),
  latencyTest: w(text.word, 'group_switch_reason.probe'),
  traffic: text.fill(w(text.event, 'traffic'), {}),
  login: w(text.button, 'login'),
  passing: w(text.level, 'passing'),
  expired: w(text.conclusionEnd, 'expired'),
  added: w(text.reason, 'component.added'),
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
