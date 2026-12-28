import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import type {
  AttentionItem,
  ConfigProblem,
  ControlProblem,
  Event,
  Lifecycle,
  LogEntry,
  LogLevel,
  PathObservation,
  ResourceProblem,
  RoutesChangeKind,
  RoutingProblem,
  StateProblemKind,
  StateStore,
  SystemProblem,
} from './api/schema.gen';
import {
  copyText,
  dayRows,
  dayTitle,
  detailFields,
  eventText,
  fold,
  linkHref,
  logEvent,
  logText,
  rawLine,
  REJECT_CAUSES,
  render,
  storeWord,
  stamp,
  type LogEvent,
} from './log-events';

const observation = (fact: PathObservation['fact'], path: PathObservation['path']): PathObservation => ({
  id: 1,
  evidence: 2,
  fact,
  path,
  started_ms: 0,
});

let seq = 0;
const line = (event: LogEntry['event'], time_ms = 0, level: LogLevel = 'info'): LogEntry => ({
  seq: ++seq,
  time_ms,
  level,
  message: 'kernel text',
  event,
});

const direct = { kind: 'direct', network: 1 } as const;
const node = { kind: 'node', instance: 1, tag: 'hk' } as const;
const route = { outbound: '香港 01', rule: null };
const reason = { code: null, params: null };
const ATTENTION = {
  key: 'node_down:hk',
  level: 'connectivity',
  conclusion_level: 'needs_you',
  since_ms: 1,
  updated_ms: 1,
  text: 'conclusion.node_down',
  kind: 'node_down',
  data: { outbound: 'hk', group: 'proxy', stage: 'tls', failures: 4, window_ms: 12_000 },
};

const CONCLUSION = {
  key: 'mtu_blackhole:network:home',
  kind: 'mtu_blackhole',
  object: { kind: 'network', name: 'home' },
  level: 'handled',
  scope: 'local_network',
  evidence: { count: 2, first_ms: 1, last_ms: 2 },
  action: 'clamp_segments',
  text: 'conclusion.mtu_blackhole',
  since_ms: 1,
};

// One of each: keyed by every kind, so a new kind fails the type check until it has a sample.
const EVENTS: { readonly [K in Event['kind']]: unknown } = {
  fakeip_changed: { code: 'dns.fakeip_range_changed', params: {} },
  flow_opened: {
    id: 7,
    network: 'tcp',
    inbound: 'tun',
    source: '10.0.0.2:5000',
    destination: 'example.com:443',
    route,
  },
  flow_closed: { id: 7, reason: 'eof', route, uploaded_bytes: 1024, downloaded_bytes: 2048, error: null },
  flow_rejected: {
    id: 8,
    network: 'udp',
    inbound: 'tun',
    source: '10.0.0.2:5000',
    destination: 'ads.example:443',
    cause: 'rule',
    reason: 'rule 2',
    method: 'reject',
  },
  config_applied: { generation: 44, actor: 'macOS App', source: 'write' },
  profile_changed: { name: '公司' },
  profile_list_changed: {},
  agent_changes: [],
  link_changed: { devices: [] },
  link_viewed: { device: 'k1', name: '书房的 Mac', viewer: 'rivulet flows list' },
  follow_changed: {
    name: '日常',
    state: 'refused',
    source: { device: 'k1', device_name: '书房的 Mac', profile: '日常' },
    problem: { error: 'no such file', code: 'follow.file_missing', params: { path: 'ads.txt' } },
  },
  component_error: {
    name: '香港 01',
    target: 'video.example.com:443',
    category: 'timeout',
    message: 'timeout',
  },
  component_rebuilt: { kind: 'outbound', name: '香港 01', reason: 'options changed', ...reason },
  selector_changed: { group: '节点选择', member: '东京 01' },
  group_switched: {
    group: '自动选择',
    network: 'udp',
    member: '东京 01',
    previous: '香港 01',
    reason: 'failure',
  },
  latency_tested: {
    outbound: '东京 01',
    url: 'https://cp.cloudflare.com',
    tested_at_ms: 0,
    cold_ms: 180,
    unified_ms: 90,
  },
  rule_set_updated: 'geosite-cn',
  rule_set_failed: { name: 'geosite-cn', error: 'HTTP 404', fallback: 'cache', ...reason },
  subscription_updated: { name: '机场', added: 3, removed: 1, renamed: 0 },
  subscription_failed: { name: '机场', error: 'HTTP 500', ...reason },
  managed_failed: { error: 'HTTP 500', ...reason },
  managed_pending: { reason: 'waiting for network', ...reason },
  mode_changed: { mode: 'global', previous: 'rule', actor: 'macOS App' },
  capture_changed: {
    status: {
      desired: { system_proxy: true, tun: false },
      actual: { system_proxy: true, tun: false },
      reason: null,
    },
    external: false,
  },
  overlay_added: { id: 6, actor: 'admin', created_at_ms: 0, note: '换端口', ops: [] },
  overlay_removed: { id: 6, actor: 'admin', created_at_ms: 0, note: null, ops: [] },
  overlay_expired: { id: 6, actor: null, created_at_ms: 0, note: null, ops: [] },
  overlay_invalidated: { overlay: { id: 6, ops: [] }, reason: 'target removed', ...reason },
  state_problem: { store: 'fakeip_mapping', problem: 'save_failed', error: 'disk full' },
  config_problem: { kind: 'files_not_reloaded', error: 'permission denied' },
  resource_problem: { kind: 'service_catalog_url', url: 'ftp://x', error: 'unsupported scheme' },
  routing_problem: { kind: 'flow_limit', limit: 1024 },
  system_problem: { kind: 'pf_reference_kept' },
  control_problem: { kind: 'plaintext', listen: '0.0.0.0:9090' },
  routes_changed: { change: 'reported' },
  socket_failed: { code: null, params: null },
  system_resumed: { slept_ms: 3_720_000, short_sleeps: 431 },
  network_changed: { network: { id: 'wifi-1', name: '家里 Wi-Fi' } },
  observation_added: observation({ kind: 'quic_unreachable' }, direct),
  observation_cleared: observation({ kind: 'ipv6_unreachable' }, node),
  memory_reclaimed: { freed_bytes: 8 * 1024 * 1024 },
  insight_finding_started: {
    network: 'wifi-1',
    cause: { kind: 'outbound', outbound: '香港 01' },
    states: ['slower'],
    slower_stages: ['tls'],
    failure_stages: [],
    evidence: [{}],
  },
  insight_finding_ended: { network: 'wifi-1', cause: null, states: [], evidence: [], ended: 'recovered' },
  attention_raised: ATTENTION,
  attention_updated: ATTENTION,
  attention_resolved: {
    key: 'node_down:hk',
    since_ms: 1,
    ended: 'recovered',
    ended_ms: 2,
    text: 'conclusion.node_down',
    kind: 'node_down',
    data: { outbound: 'hk', stage: 'tls', failures: 4, window_ms: 12_000 },
  },
  lifecycle: { kind: 'stopped' },
  tailscale_status: { name: 'ts', state: 'running', peers: [{}, {}], error: null },
  taildrop_received: { from: 'iPhone', filename: 'a.png', size: 2048 },
  taildrop_sending: { target: 'iPhone', filename: 'a.png', size: 2048, state: 'done', error: null },
  traffic: {},
  traffic_total: {},
  update_changed: {},
  log: {},
  network_named: { id: 'wifi-1', kind: 'wifi', name: '家里', name_source: 'user' },
  conclusion_started: CONCLUSION,
  conclusion_updated: CONCLUSION,
  conclusion_ended: { ...CONCLUSION, ended: 'recovered', ended_ms: 3 },
};

const STEPS: { readonly [K in Lifecycle['kind']]: Record<string, unknown> } = {
  started: { build: '0.1.0', generation: 3, config: '/etc/rivulet.yaml', control_socket: '/run/r.sock' },
  stopping: { signal: 'SIGTERM' },
  stopped: {},
  draining: { open: 4, timeout_s: 30 },
  closing_flows: { open: 2, cause: 'timeout' },
  took_over: {},
  handed_over: {},
  reload_ignored: {},
  reloading: { config: '/etc/rivulet.yaml' },
  reloaded: { generation: 5 },
  reload_failed: { cause: 'invalid', keeping: 4, config: '/etc/rivulet.yaml', error: 'line 3' },
  upgrade_starting: { binary: '/usr/local/bin/rivulet' },
  upgrade_spawned: { pid: 42 },
  upgrade_took_over: { build: '0.1.1', elapsed_ms: 120, draining: 3, tun: 1, drain_timeout_s: 30 },
  upgrade_failed: { error: 'exec failed' },
  control_stopped: { error: null },
  log_level_changed: { from: 'info', to: 'debug' },
  no_sleep_notification: { reason: 'no IOKit' },
  network_watch_limited: { error: 'no route socket' },
  handover_tun_missing: { inbound: 'tun-in' },
  handover_unconfirmed: { error: 'broken pipe' },
  upgrade_resumed: {},
  update_restarting: { error: 'versions differ' },
};

/** A sample of each kind and the line it reads as: `sentence` then `label：value` per field. */
type Samples<T extends { kind: string }> = {
  readonly [K in T['kind']]: readonly [Omit<Extract<T, { kind: K }>, 'kind'>, ...string[]];
};

const CONFIG_PROBLEMS: Samples<ConfigProblem> = {
  files_not_reloaded: [
    { error: 'permission denied' },
    '本地文件没能重新读取，沿用上一版',
    '错误：permission denied',
  ],
  expiry_failed: [{ error: 'disk full' }, '到期的临时修改没能移除，稍后重试', '错误：disk full'],
  profile_fallback: [
    { cause: 'missing', profile: '公司', remove_error: 'read-only' },
    '配置 公司 已不在，改用默认配置',
    '删除失败：read-only',
  ],
  conversion_skipped: [{ profile: '旧配置' }, '配置 旧配置 不是有效的 JSONC，转换时跳过'],
  device_differs: [{ profile: '家里', selected: '公司' }, '配置 家里 的本机设置和 公司 不同，没有保留'],
  service_device_kept: [{ profile: '家里' }, '沿用服务的本机设置，配置 家里 里的没有保留'],
};

const RESOURCE_PROBLEMS: Samples<ResourceProblem> = {
  rules_skipped: [
    { name: 'ads', recognized: 120, skipped: { GEOIP: 1, 'PROCESS-NAME': 2 }, no_resolve: 3 },
    '规则集 ads 跳过 3 条',
    '识别：120 条',
    '跳过：GEOIP 1、PROCESS-NAME 2',
    '忽略 no-resolve：3',
  ],
  nodes_skipped: [
    { name: '机场', cause: 'unsupported_type', count: 4, example: 'ssr://…' },
    '订阅 机场 跳过 4 个节点 · 协议不支持',
    '例子：ssr://…',
  ],
  cache_unusable: [
    {
      resource: 'rule_set',
      name: 'geosite-cn',
      reason: { code: 'resource.cache', params: {} },
      error: 'bad checksum',
    },
    '规则集 geosite-cn 缓存不能用，重新完整下载',
    '原因：缓存写入失败',
    '错误：bad checksum',
  ],
  cache_restored: [
    { name: 'geosite-cn', reason: { code: 'resource.cache', params: {} } },
    '规则集 geosite-cn 已重新完整下载',
    '原因：缓存写入失败',
  ],
  service_catalog_failed: [
    {
      category: 'timeout',
      error: 'timeout',
      next_attempt_ms: 0,
      reason: { code: 'download.timeout', params: {} },
    },
    '服务目录更新失败，稍后重试',
    '原因：下载超时',
  ],
  service_catalog_url: [
    { url: 'ftp://x', error: 'unsupported scheme' },
    '服务目录地址无效',
    '地址：ftp://x',
    '错误：unsupported scheme',
  ],
};

const ROUTING_PROBLEMS: Samples<RoutingProblem> = {
  flow_limit: [{ limit: 1024 }, '连接数到了上限 1024，拒绝新连接'],
  resolve_failed: [
    { name: 'api.example.com', category: 'timeout', reason: { code: 'dns.timeout', params: {} } },
    '分流时解析 api.example.com 失败',
    '原因：DNS 超时',
  ],
  udp_unsupported: [
    { outbound: '香港 01', destination: '1.1.1.1:443' },
    '香港 01 不支持 UDP，丢弃发往 1.1.1.1:443 的数据包',
  ],
  udp_failed: [
    { category: 'timeout', destination: '1.1.1.1:443', error: 'timed out' },
    'UDP 发不出去，丢弃发往 1.1.1.1:443 的数据包',
    '原因：超时',
  ],
  direct_retry: [
    { request: 'rule_sets.ads.url', cause: 'download.connect' },
    'rule_sets.ads.url 失败，直连再试一次',
    '原因：连不上',
  ],
  dns_self_answer: [{ address: '198.18.0.1' }, '当前网络 DNS 答了隧道地址 198.18.0.1，已拒绝'],
};

const SYSTEM_PROBLEMS: Samples<SystemProblem> = {
  leftover_reverted: [{ change: 'route 1.2.3.4' }, '已撤销上次遗留的系统改动', '改动：route 1.2.3.4'],
  leftover_failed: [
    { change: 'route 1.2.3.4', error: 'EPERM' },
    '上次遗留的系统改动没能撤销',
    '改动：route 1.2.3.4',
    '错误：EPERM',
  ],
  pf_reference_kept: [{}, 'pf 的启用引用可能留到重启'],
  system_proxy_failed: [{ error: 'EPERM' }, '没能设置系统代理', '错误：EPERM'],
  system_proxy_restore_failed: [{ error: 'EPERM' }, '没能恢复系统代理', '错误：EPERM'],
  bypass_routes_failed: [{ error: 'EPERM' }, '没能设置绕开 TUN 的路由', '错误：EPERM'],
  block_when_down_failed: [{ error: 'EPERM' }, '没能设置崩溃时断网', '错误：EPERM'],
  redemption_routes_failed: [{ error: 'EPERM' }, 'FakeIP 退场路由没能更新', '错误：EPERM'],
  batch_io_disabled: [
    { socket: 'tun', interface: 'utun5', operation: 'sendmsg_x', error: 'ENOSYS' },
    'utun5 改为逐包收发',
    '调用：sendmsg_x',
    '错误：ENOSYS',
  ],
  routing_loop: [
    { inbound: 'tun-in', network: 'udp', source: '10.0.0.2:5000', destination: '1.1.1.1:53' },
    '自己的连接绕回 TUN 入站 tun-in，已丢弃',
    '协议：UDP',
    '来源：10.0.0.2:5000',
    '目标：1.1.1.1:53',
  ],
};

const CONTROL_PROBLEMS: Samples<ControlProblem> = {
  http_failed: [
    { error: 'address in use', kept: false },
    '控制接口的 HTTP 端口没能启动',
    '错误：address in use',
  ],
  unix_user_unknown: [
    { user: 'bob', error: 'no such user' },
    '本机用户 bob 不存在，不能用控制接口',
    '错误：no such user',
  ],
  certificate_kept: [
    { listen: '0.0.0.0:9090', error: 'no such file' },
    'HTTP 端口 0.0.0.0:9090 的证书读不了，沿用当前证书',
    '错误：no such file',
  ],
  plaintext: [{ listen: '0.0.0.0:9090' }, 'HTTP 端口 0.0.0.0:9090 对外开放，没有 TLS'],
};

const STATE_PROBLEMS: { readonly [K in StateProblemKind]: readonly [Record<string, unknown>, ...string[]] } =
  {
    unreadable: [{ store: 'timeline', error: 'bad json' }, '时间线读不了，已忽略', '错误：bad json'],
    unsupported_version: [{ store: 'runtime_state', version: 9 }, '运行状态是第 9 版格式，已忽略'],
    save_failed: [{ store: 'fakeip_mapping', error: 'disk full' }, 'FakeIP 映射没能保存', '错误：disk full'],
  };

const ROUTES: { readonly [K in RoutesChangeKind]: readonly [Record<string, unknown>, ...string[]] } = {
  interface: [
    { previous: { name: 'en0' }, current: { name: 'en7', gateway: '192.168.1.1' }, closed: 3 },
    '默认网卡从 en0 换成 en7',
    '网关：192.168.1.1',
    '关闭连接：3 条',
  ],
  address: [
    {
      current: { name: 'en0' },
      previous_addresses: ['192.168.1.2'],
      addresses: ['192.168.1.3'],
      global_ipv6: true,
      closed: 0,
    },
    'en0 的地址变了',
    '之前：192.168.1.2',
    '现在：192.168.1.3、全局 IPv6',
  ],
  reported: [{}, '系统报告网络变化'],
};

const event = (kind: string, data: unknown) => ({ kind, data }) as Event;
function must<T>(v: T | undefined): T {
  if (v === undefined) throw new Error('missing');
  return v;
}
const chinese = /[一-鿿]/;
const NEVER_LOGGED = new Set(['traffic', 'traffic_total', 'log', 'network_named', 'update_changed']);

describe('log lines in Chinese', () => {
  it('shows recovery only with an explicit reason', () => {
    for (const [ended, label] of [
      [undefined, '判断结束，原因未知'],
      ['future', '判断结束，原因未知'],
      ['no_samples', '样本不足，停止判断'],
      ['recovered', '已恢复'],
      ['superseded', '被别的问题取代'],
    ] as const) {
      const data = { network: 'wifi-1', states: ['slower'], evidence: [], ended };
      expect(eventText(render(event('insight_finding_ended', data)) as LogEvent)).toBe(`wifi-1 ${label}`);
    }
  });

  it('has a Chinese sentence for every event kind the kernel logs', () => {
    for (const [kind, data] of Object.entries(EVENTS)) {
      const shown = render(event(kind, data));
      if (NEVER_LOGGED.has(kind)) {
        expect(shown, kind).toBeNull();
        continue;
      }
      expect(shown, kind).not.toBeNull();
      const text = eventText(shown as LogEvent);
      expect(text, kind).toMatch(chinese);
      expect(text, kind).not.toContain('undefined');
    }
  });

  it('has a Chinese sentence for every lifecycle step', () => {
    for (const [kind, data] of Object.entries(STEPS)) {
      const text = logText(line(event('lifecycle', { kind, ...data })));
      expect(text, kind).toMatch(chinese);
      expect(text, kind).not.toContain('undefined');
    }
  });

  const read = (e: LogEvent) => [eventText(e), ...e.fields.map((x) => `${x.label}：${x.value}`)];
  const reads = (name: string, samples: object) => {
    for (const [kind, [data, ...want]] of Object.entries(samples) as [string, [object, ...string[]]][]) {
      const shown = render(event(name, { kind, ...data }));
      expect(shown && read(shown), `${name} ${kind}`).toEqual(want);
    }
  };

  it('reads every problem kind from its fields', () => {
    reads('config_problem', CONFIG_PROBLEMS);
    reads('resource_problem', RESOURCE_PROBLEMS);
    reads('routing_problem', ROUTING_PROBLEMS);
    reads('system_problem', SYSTEM_PROBLEMS);
    reads('control_problem', CONTROL_PROBLEMS);
  });

  it('reads the other cases of a problem kind', () => {
    const shown = (name: string, data: object) => {
      const e = render(event(name, data));
      return e && read(e);
    };
    expect(
      shown('config_problem', { kind: 'profile_fallback', cause: 'unreadable', error: 'bad json' }),
    ).toEqual(['保存的配置选择读不了，改用默认配置', '错误：bad json']);
    expect(shown('config_problem', { kind: 'profile_fallback', cause: 'missing' })).toEqual([
      '配置已不在，改用默认配置',
    ]);
    expect(shown('config_problem', { kind: 'profile_fallback', cause: 'invalid_name' })).toEqual([
      '保存的配置名无效，改用默认配置',
    ]);
    const catalog = {
      kind: 'cache_unusable',
      resource: 'service_catalog',
      reason: { code: 'resource.cache' },
    };
    expect(shown('resource_problem', catalog)).toEqual([
      '服务目录缓存不能用，重新下载',
      '原因：缓存写入失败',
    ]);
    expect(logEvent(line(event('resource_problem', catalog))).kind).toBe('system');
    expect(
      shown('resource_problem', {
        ...RESOURCE_PROBLEMS.service_catalog_failed[0],
        kind: 'service_catalog_failed',
        reason: null,
      }),
    ).toEqual(['服务目录更新失败，稍后重试', '原因：timeout']);
    expect(
      shown('system_problem', {
        kind: 'batch_io_disabled',
        socket: 'tun',
        operation: 'recvmsg_x',
        error: 'x',
      })?.[0],
    ).toBe('TUN 改为逐包收发');
    expect(
      shown('system_problem', {
        kind: 'batch_io_disabled',
        socket: 'quic',
        operation: 'sendmsg_x',
        error: 'x',
      })?.[0],
    ).toBe('QUIC 改为逐包收发');
    expect(shown('control_problem', { kind: 'http_failed', kept: true, error: 'address in use' })?.[0]).toBe(
      '控制接口的 HTTP 端口没能更改，沿用原端口',
    );
  });

  it('names every state store, and reads every state problem', () => {
    const want: { readonly [S in StateStore]: string } = {
      runtime_state: '运行状态没能保存',
      config_history: '配置历史没能保存',
      overlays: '临时修改没能保存',
      traffic_history: '流量记录没能保存',
      rule_hits: '规则的命中次数没能保存',
      insight: '网络洞察没能保存',
      timeline: '时间线没能保存',
      network_conclusions: '网络结论没能保存',
      network_key: '网络标识密钥没能保存',
      network_names: '网络名字没能保存',
      latency_results: '测速结果没能保存',
      fakeip_mapping: 'FakeIP 映射没能保存',
      subscription_retry: '订阅 机场 的重试时间没能保存',
      rule_set_retry: '规则集 机场 的重试时间没能保存',
      service_catalog_retry: '服务目录的重试时间没能保存',
      managed_status: '配置更新状态没能保存',
      attention: '待处理没能保存',
    };
    for (const store of Object.keys(want)) expect(storeWord(store as StateStore)).toMatch(chinese);
    for (const [store, text] of Object.entries(want))
      expect(
        logText(line(event('state_problem', { store, problem: 'save_failed', name: '机场' }))),
        store,
      ).toBe(text);
    for (const [problem, [data, ...text]] of Object.entries(STATE_PROBLEMS)) {
      const shown = render(event('state_problem', { problem, ...data }));
      expect(shown && read(shown), problem).toEqual(text);
    }
    expect(
      logText(line(event('state_problem', { store: 'overlays', problem: 'unreadable', entry: 4 }))),
    ).toBe('临时修改 4 读不了，已忽略');
    expect(logText(line(event('state_problem', { store: 'new_store', problem: 'save_failed' })))).toBe(
      'new_store 没能保存',
    );
    expect(logEvent(line(event('state_problem', EVENTS.state_problem))).kind).toBe('system');
  });

  it('reads every change of the default routes', () => {
    for (const [change, [data, ...want]] of Object.entries(ROUTES)) {
      const shown = render(event('routes_changed', { change, ...data }));
      expect(shown && read(shown), change).toEqual(want);
    }
    const iface = (data: object) => logText(line(event('routes_changed', { change: 'interface', ...data })));
    expect(iface({ current: { name: 'en0' } })).toBe('默认网卡换成 en0');
    expect(iface({ previous: { name: 'en0' } })).toBe('默认网卡 en0 断开');
    expect(iface({ previous: { name: 'en0' }, current: { name: 'en0', gateway: '192.168.1.1' } })).toContain(
      'en0 的网关变了',
    );
    expect(iface({})).toBe('默认网卡断开');
    const shown = render(event('routes_changed', { change: 'address', current: { name: 'en0' } }));
    expect(shown && read(shown)).toEqual(['en0 的地址变了', '之前：无', '现在：无']);
  });

  it("reads attention in the text table's words", () => {
    const raised = render(event('attention_raised', ATTENTION)) as LogEvent;
    expect(read(raised)).toEqual(['待处理 · hk 连不上 · 12 秒内 4 次握手失败', '级别：要你处理']);
    expect(raised.kind).toBe('node');
    const ends = {
      recovered: '待处理结束 · hk 连不上 · 已恢复',
      not_in_use: '待处理结束 · hk 连不上 · 不在用了',
      replaced: '待处理结束 · hk 连不上 · 配置改了',
      superseded: '待处理结束 · hk 连不上 · 被别的问题取代',
      no_samples: '待处理结束 · hk 连不上 · 之后没有数据',
    };
    for (const [ended, text] of Object.entries(ends)) {
      const data = {
        key: 'node_down:hk',
        since_ms: 1,
        ended,
        ended_ms: 2,
        text: 'conclusion.node_down',
        kind: 'node_down',
        data: ATTENTION.data,
      };
      expect(eventText(render(event('attention_resolved', data)) as LogEvent), ended).toBe(text);
    }
  });

  it('reads every kind of attention, held and ended', () => {
    // Noon UTC: the same day in any zone the tests run in.
    const expire = Date.UTC(2026, 11, 14, 12);
    const GB = 1024 ** 3;
    const kinds: Record<AttentionItem['kind'], [unknown, string]> = {
      node_down: [ATTENTION.data, 'hk 连不上 · 12 秒内 4 次握手失败'],
      group_down: [
        { group: 'auto', members: 3, failed_members: 3 },
        'auto 的节点都连不上 · 3/3 个成员探测失败',
      ],
      local_network_slow: [
        {
          network: 'home',
          stage: 'connect',
          median_ms: 380,
          reference_median_ms: 40,
          cellular_median_ms: 60,
        },
        'home 变慢 · 建连 380 ms，平时 40 ms · 蜂窝平时 60 ms',
      ],
      node_slow: [
        {
          network: 'home',
          outbound: 'hk',
          states: ['slower'],
          stage: 'tls',
          median_ms: 420,
          reference_median_ms: 90,
        },
        'hk 变慢 · 握手 420 ms，平时 90 ms',
      ],
      local_network_failing: [{ network: 'home', failure_rate: 0.4 }, 'home 失败变多 · 40% 失败'],
      dns_slow: [
        { network: 'home', servers: ['dhcp'], median_ms: 420, reference_median_ms: 18 },
        'home 的 DNS 变慢 · dhcp 420 ms，平时 18 ms',
      ],
      dns_failing: [
        { network: 'home', servers: ['dhcp'], failure_rate: 0.9 },
        'home 的 DNS 不回应 · dhcp · 90% 没有回应',
      ],
      flow_limit: [{ limit: 4096 }, '连接数一直满 · 上限 4096 个，新连接被拒'],
      state_not_saved: [{ stores: ['timeline', 'insight'] }, '状态文件一直写不进去 · 时间线、网络洞察'],
      service_down: [
        { network: 'home', service: 'YouTube', outbounds: ['hk', 'jp'], failure_rate: 0.75 },
        'YouTube 失败变多 · 经 2 个出口 75% 失败',
      ],
      capture_external: [{ which: 'system_proxy' }, '系统代理 被别的程序改了 · 流量不再经过 Rivulet'],
      subscription_expiring: [
        { subscription: '机场A', expire_ms: expire },
        '订阅 机场A 快到期 · 12月14日到期',
      ],
      subscription_expired: [
        { subscription: '机场A', expire_ms: expire },
        '订阅 机场A 已到期 · 12月14日到期 · 节点可能连不上',
      ],
      subscription_quota_low: [
        { subscription: '机场A', used_bytes: 95 * GB, total_bytes: 100 * GB },
        '订阅 机场A 流量快用完 · 剩 5.00 GB · 已用 95.0 GB',
      ],
      subscription_used_up: [
        { subscription: '机场A', used_bytes: 100 * GB, total_bytes: 100 * GB },
        '订阅 机场A 流量已用完 · 已用 100 GB',
      ],
      rule_set_empty: [{ rule_set: 'ads', category: 'http' }, '规则集 ads 为空 · 下载中断 · 再试一次'],
      tailscale_needs_login: [
        { endpoint: 'ts', login_url: 'https://login.example/a' },
        'Tailscale ts 需要登录 · 登录前连不上 tailnet 里的设备',
      ],
      tailscale_needs_approval: [
        { endpoint: 'ts' },
        'Tailscale ts 等待管理员批准 · 批准前连不上 tailnet 里的设备',
      ],
      managed_failed: [
        { host: 'provider.example', category: 'http' },
        '配置更新失败 · provider.example · 下载中断 · 再试一次',
      ],
      captive_portal: [{ portal: 'http://login.wifi/' }, '需要网页登录 · http://login.wifi/'],
      device_viewing: [{ device: 'd1', name: '书房的 Mac' }, '书房的 Mac 正在查看这台设备'],
      change_left: [
        { device: 'd1', name: '书房的 Mac', change: 3, rules: 2, groups: ['Proxy'] },
        '书房的 Mac 的改动没能退回 · 改了 2 条规则 · 给 Proxy 换了节点',
      ],
    };
    for (const [kind, [data, held]] of Object.entries(kinds)) {
      const item = {
        key: `${kind}:x`,
        level: 'diagnosis',
        conclusion_level: 'tells_why',
        since_ms: 1,
        updated_ms: 1,
        text: `conclusion.${kind}`,
        kind,
        data,
      };
      expect(eventText(render(event('attention_raised', item)) as LogEvent), kind).toBe(`待处理 · ${held}`);
      const r = { key: item.key, since_ms: 1, ended: 'recovered', ended_ms: 2, text: item.text, kind, data };
      const head = held.split(' · ')[0];
      expect(eventText(render(event('attention_resolved', r)) as LogEvent), kind).toBe(
        `待处理结束 · ${head} · 已恢复`,
      );
    }
  });

  it('says what the kernel names, in the sample every client reads', () => {
    const file = resolve(process.cwd(), '../apps/fixtures/sentences/sentences.json');
    const sample = JSON.parse(readFileSync(file, 'utf8')) as { events: { event: Event; zh: string }[] };
    expect(sample.events.length).toBeGreaterThan(0);
    for (const row of sample.events) {
      expect(eventText(render(row.event) as LogEvent)).toContain(row.zh);
    }
  });

  it('says which member a selector lost', () => {
    const data = { group: '节点选择', member: 'DIRECT', replaced: '东京 01' };
    const shown = logEvent(line(event('selector_changed', data)));
    expect(eventText(shown)).toBe('节点选择 换成 DIRECT · 东京 01 已不在');
    expect(shown.parts.flatMap((p) => (typeof p === 'string' ? [] : [p.link.name]))).toEqual([
      '节点选择',
      'DIRECT',
    ]);
  });

  it('reads the handover and upgrade steps', () => {
    const step = (kind: keyof typeof STEPS) => {
      const shown = render(event('lifecycle', { kind, ...STEPS[kind] }));
      return shown && read(shown);
    };
    expect(step('handover_tun_missing')).toEqual(['交接来的 TUN 入站 tun-in 已不在配置里']);
    expect(step('handover_unconfirmed')).toEqual(['没能通知旧进程接手完成', '错误：broken pipe']);
    expect(step('upgrade_resumed')).toEqual(['升级没有完成，本进程继续运行']);
    expect(step('update_restarting')).toEqual(['新内核不能原地交接，改为重启', '原因：versions differ']);
  });

  it('names the panel as the source of a change an account made over HTTP', () => {
    const shown = (name: string, data: object) => {
      const e = render(event(name, data));
      return e && read(e);
    };
    for (const source of ['apply', 'write'])
      expect(shown('config_applied', { generation: 45, actor: 'admin', account: 'admin', source })).toEqual([
        '配置已应用 · 面板',
        '发起：面板',
        '账户：admin',
      ]);
    expect(
      shown('mode_changed', { mode: 'direct', previous: 'rule', actor: 'admin', account: 'admin' }),
    ).toEqual(['模式从规则换成直连 · 面板', '账户：admin']);
    const overlay = { id: 6, actor: 'admin', account: 'admin', created_at_ms: 0, note: '换端口', ops: [] };
    expect(shown('overlay_added', overlay)).toEqual(['换端口，直到撤销 · 面板', '账户：admin']);
    expect(shown('overlay_added', { ...overlay, expires_at_ms: 3_600_000 })?.[0]).toBe(
      '换端口，1 小时后换回 · 面板',
    );
    expect(shown('overlay_added', { ...overlay, note: null })?.[0]).toBe('临时修改 6 已添加 · 面板');
    expect(shown('overlay_removed', overlay)).toEqual(['撤销「换端口」 · 面板', '账户：admin']);
    // An account name on its own, from an older kernel, is still the actor.
    expect(shown('mode_changed', { mode: 'direct', previous: 'rule', actor: 'admin' })).toEqual([
      '模式从规则换成直连 · admin',
    ]);
  });

  it('reads what the table leaves out the same way as the Apps', () => {
    const shown = (name: string, data: object) => {
      const e = render(event(name, data));
      return e && { kind: e.kind, line: read(e) };
    };
    // A kind a newer kernel added, inside a known event: its name.
    expect(shown('config_problem', { kind: 'new_kind', error: 'x' })).toEqual({
      kind: 'config',
      line: ['Rivulet：new_kind'],
    });
    for (const name of ['resource_problem', 'routing_problem', 'system_problem', 'control_problem'])
      expect(shown(name, { kind: 'new_kind' }), name).toEqual({
        kind: 'system',
        line: ['Rivulet：new_kind'],
      });
    expect(logText(line(event('lifecycle', { kind: 'new_step' })))).toBe('Rivulet：new_step');
    // Unknown values inside a known kind: as they are.
    expect(shown('state_problem', { store: 'timeline', problem: 'new_problem', error: 'x' })).toEqual({
      kind: 'system',
      line: ['时间线：new_problem'],
    });
    expect(shown('state_problem', { store: 'runtime_state', problem: 'unsupported_version' })).toEqual({
      kind: 'system',
      line: ['运行状态读不了，已忽略'],
    });
    expect(shown('config_problem', { kind: 'profile_fallback', cause: 'new_cause', error: 'x' })).toEqual({
      kind: 'config',
      line: ['new_cause，改用默认配置', '错误：x'],
    });
    const cache = {
      kind: 'cache_unusable',
      resource: 'geo_db',
      reason: { code: 'resource.cache', params: {} },
    };
    expect(shown('resource_problem', cache)).toEqual({
      kind: 'system',
      line: ['geo_db 缓存不能用，重新下载', '原因：缓存写入失败'],
    });
    const batch = { kind: 'batch_io_disabled', socket: 'raw', operation: 'sendmmsg', error: 'x' };
    expect(shown('system_problem', batch)?.line[0]).toBe('raw 改为逐包收发');
    expect(shown('routes_changed', { change: 'new_change', closed: 2, current: { name: 'en0' } })).toEqual({
      kind: 'system',
      line: ['Rivulet：new_change'],
    });
    expect(shown('routes_changed', { change: 'reported', closed: 2 })?.line).toEqual(['系统报告网络变化']);
    // Skipped entries by key; the no-resolve count bare.
    const rules = {
      kind: 'rules_skipped',
      name: 'ads',
      recognized: 9,
      skipped: { USER: 1, GEOIP: 2, AND: 3 },
      no_resolve: 4,
    };
    expect(shown('resource_problem', rules)?.line).toEqual([
      '规则集 ads 跳过 6 条',
      '识别：9 条',
      '跳过：AND 3、GEOIP 2、USER 1',
      '忽略 no-resolve：4',
    ]);
    const quiet = { ...rules, no_resolve: 0 };
    expect(shown('resource_problem', quiet)?.line).not.toContain('忽略 no-resolve：0');
    // An unknown store as it is, with a space before the Chinese only after a letter, digit or `_`.
    expect(logText(line(event('state_problem', { store: 'new_store', problem: 'save_failed' })))).toBe(
      'new_store 没能保存',
    );
  });

  it('keeps runtime generation numbers out of configuration messages', () => {
    expect(logText(line(event('config_applied', EVENTS.config_applied)))).toBe('配置已应用 · App');
    expect(logText(line(event('lifecycle', { kind: 'reloaded', generation: 5 })))).toBe('重新读取配置');
    expect(logText(line(event('lifecycle', { kind: 'reload_failed', ...STEPS.reload_failed })))).toBe(
      '重新读取配置失败：配置有错，沿用原配置',
    );
  });

  it('explains why an automatic group lost its UDP member', () => {
    const change = {
      group: '自动选择',
      network: 'udp',
      previous: '香港 01',
      reason: 'probe',
      member: null,
      code: 'group.no_udp_member',
      params: { group: '自动选择' },
    } as const;
    expect(logText(line(event('group_switched', change)))).toBe('没有可用的 UDP 节点，未自动直连 · 自动选择');
  });

  it('names the objects a line is about, and links the ones the panel has a page for', () => {
    const shown = logEvent(line(event('group_switched', EVENTS.group_switched)));
    expect(eventText(shown)).toBe('自动选择 从 香港 01 换成 东京 01 · 连接失败 · UDP');
    const links = shown.parts.flatMap((p) => (typeof p === 'string' ? [] : [p.link]));
    expect(links.map((l) => l.name)).toEqual(['自动选择', '香港 01', '东京 01']);
    expect(linkHref({ kind: 'outbound', name: '东京 01' })).toBe(`#/nodes/${encodeURIComponent('东京 01')}`);
    expect(linkHref({ kind: 'ruleSet', name: 'geosite-cn' })).toBe('#/config');
    expect(linkHref({ kind: 'peer', name: 'iPhone' })).toBe('#/tailscale');
    expect(linkHref({ kind: 'network', name: 'wifi-1' })).toBeNull();
  });

  it('reads every path observation as its conclusion, with the path as a field', () => {
    expect(read(logEvent(line(event('observation_added', EVENTS.observation_added))))).toEqual([
      '路径观察 · QUIC 不通',
      '路径：直连',
    ]);
    expect(read(logEvent(line(event('observation_cleared', EVENTS.observation_cleared))))).toEqual([
      '路径观察结束 · IPv6 不通',
      '路径：hk',
    ]);
    const dns = observation({ kind: 'suspect_dns', name: 'example.com' }, direct);
    expect(logText(line(event('observation_added', dns)))).toBe('路径观察 · DNS 答案可疑');
    expect(logEvent(line(event('observation_added', dns))).kind).toBe('dns');
    const mtu = observation({ kind: 'mtu_blackhole' }, node);
    expect(logText(line(event('observation_added', mtu)))).toBe('路径观察 · 大包不通');
    expect(logEvent(line(event('observation_added', mtu))).kind).toBe('node');
  });

  it('reads every reject cause in Chinese', () => {
    for (const label of Object.values(REJECT_CAUSES)) expect(label).toMatch(chinese);
  });

  it('keeps the kernel text for a line without an event, as other', () => {
    const shown = logEvent(line(null));
    expect(eventText(shown)).toBe('kernel text');
    expect(shown.kind).toBe('other');
  });
});

describe('the page rows', () => {
  const items = (entries: LogEntry[]) => entries.map((e) => [e, logEvent(e)] as [LogEntry, LogEvent]);
  const failed = event('component_error', EVENTS.component_error);

  it('folds the same line in a row into one, counting it', () => {
    const lines = fold(
      items([
        line(failed, 1, 'error'),
        line(failed, 2, 'error'),
        line(failed, 3, 'error'),
        line(event('rule_set_updated', 'geosite-cn'), 4),
        line(failed, 5, 'error'),
      ]),
    );
    expect(lines.map((l) => l.entries.length)).toEqual([3, 1, 1]);
    expect(eventText(must(lines[0]).event)).toBe('香港 01 出错 · 超时');
  });

  it('does not fold the same text at a different level', () => {
    expect(fold(items([line(failed, 1, 'error'), line(failed, 2, 'warn')]))).toHaveLength(2);
  });

  it('heads each earlier day, and today only after one', () => {
    const now = new Date(2026, 11, 11, 15).getTime();
    const yesterday = new Date(2026, 11, 10, 9).getTime();
    const today = fold(items([line(null, now - 1000)]));
    expect(dayRows(today, now).map((r) => r.kind)).toEqual(['line']);
    const both = fold(items([line(null, yesterday), line(failed, now - 1000)]));
    const rows = dayRows(both, now);
    expect(rows.map((r) => r.kind)).toEqual(['day', 'line', 'day', 'line']);
    const titles = rows.flatMap((r) => (r.kind === 'day' ? [dayTitle(r.day, now)] : []));
    expect(titles).toEqual(['12月10日 星期四', '今天']);
    expect(dayTitle(new Date(2025, 11, 10).getTime(), now)).toBe('2025年12月10日 星期三');
  });

  it('copies the kernel lines and the fields', () => {
    const at = new Date(2026, 11, 11, 15, 30, 2).getTime();
    const folded = must(fold(items([line(failed, at, 'error'), line(failed, at + 1000, 'error')]))[0]);
    expect(rawLine(must(folded.entries[0]))).toBe('2026-12-11 15:30:02 ERROR kernel text');
    expect(stamp(at + 1000)).toBe('2026-12-11 15:30:03');
    expect(detailFields(folded).map((x) => x.label)).toEqual(['目标', '类别']);
    expect(copyText(folded)).toBe(
      [
        '2026-12-11 15:30:02 ERROR kernel text',
        '2026-12-11 15:30:03 ERROR kernel text',
        '目标：video.example.com:443',
        '类别：节点和选择组',
      ].join('\n'),
    );
  });
});
