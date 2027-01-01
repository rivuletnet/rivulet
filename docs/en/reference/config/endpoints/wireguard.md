# WireGuard

A WireGuard endpoint makes this device a member of a WireGuard network. `allowed_ips` determines which peer receives each packet.

```jsonc
"endpoints": [
  {
    "name": "office",
    "type": "wireguard",
    "peers": [
      {
        "address": "wg.example.org",
        "port": 51820,
        "public_key": "<peer public key>",
        "allowed_ips": ["10.42.0.0/16"]
      }
    ]
  }
],
"rules": [{ "ip_cidr": "10.42.0.0/16", "to": "office" }]
```

Set local `private_key`, `address`, and `listen_port` under `endpoints.<endpoint-name>` in [Device settings](../../device.md#local-endpoint-identity). Store the pre-shared key under `peers.<peer-public-key>.pre_shared_key` within that entry.

## Routing traffic into the tunnel

Use rules or `final` to send traffic to the endpoint. There is no automatic routing. In addition to address ranges, any [condition](../rules/conditions.md) works, including domains, apps, and the current network. Rivulet resolves domain destinations according to DNS settings first, using only address families available locally in the tunnel.

LAN destinations go directly by default. To tunnel office SSH connections, change the example rule to `{ "ip_cidr": "10.42.0.0/16", "port": 22, "to": "office" }`. Other ports still go directly unless another rule explicitly matches the destination.

Once a connection reaches the endpoint, `allowed_ips` selects a peer. A destination outside all peers' ranges is unreachable. Keep rule ranges consistent with `allowed_ips`.

### Use the tunnel only when needed

If you don't need the tunnel at the office, distinguish connections by the current network.

```jsonc
"rules": [
  { "wifi_ssid": "Office", "ip_cidr": "10.42.0.0/16", "to": "direct" },
  { "ip_cidr": "10.42.0.0/16", "to": "office" }
]
```

### Internet access through a peer

If the peer allows forwarding, set its `allowed_ips` to `["0.0.0.0/0", "::/0"]` and route selected connections or `final` to the endpoint as you would to a proxy node. This device resolves domain names locally.

## Access from other devices

Connections to this device's tunnel address go to the same port on loopback, bypassing rules. Connections through this device to other addresses follow routing rules. Match the endpoint name with `inbound`.

## Connection status

Peers that completed a handshake in the last 180 seconds appear online. After network changes or wake, Rivulet resolves peer hostnames and repeats handshakes automatically.

## Changing settings

When only peers change, unaffected peers stay connected. Changes to the private key, address, MTU, listening port, or `udp_timeout` restart the endpoint and close its connections. Updates to an endpoint using `detour` also require a restart.

## Limitations

Rivulet does not use a system WireGuard interface. Nondefault sing-box `system`, `name`, and `on_demand` settings raise errors. `workers` has no effect.

## Parameters

<!-- fields:endpoint:wireguard -->

### `name`

Required, string.

Name used by rules, `detour`, groups, and the command line to refer to this node.

### `peers`

Required, array of objects.

List of peers. At least one is required.

#### `peers[].allowed_ips`

Required, array of strings.

Address ranges allowed through this peer. Packets to these ranges go to the peer, and only packets from these ranges are accepted from it.

#### `peers[].public_key`

Required, string.

Peer public key encoded in base64.

#### `peers[].address`

Optional, string.

Peer IP address or hostname. Omit to wait for the peer to initiate contact.

#### `peers[].persistent_keepalive_interval`

Optional, string. Default is `0s`.

Keepalive interval in whole seconds. A common value is `25s`. `0s` disables it.

#### `peers[].port`

Optional, integer.

Peer UDP port. Set together with `address`.

#### `peers[].reserved`

Optional, array of integers or string.

Three reserved bytes in the message header for Cloudflare WARP. Supply three integers from 0 to 255 or their base64 encoding.

### `detour`

Optional, string.

Previous hop for reaching peers. Must support UDP. Defaults to a direct connection.

### `mtu`

Optional, integer. Default is `1408`.

Tunnel MTU.

### `udp_timeout`

Optional, string. Default is `5m`.

Close UDP sessions through this endpoint after this much inactivity.

<!-- /fields -->
