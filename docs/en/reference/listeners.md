# Listeners

Listeners accept connections from apps or LAN devices. Declare them under `inbounds` in [Device settings](device.md).

For one local proxy port, [`proxy`](device.md#proxy-port) suffices. Use listeners for LAN access, authentication, or multiple ports. Binding to `127.0.0.1` prevents LAN access, but Tailscale and WireGuard peers can still connect via [this device's tunnel address](config/endpoints/tailscale.md#access-from-other-devices). Set a username and password even in that case.

```jsonc [device.jsonc]
{
  "inbounds": [
    {
      "name": "LAN",
      "type": "mixed",
      "listen": "0.0.0.0",
      "listen_port": 7488,
      "users": [{ "username": "guest", "password": "<password>" }]
    }
  ]
}
```

| `type` | Accepts |
| --- | --- |
| `mixed` | SOCKS5 and HTTP on the same port |
| `socks` | SOCKS5 including UDP |
| `http` | HTTP proxy connections |
| `dns` | Queries answered according to [DNS](config/dns/index.md) settings |
| `tun` | Virtual interface with the same parameters as [`tun` in device settings](device.md#virtual-interface). Specify it in only one place |

## Allowing LAN access

Binding to `0.0.0.0` or an interface address allows LAN devices to connect. Set `users`. Rules can match source addresses with `source_ip_cidr` and authenticated usernames with `auth_user`.

## Failure responses

| Reason | SOCKS5 | HTTP |
| --- | --- | --- |
| Timeout | `0x04` | 504 |
| Name resolution failed | `0x04` | 502 |
| Destination refused the connection | `0x05` | 502 |
| Blocked by a rule or upstream authentication failed | `0x02` | 403 / 502 |
| Unsupported by outbound | `0x07` | 501 |
| Outbound shutting down | `0x01` | 503 |
| Other | `0x01` | 502 |

When rules need to [detect the application protocol](config/rules/conditions.md), the listener acknowledges success before reading initial data. A later failure looks like a successful connection followed by a disconnect.

## Changing listeners

Hot reload leaves listeners with unchanged addresses and ports running. Changing or removing a listener immediately closes the old port but preserves existing connections. Address and port pairs must be unique.

## Parameters

<!-- fields:inbound:socks,http,mixed,dns -->

### `name`

Required, string.

Listener name used by rules to identify incoming connections.

### `type`

Required. Allowed values are `socks`, `http`, `mixed`, or `dns`.

### `listen`

Required, string.

Listening IP address. `127.0.0.1` permits local access only and `0.0.0.0` allows LAN devices.

### `listen_port`

Required, integer.

Listening port. `0` requests system assignment. Use `rivulet status` to see the actual port.

### `handshake_timeout`

Optional, string. Default is `10s`. Applies only to `socks`, `http`, `mixed`.

Deadline for the client to authenticate and send its request. Must be positive.

### `users`

Optional, array of objects. Applies only to `socks`, `http`, `mixed`.

Allowed accounts. When specified, clients must authenticate. Rules can match usernames with `auth_user`.

#### `users[].password`

Required, string. Applies only to `socks`, `http`, `mixed`.

Password of 1 to 255 bytes.

#### `users[].username`

Required, string. Applies only to `socks`, `http`, `mixed`.

Username of 1 to 255 bytes. Cannot contain `:` for HTTP.

<!-- /fields -->
