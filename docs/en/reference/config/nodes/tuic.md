# TUIC

[TUIC v5](https://github.com/tuic-protocol/tuic/blob/master/SPEC.md) forwards TCP and UDP over QUIC with UUID and password authentication. Your network must allow access to the server's UDP port.

```jsonc
"nodes": [
  {
    "name": "Tokyo",
    "type": "tuic",
    "server": "proxy.example.org:443",
    "uuid": "550e8400-e29b-41d4-a716-446655440000",
    "password": "<password>"
  }
]
```

## Parameters

<!-- fields:node:tuic -->

### `password`

Required, string.

Password.

### `uuid`

Required, string.

User UUID.

### `congestion_control`

Optional. Allowed values are `cubic`, `new_reno`, or `bbr`. Default is `cubic`.

QUIC congestion control algorithm.

### `heartbeat`

Optional, string. Default is `10s`.

Interval between heartbeats.

### `udp_relay_mode`

Optional. Allowed values are `native` or `quic`. Default is `native`.

UDP delivery mode. `native` uses QUIC datagrams without retransmission. `quic` delivers each datagram reliably at higher cost.

### Common parameters

See [Common parameters](common.md) for `name`, `server`, `tls.server_name`, `tls.certificate`, `tls.certificate_path`, and `tls.insecure`. TLS is always on. You can omit `tls.enabled`. This protocol does not support `detour`.

<!-- /fields -->

## Limitations

- The protocol returns no authentication result. An incorrect UUID or password may produce an error only when data first flows.
- TUIC v4, 0-RTT, and the sing-box option `udp_over_stream` are unsupported.
