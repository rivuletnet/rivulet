// Fixed data for the mock kernel. Placeholder names and addresses only.

export type Json = null | boolean | number | string | Json[] | { [key: string]: Json };
export type JsonObject = { [key: string]: Json };

export const CONFIG_PATH = '/etc/rivulet/config.jsonc';

export function baseConfig(): JsonObject {
  return {
    nodes: [
      { type: 'naive', name: '东京 01', server: 'tokyo-01.example.com:443' },
      { type: 'naive', name: '东京 02', server: 'tokyo-02.example.com:443' },
      { type: 'naive', name: '香港 01', server: 'hk-01.example.net:443' },
      { type: 'snell', name: '香港 02', server: 'hk-02.example.net:8443', psk: 'REPLACE_ME', version: 6 },
      { type: 'naive', name: '新加坡 01', server: 'sg-01.example.org:443' },
      { type: 'naive', name: '美国 01', server: 'us-01.example.org:443' },
      {
        type: 'shadowsocks',
        name: '台湾 01',
        server: 'tw-01.example.net:8388',
        method: '2022-blake3-aes-128-gcm',
        password: 'REPLACE_ME',
      },
      { type: 'anytls', name: '韩国 01', server: 'kr-01.example.org:443', password: 'REPLACE_ME' },
      { type: 'socks', name: '家里', server: '192.0.2.10:1080', username: 'me', password: 'REPLACE_ME' },
      {
        type: 'http',
        name: '公司',
        server: 'proxy.example.com:443',
        username: 'me',
        password: 'REPLACE_ME',
        tls: { enabled: true },
      },
    ],
    groups: [
      {
        name: '节点选择',
        members: ['东京 01', '东京 02', '香港 01', '新加坡 01', '美国 01', '台湾 01', '韩国 01'],
        default: '东京 01',
        connection_policy: 'disconnect',
      },
      {
        name: 'UDP 节点',
        members: ['香港 02', '东京 02', 'direct'],
        default: '香港 02',
        connection_policy: 'preserve',
      },
      {
        name: '自动选择',
        type: 'urltest',
        members: ['东京 01', '香港 01', '新加坡 01', '美国 01', '香港 02'],
      },
    ],
    subscriptions: [
      {
        type: 'remote',
        name: 'airport',
        url: 'https://sub.example.com/link?token=REPLACE_ME',
        process: [
          { exclude: '剩余|过期' },
          { rename: [{ pattern: '^\\S+ ', replace: '' }] },
          { dedupe: true },
        ],
      },
    ],
    endpoints: [
      {
        type: 'tailscale',
        name: 'ts',
        control_url: 'https://headscale.example.com',
        accept_routes: true,
      },
      {
        type: 'wireguard',
        name: 'wg',
        peers: [
          {
            public_key: 'bWlycm9yLWV4YW1wbGUtcHVibGljLWtleS0wMDAwMDA9',
            address: 'wg.example.net',
            port: 51820,
            allowed_ips: ['10.8.0.0/24'],
            persistent_keepalive_interval: '25s',
          },
        ],
      },
    ],
    rule_sets: [
      { name: 'ads', type: 'local', format: 'binary', path: 'rules/ads.srs' },
      {
        name: 'geosite-cn',
        type: 'remote',
        format: 'binary',
        url: 'https://rules.example.com/geosite-cn.srs',
        update_interval: '1d',
      },
      {
        name: 'apple-cn',
        type: 'remote',
        format: 'source',
        url: 'https://rules.example.net/apple-cn.json',
        update_interval: '12h',
        download_detour: '节点选择',
      },
    ],
    rules: [
      { name: '全局', mode: ['global'], to: '节点选择' },
      { name: '直连模式', mode: ['direct'], to: 'direct' },
      { name: '局域网', ip_is_private: true, to: 'direct' },
      { name: '广告', rule_set: ['ads'], action: 'reject', method: 'drop' },
      { name: 'geosite-cn', rule_set: ['geosite-cn'], to: 'direct' },
      { name: '系统更新', domain_suffix: ['updates.example.com'], to: 'direct' },
      { name: 'AI 服务', domain_suffix: ['api.example.com', 'chat.example.com'], to: '节点选择' },
      { name: '开发', domain_suffix: ['git.example.com', 'registry.example.org'], to: '节点选择' },
      { name: '内网服务', ip_cidr: ['10.0.0.0/8'], resolve: true, to: 'direct' },
      { name: 'UDP 节点', network: ['udp'], to: 'UDP 节点' },
      // Already covered by `AI 服务`: the rules page points it out.
      { name: '旧的 API 直连', domain_suffix: ['api.example.com'], to: 'direct' },
    ],
    final: '节点选择',
    dns: {
      servers: [
        { type: 'udp', name: 'lan-dns', server: '192.168.1.1' },
        { type: 'doh', name: 'remote-dns', server: 'dns.example.net', detour: '节点选择' },
      ],
      rules: [
        { domain_suffix: ['lan', 'local', 'home.arpa'], server: 'lan-dns' },
        { rule_set: ['geosite-cn'], server: 'lan-dns' },
      ],
      final: 'remote-dns',
      strategy: 'prefer_ipv4',
    },
  };
}

/** This machine's settings (`device.get`): the local proxy, TUN, the panel and Tailscale's identity. */
export function baseDevice(): JsonObject {
  return {
    capture: { system_proxy: false, tun: true },
    proxy: { name: 'mixed-in', port: 7488 },
    tun: { name: 'tun-in', address: ['198.18.0.1/16'] },
    inbounds: [{ type: 'dns', name: 'dns-in', listen: '127.0.0.1', listen_port: 5353 }],
    // Over HTTP the kernel shows password hashes as this placeholder.
    control: {
      http: { listen: '127.0.0.1', listen_port: 7489 },
      accounts: [
        { username: 'admin', password_hash: '(redacted)', level: 'destructive' },
        { username: 'viewer', password_hash: '(redacted)', level: 'read_only' },
      ],
    },
    endpoints: {
      ts: { hostname: 'sandbox-mac', state_directory: 'tailscale' },
      // Over HTTP the kernel hides the private key the same way.
      wg: { private_key: '(redacted)', address: ['10.8.0.2/32'], listen_port: 0 },
    },
  };
}

/** Which simulated destinations each rule set contains. */
export const RULE_SET_MEMBERS: Record<string, string[]> = {
  ads: ['ads.example.net', 'track.example.com', 'pixel.example.org'],
  'geosite-cn': ['cdn.example.org', 'img.example.org', 'video.example.cn', 'news.example.cn'],
};

/** Destinations the simulated clients connect to: host:port, network, inbound. */
/**
 * Destinations the simulated clients connect to: host:port, network, inbound and, for a
 * numeric destination, the name the panel learns for it and how. Names given as domains
 * count as `request` on `mixed-in` and `fakeip` on `tun-in`.
 */
export const DESTINATIONS: [string, 'tcp' | 'udp', string, [string, 'reverse' | 'sniff']?][] = [
  ['203.0.113.24:443', 'tcp', 'tun-in', ['static.example.org', 'reverse']],
  ['198.51.100.7:443', 'tcp', 'mixed-in', ['login.example.com', 'sniff']],
  ['api.example.com:443', 'tcp', 'mixed-in'],
  ['video.example.net:443', 'udp', 'tun-in'],
  ['cdn.example.org:443', 'tcp', 'tun-in'],
  ['updates.example.com:443', 'tcp', 'tun-in'],
  ['chat.example.com:443', 'tcp', 'mixed-in'],
  ['192.168.1.1:80', 'tcp', 'tun-in'],
  ['mail.example.org:993', 'tcp', 'tun-in'],
  ['time.example.com:123', 'udp', 'tun-in'],
  ['git.example.com:443', 'tcp', 'mixed-in'],
  ['img.example.org:443', 'tcp', 'tun-in'],
  ['news.example.cn:443', 'tcp', 'tun-in'],
  ['registry.example.org:443', 'tcp', 'mixed-in'],
  ['static.example.net:443', 'tcp', 'tun-in'],
  ['docs.example.com:443', 'tcp', 'mixed-in'],
  ['push.example.com:5223', 'tcp', 'tun-in'],
  ['stream.example.net:443', 'udp', 'tun-in'],
  ['video.example.cn:443', 'tcp', 'tun-in'],
  ['10.0.0.12:8080', 'tcp', 'mixed-in'],
  ['www.example.com:443', 'tcp', 'tun-in'],
  ['assets.example.org:443', 'tcp', 'tun-in'],
];

export const REJECTED_DESTINATIONS = [
  'ads.example.net:443',
  'track.example.com:443',
  'pixel.example.org:443',
];
