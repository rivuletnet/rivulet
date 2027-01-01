# VLESS

VLESS supports TCP and UDP. It relies on TLS, REALITY, or VLESS Encryption for encryption.

```jsonc
"nodes": [
  {
    "name": "Tokyo",
    "type": "vless",
    "server": "vless.example.org:443",
    "uuid": "00000000-0000-4000-8000-000000000001",
    "tls": { "enabled": true }
  }
]
```

Without encryption, both data and user identifiers travel in plaintext.

## Parameters

<!-- fields:node:vless -->

### `uuid`

Required, string.

User UUID.

### `encryption`

Optional, string. Default is `none`.

VLESS Encryption client parameters supplied by the server. `none` disables encryption. Incompatible with Vision.

### `flow`

Optional. Allowed values are an empty string, `xtls-rprx-vision`, or `xtls-rprx-vision-udp443`. Default is an empty string.

Flow control mode. Vision requires TLS 1.3 or REALITY, disallows `transport` and `multiplex`, and requires `packet_encoding` to be `xudp`.

### `multiplex`

Optional, object.

Multiplex TCP and UDP. Requires a sing-box server. See [Multiplexing](transport.md#multiplexing).

### `packet_encoding`

Optional. Allowed values are `xudp` or an empty string. Default is `xudp`.

UDP encoding. `xudp` supports multiple destinations. An empty string limits each session to one destination. Ignored with `multiplex` enabled.

### `transport`

Optional, object.

Transport. Defaults to TCP. See [Transport types](transport.md#transport-types).

### Common parameters

See [Common parameters](common.md) for `name`, `server`, `detour`, `tls.server_name`, `tls.certificate`, `tls.certificate_path`, and `tls.insecure`. TLS is off by default. Set `tls.enabled` to `true` to enable it.

<!-- /fields -->

## Vision

Set `flow` to `xtls-rprx-vision` to enable Vision. The outer connection must use TLS 1.3 or REALITY. Vision cannot be combined with `transport`, `multiplex`, or `encryption`.

Vision blocks UDP to port 443 by default to make browsers switch to TCP. Use `xtls-rprx-vision-udp443` to allow it. UDP datagrams are limited to 7,526 bytes.

## REALITY

REALITY uses another site's TLS handshake so the server does not need its own certificate. To enable it, set `tls.enabled`, `tls.server_name`, and `tls.reality` together.

```jsonc
"flow": "xtls-rprx-vision",
"tls": {
  "enabled": true,
  "server_name": "www.example.com",
  "reality": { "enabled": true, "public_key": "<server public key>", "short_id": "0123456789abcdef" }
}
```

REALITY works only with `grpc`, `xhttp`, or the default TCP transport. Receiving the target site's certificate indicates authentication failed. Check the public key, short ID, `server_name`, and system clock.

<!-- fields:node:vless@tls.reality. -->

### `tls.reality.enabled`

Optional, boolean. Default is `false`.

Whether to enable REALITY.

### `tls.reality.mldsa65_verify`

Optional, string.

ML-DSA-65 verification key in unpadded base64url.

### `tls.reality.public_key`

Conditionally required, string.

Server X25519 public key in unpadded base64url.

### `tls.reality.short_id`

Optional, string. Default is an empty string.

Short ID accepted by the server. Use an even number of hexadecimal digits, up to 16.

<!-- /fields -->

## VLESS Encryption

Set `encryption` to the [client parameters](https://xtls.github.io/config/outbounds/vless.html) supplied by the server, such as `mlkem768x25519plus.native.1rtt.<public-key>`. Never use the server's `decryption` value or private key.

- Supported modes are `native`, `xorpub`, and `random`. Public keys can be X25519 or ML-KEM-768. Separate up to 16 keys with periods in the order supplied by the server.
- `1rtt` performs a full handshake each time. `0rtt` saves one round trip after obtaining a ticket. An invalid ticket fails the current connection. Subsequent connections repeat the handshake.

## Limitations

- The protocol returns no authentication result. A wrong UUID usually causes the server to disconnect immediately.
- `xudp` limits individual UDP datagrams to 8,192 bytes.
- `packetaddr` and custom TLS fingerprints are unsupported.
