# DNS rules

DNS rules select a server or reject a query. Like [routing rules](../rules/index.md), they run from top to bottom until one matches. With no match, LAN and MagicDNS names use their respective default resolvers and other queries use `dns.final`.

```jsonc
"dns": {
  "servers": [
    { "name": "Local network", "type": "system" },
    { "name": "Office", "type": "udp", "server": "10.0.0.53" }
  ],
  "rules": [
    { "domain_suffix": "corp.example.org", "server": "Office" }
  ],
  "final": "Local network"
}
```

This sends internal company names to the corporate server and everything else to the current network's DNS.

## Conditions

Most routing [conditions](../rules/conditions.md) work here. Common choices include domains, rule sets, the current network (`network_type`, `wifi_ssid`), mode, and the source device or listener (`source_ip_cidr`, `inbound`). For example, use this rule if the corporate server works only on office Wi-Fi.

```jsonc
{ "wifi_ssid": "Office", "domain_suffix": "corp.example.org", "server": "Office" }
```

Some conditions behave differently in DNS rules.

- `protocol`, `process_name`, `process_path`, and `package_name` are unsupported because queries carry no app identity.
- `ip_cidr`, `ip_is_private`, and IP entries in rule sets cannot match before an address is available. Even `"resolve": true` has no effect. To select a server by returned addresses, use `accept` in a [server group](servers.md#server-groups).
- App queries lack the subsequent connection's port, so destination port rules cannot match. For app queries, `network` describes whether the query itself uses UDP or TCP.
- `preferred_by` can also refer to a `tailscale` server. It matches all names the server handles, including split DNS suffixes.

DNS rules add two conditions.

<!-- fields:dns_condition@query_type,origin -->

### `query_type`

String, integer, or an array of these values.

Record type by name or number, such as `A`, `AAAA`, or `HTTPS`.

### `origin`

`hijack`, `route`, `outbound`, or an array of these values.

Query origin. `hijack` indicates app queries, `route` indicates resolution for routing, and `outbound` indicates resolution to reach a node or direct destination.

<!-- /fields -->

The following table summarizes `origin`.

| Value | Query source |
| --- | --- |
| `hijack` | An app via the virtual interface or a DNS listener |
| `route` | A routing rule evaluating an IP condition |
| `outbound` | An outbound connection, including direct destinations and nodes' own hostnames |

## Blocking queries

`"action": "reject"` blocks matching queries. The default response is REFUSED. Set `method` to `drop` to send no response. This example prevents apps from obtaining IPv6 addresses for a domain.

```jsonc
{ "domain_suffix": "example.org", "query_type": "AAAA", "action": "reject" }
```

DNS blocking affects only apps using Rivulet for resolution. For apps connecting to an IP directly or using their own encrypted DNS, block connections with [routing rules](../rules/index.md). Without `servers`, domains blocked by routing rules already receive empty answers, so no additional DNS rule is needed.

## Resolving node hostnames

By default the current network resolves node and WireGuard peer hostnames outside the proxy. For a node reached through another node, the previous hop resolves the name.

Only rules explicitly setting `origin` affect these lookups. Domain-only rules, `dns.hosts`, and `dns.final` do not apply.

```jsonc
{ "origin": "outbound", "server": "Encrypted" }
```

The resolver must be reachable before connecting to the node to avoid a circular dependency. Use `rivulet dns query node.example.org --origin outbound` to inspect the result.

## LAN names

By default, `lan`, `local`, `home.arpa`, and their subdomains use local network DNS. MagicDNS names and split DNS suffixes managed by a Tailscale endpoint use that endpoint.

For these names, the kernel only checks rules that explicitly cover the name via a domain condition, `preferred_by`, or a blocking rule set. It skips rules specifying only record type, mode, or source. For example, if a rule blocks only AAAA queries for `nas.lan`, A queries still go to local network DNS, bypassing `dns.final`.

Linux can automatically detect other corporate DNS suffixes. See [Current network DNS](servers.md#current-network-dns). Other systems require rules like the example above.

## Parameters

In addition to conditions, each rule accepts the following parameters.

<!-- fields:dns_rule@name,action,server,method,resolve,disabled -->

### `name`

Optional, string.

Rule name shown in diagnostics and statistics. Names must be unique to edit rules by name.

### `action`

Optional. Allowed values are `route` or `reject`. Default is `route`.

Action on match. `route` sends the query to `server` and `reject` blocks it.

### `server`

Conditionally required, string.

Name of the DNS server to answer the query. Required when `action` is `route`.

### `method`

Optional. Allowed values are `refused` or `drop`. Default is `refused`.

Rejection method for `reject` only. `refused` returns REFUSED and `drop` sends no answer.

### `resolve`

Optional, boolean. Default is `false`.

DNS rules do not resolve the queried name. Destination IP conditions never match, regardless of this setting.

### `disabled`

Optional, boolean. Default is `false`.

Disable this rule while keeping it in the configuration.

<!-- /fields -->
