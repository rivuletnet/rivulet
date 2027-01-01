# Match conditions

Conditions describe the destination, source, app, and current network. Different conditions within a rule must all match. For a condition with multiple values, any value can match.

```jsonc
{ "domain_suffix": ["example.org", "example.net"], "port": 443, "to": "direct" }
```

This page explains each category and where its information comes from. See [What rules can match](index.md#what-rules-can-match) for an overview. [DNS rules](../dns/rules.md#conditions) support most of these conditions.

## Domain names

Match the destination name without resolving it. Matching ignores case. These are the most common conditions. Place them before IP conditions.

<!-- fields:route_condition@domain,domain_suffix,domain_keyword,domain_wildcard,domain_regex -->

### `domain`

String or an array of the same type.

Exact domain match.

### `domain_suffix`

String or an array of the same type.

This domain and all its subdomains. `example.com` matches itself and `a.example.com` but excludes `badexample.com`. A leading dot, as in `.example.com`, makes no difference.

### `domain_keyword`

String or an array of the same type.

The domain contains this text.

### `domain_wildcard`

String or an array of the same type.

The domain matches this wildcard pattern. `*` matches any number of characters including dots. `?` matches one character.

### `domain_regex`

String or an array of the same type.

The domain matches this regular expression. Use syntax supported by both Go and Rust.

<!-- /fields -->

### Where names come from

Connections arriving through the virtual interface carry only a destination address. The kernel checks for a name in this order.

1. **Name supplied by the connection.** Apps using a proxy port or the system proxy usually provide a name directly.
2. **Virtual address.** An address assigned in response to a DNS query maps to exactly one name. Rivulet restores it when the connection arrives.
3. **Previous answers.** For real addresses, Rivulet looks up names from earlier queries by address.
4. **Initial data.** If none of these methods work and rules need a name, Rivulet reads the app's initial data for a TLS server name, HTTP `Host`, or QUIC handshake. This applies only to virtual interface connections. TCP accepts any port and waits up to 300 ms. QUIC name detection is limited to port 443.

Several sites can share an address, so step 3 may produce multiple names. If the rules give the same result for all of them, Rivulet uses that result. It reads initial data only when the results differ.

Before reading initial data, the kernel must acknowledge the connection to the app. The app can therefore see success before discovering that the destination is unreachable. Having [Rivulet answer DNS](../../device.md#virtual-interface) with the virtual interface reduces these cases. When browsers use their own encrypted DNS, the kernel lacks query history and must rely on initial data.

If no name is found, all domain conditions fail.

## IP addresses

Match the destination address. A domain destination remains unresolved by default, so the condition fails. Set `"resolve": true` on the rule to resolve it. See [Rules and DNS](index.md#rules-and-dns). IP entries in rule sets behave the same way.

<!-- fields:route_condition@ip_cidr,ip_is_private -->

### `ip_cidr`

String or an array of the same type.

Destination IP belongs to this range or matches a single IP. For domains the result depends on the rule's `resolve` setting.

### `ip_is_private`

Boolean.

Whether the destination is a private address.

<!-- /fields -->

`ip_is_private` can identify LAN destinations. To override a Tailscale subnet's route, specify `ip_cidr` or `preferred_by` explicitly.

Private ranges are `10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, and `fc00::/7`. They exclude loopback, link-local addresses, and Tailscale's `100.64.0.0/10`.

## Ports and protocols

`network` identifies the transport and `protocol` identifies the application protocol. You can combine them.

<!-- fields:route_condition@network,port,port_range,protocol,ip_protocol -->

### `network`

`tcp`, `udp`, `icmp`,  or an array of these values.

Transport protocol.

### `port`

Integer or an array of the same type.

Destination port.

### `port_range`

String or an array of the same type.

Inclusive destination port range in `"start:end"` form. Either end may be omitted, as in `":1024"` or `"8000:"`.

### `protocol`

Array of `tls`, `http`, `quic`, `bittorrent`, `dns`, `stun`.

Application protocol detected from the first data sent.

### `ip_protocol`

String, integer,  or an array of these values.

IP protocol by name or number, such as `tcp`, `udp`, `icmp`, `icmpv6`, `gre`, `esp`, or `sctp`. IPv6 ping uses `icmpv6`.

<!-- /fields -->

`network` set to `icmp` matches IPv4 and IPv6 ping. GRE, ESP, and similar protocols match no `network` value. Use `ip_protocol` for those. Proxy ports accept neither those protocols nor ping.

### Detecting application protocols

`protocol` identifies the app's initial data on any port. For example, block QUIC to encourage apps to switch to TCP.

```jsonc
{ "network": "udp", "protocol": ["quic"], "action": "reject" }
```

| Value | TCP | UDP |
| --- | --- | --- |
| `tls` | TLS handshakes, including HTTPS | Undetected |
| `http` | Plaintext HTTP/1.x requests | Undetected |
| `quic` | Undetected | QUIC v1 and v2, including HTTP/3 |
| `bittorrent` | Peer handshake | uTP and DHT |
| `dns` | DNS queries | DNS queries |
| `stun` | STUN messages | STUN messages, common in voice and video calls |

The kernel evaluates other conditions before reading data and does so only when the protocol still matters. TCP waits up to 300 ms. UDP inspects only the first packet to this destination. Server-first protocols such as SSH and SMTP incur the full delay, so add conditions such as ports to narrow the scope. For proxy port connections requiring detection, the kernel acknowledges success first.

The condition fails if data is insufficient or no listed protocol matches.

## Processes and apps

Match the app that opened the connection. Available information varies by platform.

| Platform | Available conditions |
| --- | --- |
| macOS | `package_name` (app identifier such as `com.apple.Safari`), `process_name`, `process_path` |
| Windows | `process_name` (including `.exe`), `process_path`. Both ignore case |
| Linux | `process_name`, `process_path` |
| Android | `package_name` |
| iOS | Unsupported. Always fails |

<!-- fields:route_condition@package_name,process_name,process_path -->

### `package_name`

Array of strings.

Case-sensitive app identifier. Package name on Android and bundle ID on macOS. Unsupported elsewhere.

### `process_name`

Array of strings.

Executable filename of the originating process. Case-sensitive except on Windows. Desktop only.

### `process_path`

Array of strings.

Full path to the originating executable. Case-sensitive except on Windows. Desktop only.

<!-- /fields -->

Prefer `package_name` on macOS. It covers app helpers and processes loading web content on behalf of the app. `process_name` matches only the process accessing the network, so `com.apple.WebKit.Networking` matches all apps using the system web component.

To share a configuration across platforms, put the different identifiers in `any`.

### Identifying apps

The kernel asks the system which process owns the connection's port only if a rule needs it. It checks once per connection and waits up to 250 ms. Identification can fail in these cases.

- The connection comes from a LAN or Tailscale peer. Only local connections arriving through the virtual interface or a loopback proxy port are identifiable.
- Insufficient permissions prevent querying system processes or those of other users.
- The connection has ended or the lookup timed out.
- Multiple Android apps share an identity.
- The traffic is ping or another IP protocol outside TCP and UDP.

If identification fails, the condition fails even inside `not`.

Android can also select which apps enter the VPN. Excluded apps bypass Rivulet entirely. See [Choosing VPN apps](../../../guide/capture.md#choosing-vpn-apps).

## Current network

Match the network the device is on, independently of the `network` transport condition. After switching networks, new connections use the new network's conditions. Existing ones are unaffected.

```jsonc
{ "wifi_ssid": "Office", "domain_suffix": "corp.example.org", "to": "direct" }
```

<!-- fields:route_condition@network_type,wifi_ssid -->

### `network_type`

`wifi`, `wired`, `cellular`, `other`,  or an array of these values.

Current network type. Wi-Fi, wired, cellular, or other.

### `wifi_ssid`

String or an array of the same type.

Exact, case-sensitive name of the current Wi-Fi network.

<!-- /fields -->

Reading Wi-Fi names requires location permission on macOS and Android. Linux and iOS need no such permission. The Windows app displays the Wi-Fi name, but the kernel cannot route by it. `network_type` needs no location permission.

On wired or cellular networks, `wifi_ssid` fails and its negation matches. When the name is unreadable or the current network is unknown, both fail.

## Source

Match where a connection came from, typically when serving a LAN proxy or forwarding traffic from Tailscale or WireGuard peers.

<!-- fields:route_condition@inbound,auth_user,source_ip_cidr,source_ip_is_private,source_port,source_port_range -->

### `inbound`

String or an array of the same type.

Name of the incoming listener or endpoint.

### `auth_user`

String or an array of the same type.

Username the client used to authenticate with the listener.

### `source_ip_cidr`

String or an array of the same type.

Source IP belongs to this range.

### `source_ip_is_private`

Boolean.

Whether the source address is private.

### `source_port`

Integer or an array of the same type.

Source port.

### `source_port_range`

String or an array of the same type.

Source port range in the same format as `port_range`.

<!-- /fields -->

### Distinguishing LAN devices

When other devices use this proxy through a [listener](../../listeners.md#allowing-lan-access), you can distinguish them in three ways.

- **Source address.** Set `source_ip_cidr` to the device's LAN address. Reserve the address on the router first.
- **Account.** Give each device or person a username and match it with `auth_user`. This works even if addresses change.
- **Listener.** Open multiple ports and match listener names using `inbound`.

For connections arriving through an endpoint, `inbound` is the endpoint name and the source is the peer's tailnet or tunnel address. Direct access to local services bypasses rules. See [Tailscale](../endpoints/tailscale.md#access-from-other-devices) and [WireGuard](../endpoints/wireguard.md#access-from-other-devices).

Local apps use the virtual interface or loopback address as the source. `auth_user` fails for connections without accounts.

## Rule sets and endpoints

<!-- fields:route_condition@rule_set,preferred_by -->

### `rule_set`

String or an array of the same type.

Rule set name. Matches if the set matches.

### `preferred_by`

String or an array of the same type.

Endpoint name. Matches destinations in its scope. Tailscale covers peer addresses and MagicDNS names, plus accepted subnets.

<!-- /fields -->

Rule sets can include ports, transports, and apps as well as domains and addresses. See [Supported conditions](../rule-sets.md#supported-conditions) by format.

For LAN and Tailscale, only blocking rules (`"action": "reject"` including `drop`, or `"to": "block"`) can identify the destination through a rule set. An entry must match the original address or name. A port or process alone is insufficient. Routing a set containing `100.64.0.0/10` to `direct` leaves Tailscale device routing unchanged.

`preferred_by` applies only to Tailscale endpoints and tracks changes in devices and subnets automatically. WireGuard has no automatic scope. Specify `ip_cidr` directly. Add port or app conditions to restrict matches. Other connections retain their default route. See [Restricting automatic routing](../endpoints/tailscale.md#restricting-automatic-routing).

## Mode

<!-- fields:route_condition@mode -->

### `mode`

String or an array of the same type.

Current mode. Defaults to `rule`. Change with `rivulet mode <mode>`.

<!-- /fields -->

## Combining conditions

When requiring every condition to match is too restrictive, use the following combinations. They can nest and accept only conditions, excluding actions such as `to`.

```jsonc
{
  "all": [
    { "rule_set": "China domains" },
    { "not": { "domain_suffix": "example.org" } }
  ],
  "to": "direct"
}
```

<!-- fields:route_condition@all,any,not -->

### `all`

Array of objects.

All conditions in this set must match.

### `any`

Array of objects.

Any condition in this set can match.

### `not`

Object.

Match when the nested condition fails.

<!-- /fields -->

`any` and `not` can appear alongside ordinary conditions. Each must still match. This rule matches connections from one app to either a specified site or a specified network.

```jsonc
{
  "package_name": ["com.example.app"],
  "any": [{ "domain_suffix": "example.org" }, { "ip_cidr": "203.0.113.0/24" }],
  "to": "Hong Kong"
}
```

## Missing information

When information is missing, the condition fails and evaluation continues. The effect of `not` depends on what is missing.

| Situation | Condition | Inside `not` |
| --- | --- | --- |
| App cannot be identified | Fails | Fails |
| Wi-Fi name unreadable or current network unknown | Fails | Fails |
| Several names share an address, results differ, and further detection fails | Fails | Fails |
| No domain name found | Fails | Matches |
| IP condition on an unresolved domain or failed lookup | Fails | Matches |
| Unknown application protocol | Fails | Matches |
| No account | Fails | Matches |

In the first three cases the kernel knows the information exists but cannot obtain it. Negating that uncertainty could misroute traffic. The last four cases count as the absence of a feature.

Take special care with IP conditions inside `not`. Without `resolve`, `{ "not": { "rule_set": "China addresses" }, "to": "Proxy" }` matches all destinations accessed by name, including sites in China.

If one condition inside `any` is indeterminate, another matching condition is enough.
