# VMess

VMess includes encryption and authentication for TCP and UDP. Rivulet requires AEAD authentication. Servers using legacy MD5 authentication (`alterId` greater than 0) are unsupported.

```jsonc
"nodes": [
  {
    "name": "Tokyo",
    "type": "vmess",
    "server": "vmess.example.org:443",
    "uuid": "00000000-0000-4000-8000-000000000001",
    "tls": { "enabled": true }
  }
]
```

## Parameters

<!-- fields:node:vmess -->

### `uuid`

Required, string.

User UUID.

### `global_padding`

Optional, boolean. Default is `false`.

Add random padding. Cannot be enabled with `security` set to `none` or `zero`.

### `multiplex`

Optional, object.

Multiplex TCP and UDP. Requires a sing-box server. See [Multiplexing](transport.md#multiplexing).

### `packet_encoding`

Optional. Allowed values are an empty string or `xudp`. Default is an empty string.

UDP encoding. `xudp` supports multiple destinations. An empty string limits each session to one destination.

### `security`

Optional. Allowed values are `auto`, `aes-128-gcm`, `chacha20-poly1305`, `none`, or `zero`. Default is `auto`.

Data cipher. `none` and `zero` disable encryption. Use them only over TLS.

### `transport`

Optional, object.

Transport. Defaults to TCP. See [Transport types](transport.md#transport-types).

### Common parameters

See [Common parameters](common.md) for `name`, `server`, `detour`, `tls.server_name`, `tls.certificate`, `tls.certificate_path`, and `tls.insecure`. TLS is off by default. Set `tls.enabled` to `true` to enable it.

<!-- /fields -->

## Encryption

Setting `security` to `auto` selects `aes-128-gcm`. The built-in encryption becomes less secure after transferring large amounts of data over one connection, so also enable TLS. Recent Xray versions reject `none` and `zero`.

## Limitations

- Authentication depends on system time. Keep the local clock accurate.
- UDP datagrams are limited to 16,303 bytes, or 8,192 with `xudp`.
- `packetaddr` and length authentication are unsupported.
