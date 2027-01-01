# Configuration examples

Adapt these examples to your setup. The first three sections contain snippets for an existing configuration. The rest provide complete files. See [Configuration](../reference/config/index.md) for field definitions.

## Direct access to sites in China

Other connections use `final`. Checking domains first saves lookups. `resolve` resolves domain names before comparing addresses. Without it, the address list matches only destinations accessed by IP.

```jsonc
"rule_sets": [
  { "name": "China domains", "type": "remote", "format": "binary", "url": "https://rules.example.org/cn-domains.srs" },
  { "name": "China addresses", "type": "remote", "format": "binary", "url": "https://rules.example.org/cn-ips.srs" }
],
"rules": [
  { "rule_set": "China domains", "to": "direct" },
  { "rule_set": "China addresses", "resolve": true, "to": "direct" }
]
```

## Regional groups

Filter subscribed nodes by name for a region, then automatically choose the one with the lowest latency.

```jsonc
"groups": [
  {
    "name": "Hong Kong",
    "type": "urltest",
    "members": [{ "subscription": "Provider", "include": "Hong Kong|HK", "exclude": "Test" }]
  }
]
```

## A separate node for games and voice

Games and voice calls use UDP. If your usual node lacks UDP support or performs poorly, send UDP through a different node and keep Direct as an option.

```jsonc
"groups": [{ "name": "UDP outbound", "members": ["Hong Kong", "direct"] }],
"rules": [{ "network": "udp", "to": "UDP outbound" }]
```

## Complete files

Each example pairs a configuration with [device settings](../reference/device.md). Replace server addresses, accounts, keys, and rule set URLs before use. These examples come directly from the `examples` directory in the source tree and Linux archive, so names and comments remain in Chinese. Check the files with the following commands.

```sh
state=$(mktemp -d)
install -m 600 examples/daily.device.json "$state/device.jsonc"
rivulet --state-dir "$state" config check examples/daily.jsonc
```

With the kernel running, add a configuration with `rivulet profiles add <name> --file <configuration>` and update local settings with `rivulet device set <device-settings>`.

### Direct connections

Send all connections directly to test the proxy port.

Files — [`minimal.jsonc`](https://github.com/rivuletnet/rivulet/blob/main/examples/minimal.jsonc), [`minimal.device.json`](https://github.com/rivuletnet/rivulet/blob/main/examples/minimal.device.json).

<<< ../../../examples/minimal.jsonc
<<< ../../../examples/minimal.device.json

### Managed configuration

The provider maintains nodes, groups, rules, and DNS. Connections are rejected until the first download succeeds.

Files — [`managed.jsonc`](https://github.com/rivuletnet/rivulet/blob/main/examples/managed.jsonc), [`managed.device.json`](https://github.com/rivuletnet/rivulet/blob/main/examples/managed.device.json).

<<< ../../../examples/managed.jsonc
<<< ../../../examples/managed.device.json

### Your own nodes

`.cn` names go directly. Other UDP goes through Hong Kong and other TCP through Tokyo. In `global` mode all traffic except LAN and Tailscale devices uses the Daily Route group (`日常线路`). Tokyo lacks UDP support, so UDP uses Hong Kong in the same group. Device settings enable TUN and the web panel. Generate the panel password hash with `rivulet passwd`.

Files — [`daily.jsonc`](https://github.com/rivuletnet/rivulet/blob/main/examples/daily.jsonc), [`daily.device.json`](https://github.com/rivuletnet/rivulet/blob/main/examples/daily.device.json).

<<< ../../../examples/daily.jsonc
<<< ../../../examples/daily.device.json

### Subscriptions, custom nodes, and rule sets

Sites and addresses in China go directly. QUIC is blocked to encourage TCP, and remaining UDP goes through Hong Kong. Rules evaluate `direct` mode first, then block QUIC, then evaluate `global` mode. This also blocks QUIC in `global` mode. None of these mode or protocol rules explicitly target LAN or Tailscale destinations. LAN devices still go directly and Tailscale devices use their endpoint.

Files — [`split-routing.jsonc`](https://github.com/rivuletnet/rivulet/blob/main/examples/split-routing.jsonc), [`split-routing.device.json`](https://github.com/rivuletnet/rivulet/blob/main/examples/split-routing.device.json).

<<< ../../../examples/split-routing.jsonc
<<< ../../../examples/split-routing.device.json

### Manual group and local rule set

Block ads with local and remote rule sets first. Send selected sites through Daily Route (`日常线路`) and everything else directly. Save `rules/blocked.json` relative to the configuration file. Phones cannot include companion files, so use a remote set there.

Files — [`selector.jsonc`](https://github.com/rivuletnet/rivulet/blob/main/examples/selector.jsonc), [`selector.device.json`](https://github.com/rivuletnet/rivulet/blob/main/examples/selector.device.json), [`rules/blocked.json`](https://github.com/rivuletnet/rivulet/blob/main/examples/rules/blocked.json).

<<< ../../../examples/selector.jsonc
<<< ../../../examples/selector.device.json
<<< ../../../examples/rules/blocked.json

### Custom DNS

Node hostnames and domains in China use a DoH server in China. Tailscale devices use MagicDNS and LAN names use local network DNS. Other queries use an overseas DoT server through a node. The DoH server's IP and certificate name must correspond.

Files — [`own-dns.jsonc`](https://github.com/rivuletnet/rivulet/blob/main/examples/own-dns.jsonc), [`own-dns.device.json`](https://github.com/rivuletnet/rivulet/blob/main/examples/own-dns.device.json).

<<< ../../../examples/own-dns.jsonc
<<< ../../../examples/own-dns.device.json

### Office network over WireGuard

Send only `10.42.0.0/16` through the tunnel. Other connections go directly. Store the peer public key in the configuration and the local private key and tunnel address in device settings.

Files — [`wireguard.jsonc`](https://github.com/rivuletnet/rivulet/blob/main/examples/wireguard.jsonc), [`wireguard.device.json`](https://github.com/rivuletnet/rivulet/blob/main/examples/wireguard.device.json).

<<< ../../../examples/wireguard.jsonc
<<< ../../../examples/wireguard.device.json

### LAN proxy gateway

Offer authenticated HTTP and SOCKS5 proxies on the gateway's LAN address and forward traffic through an upstream HTTPS proxy. Clients without valid credentials are rejected.

Files — [`lan-gateway.jsonc`](https://github.com/rivuletnet/rivulet/blob/main/examples/lan-gateway.jsonc), [`lan-gateway.device.json`](https://github.com/rivuletnet/rivulet/blob/main/examples/lan-gateway.device.json).

<<< ../../../examples/lan-gateway.jsonc
<<< ../../../examples/lan-gateway.device.json
