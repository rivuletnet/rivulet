# Importing from other software

Rivulet detects and reads full configurations from Clash / mihomo, sing-box, and Surge, as well as node subscriptions and share links.

```sh
rivulet config import clash.yaml > Daily.jsonc
rivulet profiles add Daily --file Daily.jsonc --select
```

The first command converts the configuration and writes an itemized report to standard error. The second saves and activates a new configuration. Import a provider URL directly with `rivulet profiles add <url>`. In the app, Import under Configuration accepts URLs, files, and pasted content.

## Supported features

| Source | Imported | Skipped |
| --- | --- | --- |
| Clash / mihomo | Nodes, `proxy-providers`, policy groups, rules, `rule-providers`, hosts, and DNS | Inline providers, inbound type rules, DNS `fallback` |
| sing-box | Nodes, `selector`, `urltest`, rules, local and remote rule sets, DNS, FakeIP | Inline rule sets, listener references, matching DNS responses, QUIC DNS |
| Surge | Nodes, `policy-path`, common policy groups, rules, `RULE-SET`, `DOMAIN-SET`, DNS, and `[Host]` | WireGuard nodes, process wildcards, HTTP request attributes, `SUBNET` wildcards and `BSSID`, `ROUTER`, scripts, and modules |

Supported Surge nodes are HTTP, SOCKS5, Shadowsocks, Snell, Trojan, VMess, TUIC, AnyTLS, and Hysteria2.

## Conversion rules

- Rivulet preserves rule and group member order and names where possible. Names conflicting with built-in destinations or existing endpoints are changed and references updated.
- For files and pasted configurations, a Direct node with a previous hop becomes a manual group containing just that hop. The report explains conversion failures. Subscriptions, managed configurations, and configurations followed from other devices skip these nodes.
- The report names skipped items and explains why. Other items remain usable. A rule with recognizable conditions but an unavailable destination becomes a blocking rule to prevent unintended routing.
- Device settings determine ports, logging, and the virtual interface. These stay outside the import.
- `load-balance` becomes automatic low-latency selection, `relay` becomes nodes with `detour`, and Surge `smart` becomes `urltest`.
- `GEOIP` and `GEOSITE` reference remote [MetaCubeX/meta-rules-dat](https://github.com/MetaCubeX/meta-rules-dat) rule sets. Rivulet ignores source database files and skips rules matching the source region.
- Browser fingerprint settings don't affect import. TLS nodes use Chrome's fingerprint. Nodes with verification disabled keep that setting and are flagged in the node list.
- Without `MATCH`, unmatched Clash connections go directly, as in mihomo. In other formats, unmatched connections are blocked if no usable final route exists.
- Without DNS settings, Rivulet uses [default resolution](../reference/config/dns/index.md).

Import converts only rule set and subscription URLs. Content downloads at runtime. Check the report before applying.

## Node-only content

For node-only subscriptions and links, the kernel creates Node Selection (`节点选择`) with all nodes. It defaults to Auto Select (`自动选择`), which picks the lowest latency. A single fixed node needs no automatic group. In an existing configuration, you can add nodes to a new or existing group.

For share links, the app names a new group `导入的节点` and adds a number if the name is taken. The saved name is the same in every app language. Import preserves routing if the configuration has rules or `final` points to a destination other than `direct`.

Auto Select runs tests only while in use. Each round tests all nodes, up to ten at once, every ten minutes. Testing stops after 30 idle minutes. For large lists, increase the group's [`interval`](../reference/config/groups.md).

## Downloads

The default User-Agent is `rivulet/version (mihomo compatible)`. Providers typically return Clash configurations with rules for this value. Specify `--user-agent` to request different content.

`rivulet config convert` migrates older Rivulet configurations. The kernel also migrates them automatically at startup.
