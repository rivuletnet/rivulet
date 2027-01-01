# Rules

Rules determine the route for each connection. Each entry in the `rules` array specifies which connections to match and what to do with them.

```jsonc
"rules": [
  { "domain": "ads.example.org", "action": "reject" },
  { "domain_suffix": "example.org", "to": "direct" },
  { "network": "udp", "to": "Hong Kong" }
],
"final": "Tokyo"
```

Rivulet evaluates each connection independently, including TCP, UDP, ping, and other IP protocols. Connections from one app can take different routes, as can connections to one site from different apps. A UDP session with multiple destinations gets a separate decision for each.

A multi-destination UDP session tracks up to 4,096 destinations and evaluates routes for up to 256 at once. During evaluation it queues up to 32 packets per destination and 4,096 per session, with a combined buffer limit of 4 MiB. New packets beyond the limits are dropped. Existing routes keep forwarding. At capacity, new destinations can replace the earliest rejected ones or reuse slots freed when idle outbound sessions close.

A rule combines conditions with an action. The following sections list both.

## What rules can match

| Category | Matches | Conditions |
| --- | --- | --- |
| Domain | Exact names, subdomains, text, wildcards, regular expressions | [`domain`, `domain_suffix`, `domain_keyword`, `domain_wildcard`, `domain_regex`](conditions.md#domain-names) |
| Destination address | Single IPs, ranges, private addresses | [`ip_cidr`, `ip_is_private`](conditions.md#ip-addresses) |
| Transport and ports | TCP, UDP, ping, other IP protocols such as GRE and ESP, individual ports or ranges | [`network`, `ip_protocol`, `port`, `port_range`](conditions.md#ports-and-protocols) |
| Application protocol | TLS, HTTP, QUIC, BitTorrent, DNS, STUN on any port | [`protocol`](conditions.md#detecting-application-protocols) |
| App | Originating app or process, except on iPhone and iPad | [`package_name`, `process_name`, `process_path`](conditions.md#processes-and-apps) |
| Current network | Wi-Fi, wired, cellular, or a particular Wi-Fi name | [`network_type`, `wifi_ssid`](conditions.md#current-network) |
| Source | LAN device, account, listener, or endpoint | [`source_ip_cidr`, `source_ip_is_private`, `source_port`, `source_port_range`, `auth_user`, `inbound`](conditions.md#source) |
| Rule set | Independently stored or maintained lists such as regional sites and addresses | [`rule_set`](conditions.md#rule-sets-and-endpoints) |
| Endpoint scope | Tailscale devices and accepted subnets | [`preferred_by`](conditions.md#rule-sets-and-endpoints) |
| Mode | Manually selected state | [`mode`](#mode) |

See [Match conditions](conditions.md) for how Rivulet obtains this information and when it's unavailable.

### Combining conditions

Any value within one condition can match. Different conditions in one rule must all match. This rule matches TCP connections to either of two sites on office Wi-Fi.

```jsonc
{
  "wifi_ssid": "Office",
  "network": "tcp",
  "domain_suffix": ["example.org", "example.net"],
  "to": "direct"
}
```

There is no implicit OR between conditions. For example, `domain_suffix` and `ip_cidr` must both match when specified together. Use `any` for alternatives and `not` for negation. Both can nest with `all`. See [Combining conditions](conditions.md#combining-conditions).

### What rules cannot match

- **URL paths and page content.** Rules see connections. Rivulet does not decrypt HTTPS.
- **Countries and regions.** The kernel has no built-in regional database. Reference a suitable [rule set](../rule-sets.md).
- **Changes after connection setup.** The initial route stays fixed regardless of traffic volume, speed, or duration.

Rules apply only to traffic reaching Rivulet, which depends on the [capture method](../../../guide/capture.md).

## Routing actions

| Setting | Result |
| --- | --- |
| `"to": "direct"` | Connect directly from this device |
| `"to": "node-name"` | Forward through a [node](../nodes/index.md), optionally via a [previous hop](../nodes/common.md#previous-hop) to form a proxy chain |
| `"to": "group-name"` | Let a [group](../groups.md) use a manual selection, the lowest-latency member, or the first available member |
| `"to": "subscription-name"` | Use the group automatically created by a [subscription](../subscriptions.md) |
| `"to": "endpoint-name"` | Reach devices, subnets, or the internet through [Tailscale or WireGuard](../endpoints/index.md) |
| `"action": "reject"` | Block immediately and return an error to the app. `"to": "block"` does the same. Include `block` in a group for manual switching |
| `"action": "reject"` with `"method": "drop"` | Block silently. The app waits until timeout |

Without explicit DNS servers, domain blocking starts at lookup time. A query through the virtual interface receives an empty answer, so the app usually never connects. Both rejection methods then behave identically.

### UDP and ping

After a match, delivery depends on protocol support at the selected destination.

| Destination | TCP | UDP | Ping | Other IP protocols |
| --- | --- | --- | --- | --- |
| `direct` | Yes | Yes | Yes | Yes, except on Android |
| Node | Yes | Depends on [protocol](../nodes/index.md#supported-protocols) | TrustTunnel and MASQUE only | No |
| Tailscale, WireGuard | Yes | Yes | Yes | No |
| Group | Current member | May [choose another member](../groups.md#udp) without automatically switching to Direct | Depends on current member | Depends on current member |

An unsupported protocol causes rejection. Rivulet neither falls back to Direct nor evaluates later rules.

You can write separate rules per protocol. `network` selects TCP, UDP, or ping. Other protocols such as GRE require `ip_protocol` because no `network` value matches them. Omitting both conditions covers all protocols.

## Common tasks

Add these entries to `rules`, replacing the names with ones in your configuration.

| Goal | Rule |
| --- | --- |
| Connect directly to a site and its subdomains | `{ "domain_suffix": "example.org", "to": "direct" }` |
| Connect directly to sites and addresses in a region | Use two rule set references. See [Direct access to sites in China](../../../examples/index.md#direct-access-to-sites-in-china) |
| Pin an app to a node | `{ "package_name": ["com.example.app"], "to": "Hong Kong" }`. Use `process_name` on Windows and Linux |
| Proxy an app except for one site | `{ "package_name": ["com.example.app"], "not": { "domain_suffix": "example.org" }, "to": "Proxy" }` |
| Use a separate route for games and voice | `{ "network": "udp", "to": "UDP outbound" }`. See [examples](../../../examples/index.md#a-separate-node-for-games-and-voice) |
| Encourage browsers to switch from QUIC to TCP | `{ "network": "udp", "protocol": ["quic"], "action": "reject" }` |
| Keep BitTorrent off the proxy | `{ "protocol": ["bittorrent"], "to": "direct" }` |
| Reach internal domains directly on office Wi-Fi | `{ "wifi_ssid": "Office", "domain_suffix": "corp.example.org", "to": "direct" }` |
| Change a site's route on cellular data | `{ "network_type": "cellular", "domain_suffix": "example.org", "to": "Hong Kong" }` |
| Give a LAN TV its own node | `{ "source_ip_cidr": "192.168.1.20", "to": "Hong Kong" }`. Enable a [listener](../../listeners.md#allowing-lan-access) first |
| Reach the office subnet via WireGuard | `{ "ip_cidr": "10.42.0.0/16", "to": "office" }`. See [WireGuard](../endpoints/wireguard.md) |
| Use a Tailscale exit for selected sites | `{ "domain_suffix": "example.org", "to": "Home network" }`. See [Exit nodes](../endpoints/tailscale.md#exit-nodes) |
| Proxy peers using this device as their exit | `{ "inbound": "Home network", "to": "Hong Kong" }`. See [Access from other devices](../endpoints/tailscale.md#access-from-other-devices) |
| Switch to global proxy mode on demand | `{ "mode": "global", "to": "Proxy" }`. See [Mode](#mode) |
| Reroute a site for one hour | Use a [temporary change](../../../guide/changes.md#temporary-changes) that expires automatically without editing the file |

## Matching order

Rules run from top to bottom. The first match determines the route. Put narrower rules before broader ones. `rivulet config check` identifies rules that can never match, taking rule set contents into account.

Two destination classes have default routes in every mode.

- Private LAN addresses, link-local addresses, `lan`, `local`, `home.arpa`, and their subdomains go directly by default.
- Addresses and names covered by a [Tailscale endpoint](../endpoints/tailscale.md#automatic-routing) go to that endpoint by default. For overlaps, prefix length and the current subnet determine the default first.

For these destinations the kernel considers only rules explicitly covering the original target. For addresses, use `ip_cidr`, `preferred_by`, or, for LAN only, `ip_is_private`. For names use domain conditions or `preferred_by`. Names from inspection or reverse lookup and addresses obtained through resolution cannot replace the original target.

The destination condition must itself match and cannot be inside an odd number of `not` levels. If only a port or protocol in `any` matches, the kernel skips the rule. A rule set alone can specify LAN or Tailscale targets only when [blocking destinations](conditions.md#rule-sets-and-endpoints).

Other rule conditions must still hold. This rule blocks only port 22 on the specified subnet. Port 80 on that subnet still goes directly, even with `final` set to `block`.

```jsonc
{
  "rules": [{ "ip_cidr": "192.168.1.0/24", "port": 22, "action": "reject" }],
  "final": "block"
}
```

`rivulet config plan --all` lists default routes and rules that may apply first. Use `rivulet why -v 192.168.1.5:22` to inspect one destination.

## Final route

`final` handles unmatched connections. Like `to`, it accepts a node, group, endpoint, subscription, `direct`, or `block`. It's required unless you use a [managed configuration](../managed.md) or follow another device.

Unmatched LAN and Tailscale addresses and names retain their own defaults regardless of `final`. Without explicit DNS servers, routing also determines app DNS answers. See [Decisions at query time](#decisions-at-query-time).

## Rules and DNS

Evaluating IP conditions may require DNS, and answering app DNS queries may require a routing decision.

### Resolution during rule evaluation

Domain rules compare names without resolution. IP rules need a destination address.

- When an app connects to an IP, the rule applies immediately.
- For domain destinations the default is to skip resolution and fail IP conditions. Set `"resolve": true` to resolve first. Any matching address suffices. Resolution failure means no match. Each connection needs at most one such lookup.

Resolved addresses serve only to evaluate rules. If the connection then goes to a node, the node still receives the domain name.

Place domain rules before rules requiring resolution. A decision based on the domain saves lookup time and avoids lookup failures.

### Decisions at query time

Without `dns.servers`, the kernel evaluates the same rules when an app looks up a domain. Direct routes return real addresses and proxied routes return virtual addresses. See [Default answers](../dns/index.md#default-answers).

At lookup time, only the domain, query source, current network, and mode are known. Rules relying on app, port, transport, or application protocol cannot match yet. The remaining rules determine the answer. Once a connection arrives, Rivulet evaluates all rules again and uses this second decision for routing.

The results can differ. For example, a domain may normally go directly, but an app rule may send one connection through a node. The app already received a real address, so that address reaches the node in place of the name. To have the node resolve these domains, add a domain rule for them.

## Mode

A mode is a name you can switch at any time. The default is `rule`. Only rules with a `mode` condition respond to it. For example, put this rule first and switch to `global` to send all connections except LAN and Tailscale destinations to Proxy.

```jsonc
{ "mode": "global", "to": "Proxy" }
```

Choose any mode names and switch in the app or with `rivulet mode global`. Combine `mode` with other conditions to reroute UDP only in `game` mode, for example.

## Parameters

Besides match conditions, each rule accepts the following parameters. Add `name` to identify it in connection details and statistics. Use `disabled` to suspend it temporarily.

<!-- fields:route_rule@name,action,to,method,resolve,disabled -->

### `name`

Optional, string.

Rule name shown in diagnostics and statistics. Names must be unique to edit rules by name.

### `action`

Optional. Allowed values are `route` or `reject`. Default is `route`.

Action on match. `route` sends the connection to `to` and `reject` blocks it.

### `to`

Conditionally required, string.

Destination required when `action` is `route`. Accepts a node, group, endpoint, subscription name, `direct`, or `block`.

### `method`

Optional. Allowed values are `default` or `drop`. Default is `default`.

Rejection method for `reject` only. `default` returns an immediate error and `drop` sends no response.

### `resolve`

Optional, boolean. Default is `false`.

Whether to resolve domain destinations before testing IP conditions. When enabled, any matching address suffices. Otherwise IP conditions fail for domains.

### `disabled`

Optional, boolean. Default is `false`.

Disable this rule while keeping it in the configuration.

<!-- /fields -->

## Inspecting results

- Connection details show which rule matched each connection.
- `rivulet why -v <destination>` explains each rule's result. It lacks the originating app, so it cannot evaluate app rules. For actual connections, [look up the connection ID](../../../guide/connections.md#why-this-route).
- `rivulet rules list` shows hit counts. Consider removing rules that stay at zero over time.
- `rivulet rules preview <file>` tests another configuration against recent real connections and lists those whose routes would change.

## Limitations

- Multicast and broadcast traffic bypasses rules. Device discovery (mDNS and SSDP) uses the local network interface.
- With the virtual interface enabled on macOS, iPhone, and Android, the system sends current-subnet traffic directly, outside routing rules.
- New connections use edited rules immediately. For existing connections, see [Existing connections](../../../guide/changes.md#existing-connections).
