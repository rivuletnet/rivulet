# Hysteria2

Hysteria2 carries TCP and UDP over QUIC and works well on lossy networks. Your network must allow access to the server's UDP port.

```jsonc
"nodes": [
  { "name": "Tokyo", "type": "hysteria2", "server": "proxy.example.org", "password": "<password>" }
]
```

## Parameters

<!-- fields:node:hysteria2 -->

### `password`

Required, string.

Password. For userpass authentication, enter `username:password`.

### `congestion`

Optional. Allowed values are `bbr` or `reno`. Default is `bbr`.

Upload congestion control algorithm. With `up_mbps` set, this applies only if the server requests automatic rate control.

### `down_mbps`

Optional, integer.

Download rate advertised to the server in Mbps. Omit or set to `0` for unknown.

### `hop_interval`

Optional, string. Default is `30s`.

Interval between port changes when hopping.

### `obfs`

Optional, object.

UDP obfuscation. Supports Salamander.

#### `obfs.type`

Required, `salamander`. Default is `salamander`.

Obfuscation type.

#### `obfs.password`

Required, string.

Obfuscation password. Must match the server.

### `server_ports`

Optional, array of strings.

Ports for hopping. These override the port in `server`.

### `up_mbps`

Optional, integer.

Upload limit in Mbps. Omit or set to `0` to let `congestion` control the rate.

### Common parameters

See [Common parameters](common.md) for `name`, `server`, `tls.server_name`, `tls.certificate`, `tls.certificate_path`, and `tls.insecure`. TLS is always on. You can omit `tls.enabled`. This protocol does not support `detour`.

<!-- /fields -->

## Rates

By default the `congestion` algorithm adjusts upload speed to network conditions. With `up_mbps` set, Rivulet sends at the lower of this rate and the server limit. Packet loss does not reduce that rate, so use a value your link can sustain.

## Sessions

Connections to one node share a QUIC connection that closes 25 seconds after the last one ends. Large UDP datagrams are fragmented. Losing any fragment discards the whole datagram.

## Limitations

- TCP continues working if the server disables UDP forwarding.
- The official server may close the entire connection when either side stops sending. Programs that finish sending before waiting for a reply may receive incomplete data.
