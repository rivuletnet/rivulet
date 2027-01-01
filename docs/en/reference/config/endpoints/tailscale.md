# Tailscale

A Tailscale endpoint joins your device to a tailnet for direct communication with peers. Rivulet supports both the official Tailscale service and Headscale without a separate Tailscale client.

```jsonc
"endpoints": [
  { "name": "Home network", "type": "tailscale", "accept_routes": true }
]
```

After declaring the endpoint, sign in through the app or run `rivulet tailscale login` for a sign-in link. Set the device name, exit node, and advertised subnets in [Device settings](../../device.md#local-endpoint-identity).

## Automatic routing

Peers' tailnet addresses, MagicDNS names, and subnets accepted through `accept_routes` go to the endpoint automatically, even in Global mode.

- For overlapping ranges the longest prefix wins. Ties favor the device's current subnet, then Tailscale, then other LAN addresses.
- Each endpoint signs in separately. For identical ranges, the first endpoint declared wins.
- Only [rules explicitly covering the destination](../rules/index.md#matching-order) are checked. With no match, automatic routing takes precedence over `final`.

`rivulet config plan --all` lists each endpoint's default routes and rules that may apply first.

### Accessing advertised subnets

Other devices can advertise their subnets, such as `192.168.1.0/24` at home. Set `accept_routes` to `true` to send traffic to these subnets through the endpoint automatically, including newly advertised subnets. Otherwise normal routing applies, with private addresses going directly by default.

To accept only some subnets, write a rule routing the remaining ranges away from the endpoint.

```jsonc
{ "ip_cidr": "10.20.0.0/16", "to": "direct" }
```

### Restricting automatic routing

Use `preferred_by` to match the endpoint's addresses and names, then restrict access by app, port, or network. These rules allow only `ssh` to reach port 22 on the tailnet and leave other ports unrestricted.

```jsonc
"rules": [
  { "preferred_by": "Home network", "port": 22, "process_name": ["ssh"], "to": "Home network" },
  { "preferred_by": "Home network", "port": 22, "action": "reject" }
]
```

Neither rule matches other ports, so they still use automatic routing.

## While on an advertised subnet

When your LAN is also a subnet advertised by a peer, connections to local devices go directly, even if the advertising peer is offline. After you leave, the same addresses go through Tailscale.

On another network with the same address range, traffic reaches the current LAN without Tailscale encryption or authentication. On untrusted networks, use tailnet addresses or MagicDNS names.

## How peers connect

Peers start over a DERP relay while attempting a direct connection. They switch to Direct when possible and fall back to the relay without disconnecting if the direct path fails. Rivulet requests port mappings on routers supporting NAT-PMP, PCP, or UPnP to improve direct connectivity. It probes again after network changes.

`rivulet tailscale status` shows direct or relayed connectivity for each peer. A `pq` marker indicates a post-quantum handshake, enabled automatically when both peers support it.

Control server and relay connections follow routing rules by default. Use `detour` to specify an outbound. Direct peer traffic bypasses `detour`. If `final` is `block`, set `detour` so the endpoint can sign in.

## When the control server is unavailable

Rivulet continues using the last saved network information, even after restart. New devices, addresses, and permission changes become visible on reconnection. Invalidated sign-in clears the saved information. Until sign-in and approval, or after key expiration, connections within the endpoint's scope are rejected.

## Exit nodes

An exit node gives this device internet access through a peer. Select `exit_node` independently on each device in [Device settings](../../device.md#local-endpoint-identity). You still need rules or `final` to direct traffic to the endpoint, so you can use the exit node selectively.

```jsonc
"rules": [
  { "domain_suffix": "example.org", "to": "Home network" }
],
"final": "Proxy"
```

Set `final` to the endpoint name to send all remaining traffic through the exit node. You can also add the endpoint to a [group](../groups.md) to switch between a proxy and an exit node.

- MagicDNS resolves Tailscale device names. For public destinations reached through an exit node, Rivulet [resolves destination addresses](../dns/index.md) through that exit by default.
- Without an exit node, connections routed to the endpoint for destinations outside the tailnet fail.
- If the exit node is offline, expired, or unapproved, affected connections fail immediately with an explanation. They never fall back to Direct.
- LAN traffic still goes directly by default. If rules also send LAN addresses to the endpoint, use `exit_node_allow_lan_access` to reach them locally.

When this device acts as an exit node (`advertise_exit_node`), its DNS rules answer queries from other devices.

## Access from other devices

- Connections to this device's tailnet address go to the same port on loopback, bypassing routing rules. Without a listening service, the connection is refused.
- Routing rules apply to connections through this device to advertised subnets or external networks. Match the endpoint name with `inbound`. For example, `{ "inbound": "Home network", "to": "Hong Kong" }` sends internet traffic through the Hong Kong node. Match the peer's address with `source_ip_cidr`.
- Tailnet access controls apply to all access.

Advertised subnets and exit nodes usually require administrator approval. If the tailnet requires device approval, wait for it after sign-in. Approval takes effect automatically.

## File transfers

Devices on the same account can exchange files via Taildrop. See [File transfers](../../cli.md#file-transfers) for commands. Received files go to the inbox or `taildrop_directory`. Duplicate names get numbers to avoid overwriting. Point `taildrop_directory` to a personal directory and avoid system directories.

On macOS and Windows, Rivulet saves files from the inbox to Downloads by default. You can choose a different folder or turn off automatic saving to leave files in the inbox. An endpoint with `taildrop_directory` set writes files directly to that directory.

On phones, choose Rivulet from another app's share menu to send files and use the app to retrieve received files.

## Changing settings

Changes to `state_directory`, `control_url`, `hostname`, `ephemeral`, trusted certificates, or `udp_timeout` restart the endpoint. Other changes take effect immediately without affecting existing connections.

## Limitations

- If neither NAT permits traversal and the routers lack port mapping, only relays work.
- WireGuard peers without relays need direct access and are unreachable with `direct` set to `false`.
- With the virtual interface enabled on macOS, iPhone, and Android, the system sends local subnet traffic directly. Rules cannot redirect it to an endpoint.
- Unsupported sing-box fields such as `system_interface`, `ssh_server`, `relay_server_port`, and `on_demand` raise errors when set to nondefault values.

## Parameters

<!-- fields:endpoint:tailscale -->

### `name`

Required, string.

Endpoint name used by routing rules, groups, device settings, and the command line.

### `accept_routes`

Optional, boolean. Default is `false`.

Whether to accept subnets advertised by peers. When off, only tailnet addresses are reachable through subnet routing.

### `control_url`

Optional, string. Default is `https://controlplane.tailscale.com`.

Control server address for Headscale in `https://hostname` form. A port is optional. Paths are invalid.

### `detour`

Optional, string.

Previous hop for control server and DERP relay connections. Direct peer traffic bypasses it.

### `direct`

Optional, boolean. Default is `true`.

Whether to attempt direct peer connections. Disable to send all traffic through DERP relays.

### `exit_node_allow_lan_access`

Optional, boolean. Default is `false`.

Keep local access to LAN addresses when using an exit node.

### `tls`

Optional, object.

Additional trusted CA certificate for self-hosted control servers and DERP relays.

#### `tls.certificate`

Optional, string or array of strings.

Additional trusted CA certificate in PEM format, as one string or an array of lines. Use for self-signed certificates or a private CA.

#### `tls.certificate_path`

Optional, string.

Additional trusted CA certificate file in PEM format. Relative paths start at the configuration directory.

### `udp_timeout`

Optional, string. Default is `5m`.

Close UDP sessions through this endpoint after this much inactivity.

### `wake_relay_probe`

Optional, boolean. Default is `true`.

Check relay connectivity on first use after wake. Applies only when `direct` is `false`.

<!-- /fields -->
