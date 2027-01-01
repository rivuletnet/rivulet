# DNS

`dns` controls who answers name lookups. You can usually omit it. The kernel bases its answers on the route for each domain and lets proxy nodes resolve names whenever possible.

## What you can configure

| Goal | Setting |
| --- | --- |
| Return addresses consistent with routing | No settings required. See [Default answers](#default-answers) |
| Use plain, encrypted, or local network DNS | [`servers`](servers.md) |
| Send different domains to different servers | [DNS rules](rules.md) can also distinguish networks, source devices, modes, and query types |
| Query several servers at once and check returned addresses | [Server groups](servers.md#server-groups) |
| Map a domain to a fixed address | [`hosts`](#fixed-addresses) |
| Block queries for a domain | [Blocking queries](rules.md#blocking-queries) |
| Send DNS queries through a proxy | Server [`detour`](servers.md#plain-and-encrypted-dns). Routing rules apply if omitted |
| Use only IPv4 or prefer IPv6 | [`strategy`](#strategy) applies to all connections |
| Choose how to resolve a node's own hostname | [Rules with `origin` set to `outbound`](rules.md#resolving-node-hostnames) |
| Serve DNS to LAN devices | A [`dns` listener](../../listeners.md) |
| Adjust caching | [Cache](servers.md#cache) |

DNS determines which address an app receives. [Rules](../rules/index.md) still determine where the connection goes. Selecting a DNS server does not change that route.

## Default answers

Without `servers`, the kernel checks the route for the domain before answering queries from the virtual interface and DNS listeners.

| Route | Answer |
| --- | --- |
| Direct | A real address from the current network's DNS |
| Proxy | A virtual address with a one-second lifetime. Rivulet recovers the original name at connection time |
| Decision requires the destination IP | A virtual address first. Rivulet resolves the name and decides when the connection arrives. This may query the current network's DNS |
| Block | Successful response with no records |

The kernel assigns virtual addresses, also called FakeIP addresses, that have meaning only on this device. If the node supports hostnames, the kernel passes the original name to it for resolution.

When a node such as Tsubasa or WireGuard needs a destination IP, the kernel queries Cloudflare through the selected node using DNS over HTTPS (`cloudflare-dns.com`). It connects to `1.1.1.1` or `2606:4700:4700::1111` without first resolving the server name locally. Each node and Direct have separate caches.

If the node cannot reach this resolver, the query fails without falling back to local network DNS. For an internal-only tunnel, [specify a reachable server](#choosing-servers).

Some queries get special handling.

- LAN names (`lan`, `local`, `home.arpa`, and their subdomains) default to local network DNS. Tailscale device names default to the corresponding endpoint. Rules explicitly matching these names take precedence. For example, a routing rule blocking `nas.lan` gives apps an empty answer for that name.
- Local network DNS resolves the nodes' own hostnames. See [Resolving node hostnames](rules.md#resolving-node-hostnames).
- After a proxy connection fails, the kernel checks with authoritative servers in the background through the same outbound route. If they confirm the name does not exist, it returns NXDOMAIN for up to five minutes. Switching modes or applying a configuration clears those results.
- The three names used by Firefox and iCloud Private Relay for network detection (`use-application-dns.net`, `mask.icloud.com`, and `mask-h2.icloud.com`) receive NXDOMAIN to prevent those services from bypassing local DNS.
- Default answers depend only on the domain, query source, current network, and mode. Rules for apps, ports, and transport protocols can only be evaluated at connection time. See [Rules and DNS](../rules/index.md#decisions-at-query-time).
- When direct IPv6 fails, Rivulet can return only IPv4 addresses. See [Automatic network adjustments](../../../guide/runtime-adaptation.md).

## Choosing servers

Set `servers` to use a particular encrypted resolver or send internal company names to a corporate server.

```jsonc
"dns": {
  "servers": [{ "name": "Encrypted", "type": "doh", "server": "dns.example.org" }],
  "final": "Encrypted"
}
```

Once you specify servers, they answer app queries independently of the route and `final` becomes mandatory. LAN names, Tailscale device names, and entries in `hosts` retain their special handling. With multiple servers, [DNS rules](rules.md) assign domains to servers. See [DNS servers](servers.md) for available types.

Remove `servers` to restore the defaults. Setting only `strategy`, `hosts`, or rejection rules leaves default resolution in place.

## Fixed addresses

Use `hosts` to assign fixed addresses to domains, often for LAN devices.

```jsonc
"dns": { "hosts": { "nas.example.org": ["192.168.1.10"] } }
```

The lookup order is `dns.hosts`, the system hosts file, then DNS rules. Names must match exactly, ignoring case. A match without a usable address returns an empty answer, so an empty list can mask a system hosts entry.

On macOS, Linux, and Windows, Rivulet reloads the system hosts file on changes. `rivulet config check` reports unrecognized lines. Android and iOS ignore the system hosts file.

## Circular dependencies

If reaching a DNS server requires a node whose hostname that server must resolve, each waits for the other. Rivulet rejects the configuration and reports the complete cycle. `rivulet config plan` also lists queries that may bypass the proxy.

If `final` points to a server answering only tailnet names, rules must send other names elsewhere.

## Parameters

<!-- fields:dns -->

### `final`

Optional, string.

Server to use when no rule matches. Required with `servers`.

### `hosts`

Optional, object.

Fixed addresses for exact domain names. Takes precedence over the system hosts file and DNS rules.

### `rules`

Optional, array of objects.

DNS rules in evaluation order. The first match wins.

### `servers`

Optional, array of objects.

DNS servers.

### `strategy`

Optional. Allowed values are `prefer_ipv4`, `prefer_ipv6`, `ipv4_only`, or `ipv6_only`. Default is `prefer_ipv4`.

Address family selection for all connections.

### `suppress_https_records`

Optional, boolean. Default is `true`.

Return empty answers to app queries for HTTPS records so apps cannot bypass routing using addresses in those records.

### `system_hosts`

Optional, boolean. Default is `true`.

Use the system hosts file and reload it on changes. Has no effect on Android or iOS.

<!-- /fields -->

`rivulet dns query example.org` shows the answer for a domain and how Rivulet chose it.
