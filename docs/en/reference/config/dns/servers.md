# DNS servers

`dns.servers` declares available resolvers. You can usually omit it. See [Default answers](index.md#default-answers).

```jsonc
"servers": [
  { "name": "Encrypted", "type": "doh", "server": "dns.example.org" },
  { "name": "Office", "type": "udp", "server": "10.0.0.53" }
]
```

| `type` | Source of answers |
| --- | --- |
| `udp`, `tcp` | Plain DNS |
| `dot`, `doh` | Encrypted DNS over TLS or HTTPS |
| `system` | Current network DNS |
| `group` | Query multiple servers concurrently and select an acceptable answer |
| `fakeip` | Assign a virtual address |
| `tailscale` | Tailscale MagicDNS |

Each server has its own cache. Configuration changes invalidate only the caches of affected servers.

## Plain and encrypted DNS

If `server` is a hostname, local network DNS resolves it by default. Use `bootstrap` to provide IP addresses directly or specify another server to resolve it.

Routing rules select the outbound route by default. With `detour` set, the specified outbound handles both queries and server name resolution, so `bootstrap` cannot be set.

<!-- fields:dns_server:udp,tcp,dot,doh -->

### `name`

Required, string.

Name used by rules, `detour`, groups, and the command line to refer to this node.

### `type`

Required, `udp`, `tcp`, `dot`, `doh`.

### `server`

Required, string.

Server IP address or hostname. By default, the current network resolves hostnames for direct connections and the proxy resolves them for proxied connections.

### `bootstrap`

Optional, string or an array of the same type.

IP addresses for the server name or another resolver to look it up. Invalid if `server` is an IP address or `detour` is set.

### `cache`

Optional, object.

Cache settings for this server. Each server has a separate cache.

### `client_subnet`

Optional, string.

Client subnet (ECS) sent with the query. Accepts an IP or address range.

### `detour`

Optional, string.

Outbound route to the server. Defaults to routing rules, except when resolving node hostnames, which uses Direct.

### `port`

- For `udp` and `tcp`, optional integer. Default is `53`.
- For `dot`, optional integer. Default is `853`.
- For `doh`, optional integer. Default is `443`.

Server port.

### `timeout`

Optional, string. Default is `5s`.

Deadline for one query, such as `500ms` or `5s`.

### `tls`

Optional, object. Applies only to `dot`, `doh`.

TLS settings. Always uses Chrome's TLS fingerprint.

#### `tls.certificate`

Optional, string. Applies only to `dot`, `doh`.

Additional trusted CA certificate in PEM format for a self-hosted server.

#### `tls.server_name`

Optional, string. Applies only to `dot`, `doh`.

TLS server name. Defaults to `server`.

### `path`

Optional, string. Default is `/dns-query`. Applies only to `doh`.

Request path.

<!-- /fields -->

## Current network DNS

`system` queries the servers currently used by the system in order.

With systemd-resolved on Linux, VPNs or corporate networks can assign domains to an interface. Only that interface's resolvers receive queries for these domains and their subdomains.

- The longest matching domain wins.
- If none of those servers respond, the lookup fails without trying other servers.
- Connecting or disconnecting a VPN updates the mapping automatically.
- Queries use plain DNS even if the interface also has DNS over TLS configured.

Run `resolvectl status` to inspect each interface's domains and servers. Other systems use only default resolvers. Add [DNS rules](rules.md) for internal corporate suffixes.

<!-- fields:dns_server:system@!name,type -->

### `cache`

Optional, object.

Cache settings for this server. Each server has a separate cache.

### `client_subnet`

Optional, string.

Client subnet (ECS) sent with the query. Accepts an IP or address range.

### `detour`

Optional, string.

Outbound route for queries. Defaults to Direct.

### `timeout`

Optional, string. Default is `5s`.

Deadline for one query, such as `500ms` or `5s`.

<!-- /fields -->

## Server groups

`group` queries all members of `servers` in parallel and uses the first answer that passes validation.

`accept` sets IP criteria. `all_ips` requires all addresses to match, while `any_ip` requires at least one. Answers without addresses pass. If none pass, Rivulet uses the server in `otherwise`.

Timeouts, SERVFAIL, and REFUSED count as failures. LAN device names usually resolve to private addresses. If `accept` excludes private addresses, first route these names to a LAN resolver with DNS rules.

FakeIP servers cannot be group members or serve as `bootstrap`.

<!-- fields:dns_server:group@!name,type -->

### `servers`

Required, array of strings.

Servers to query in parallel.

### `accept`

Optional, object.

Answer criteria. Set exactly one of `all_ips` and `any_ip`. Answers without addresses pass.

#### `accept.all_ips`

Optional, object.

Condition every address must satisfy.

#### `accept.any_ip`

Optional, object.

Condition at least one address must satisfy.

### `cache`

Optional, object.

Cache settings for this server. Each server has a separate cache.

### `fail_on_nxdomain`

Optional, boolean. Default is `false`.

Treat NXDOMAIN as failure. By default it's a valid answer.

### `otherwise`

Optional, string.

Fallback when no answer passes. Can be another group.

### `speculative`

Optional, boolean. Default is `true`.

Query `otherwise` in advance to reduce fallback delay.

<!-- /fields -->

### Answer conditions

`all_ips` and `any_ip` accept the following conditions.

<!-- fields:ip_condition -->

### `all`

Array of objects.

All conditions in this set must match.

### `any`

Array of objects.

Any condition in this set can match.

### `ip_cidr`

String or an array of the same type.

Address falls within this range.

### `ip_is_private`

Boolean.

Whether the address is private.

### `not`

Object.

Match when the nested condition fails.

### `rule_set`

String or an array of the same type.

Rule set name. Only IP entries apply.

<!-- /fields -->

## MagicDNS

Configuring a [Tailscale endpoint](../endpoints/tailscale.md) automatically enables tailnet device names, split DNS suffixes, and reverse lookups for tailnet addresses. Declare a `tailscale` server only to allow short names or forward other names to the tailnet's default resolver.

If several servers use the same endpoint, automatic handling uses the first. Upstream servers can use plain DNS or DNS over HTTPS.

<!-- fields:dns_server:tailscale@!name,type -->

### `endpoint`

Required, string.

Tailscale endpoint name.

### `accept_default_resolvers`

Optional, boolean. Default is `false`.

Forward names outside the tailnet to its default resolver. If disabled, those names receive NXDOMAIN.

### `accept_search_domain`

Optional, boolean. Default is `false`.

Allow short names without a domain suffix. The control server's search domains complete them.

### `detour`

Optional, string.

Outbound route for queries to upstream servers outside the tailnet.

<!-- /fields -->

## FakeIP

`fakeip` allocates a virtual address per domain. When a connection arrives, Rivulet recovers the name and passes it to the outbound. Without `servers`, the kernel uses virtual addresses automatically.

- Virtual addresses answer only app queries. `route` and `outbound` queries need real addresses and skip rules pointing to FakeIP.
- Set `inet4_range` or `inet6_range` to `null` to return empty answers for the corresponding family.
- With an explicit `fakeip` server, mappings persist locally across restarts. Rivulet keeps up to 65,536 domains, evicting older ones first. Automatic mappings live only in memory. The kernel reassigns them after restarting, so apps using stale addresses may fail to connect.
- Upstream networks such as routers can also return virtual addresses. Without `servers`, if a direct domain resolves into a local virtual range, the app receives a locally assigned virtual address. Rivulet resolves the name upstream again when connecting.
- A connection to an unmapped virtual address fails with `route.fakeip_unmapped`.

Automatic ranges avoid existing local networks. For each family, Rivulet picks the first free range in the following order.

| Address family | Candidates in order |
| --- | --- |
| IPv4 | `198.18.0.0/15`, `10.252.0.0/15`, `172.28.0.0/15`, `10.248.0.0/15` |
| IPv6 | `2001:2::/48`, `fd31:7269:7601::/48`, `fd5b:8ac3:1401::/48`, `fda7:22c4:9b01::/48` |

If all candidates are occupied, queries for that family receive empty answers. Manually configured ranges never change automatically. `rivulet config check` warns about overlap with local networks.

On macOS and Linux, disabling capture restores system DNS and routes immediately. Virtual ranges stay active for one minute for apps that still cache virtual addresses. During that minute, Rivulet resolves those connections and sends them directly. If local network DNS also returned addresses in a range, Rivulet releases it immediately to avoid intercepting newly resolved connections.

<!-- fields:dns_server:fakeip@!name,type -->

### `inet4_range`

Optional, string or null. Default is `198.18.0.0/15`.

IPv4 virtual range with at least eight addresses. `null` disables IPv4. Cannot be `null` together with `inet6_range`.

### `inet6_range`

Optional, string or null. Default is `2001:2::/48`.

IPv6 virtual range with at least eight addresses. `null` disables IPv6. Cannot be `null` together with `inet4_range`.

### `ttl`

Optional, integer. Default is `30`.

Answer lifetime (TTL) in seconds. Must be positive.

<!-- /fields -->

## Cache

`udp`, `tcp`, `dot`, `doh`, `system`, and `group` support `cache` to customize caching.

<!-- fields:dns_cache -->

### `enabled`

Optional, boolean. Default is `true`.

Whether to cache answers.

### `max_stale`

Optional, string. Default is `24h`.

Stop reusing results once they have been expired for this long.

### `max_ttl`

Optional, integer.

Maximum cache lifetime in seconds. Must be at least `min_ttl`.

### `min_ttl`

Optional, integer. Default is `0`.

Minimum cache lifetime in seconds.

### `serve_stale`

Optional, boolean. Default is `true`.

Return the stale result after expiration while refreshing it in the background.

<!-- /fields -->
