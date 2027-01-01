# Shadowsocks

Shadowsocks is an encrypted TCP and UDP proxy protocol that uses a pre-shared key. Rivulet supports Shadowsocks 2022 and AEAD ciphers. Legacy stream ciphers are unsupported.

```jsonc
"nodes": [
  { "name": "Tokyo", "type": "shadowsocks", "server": "ss.example.org:8388", "method": "aes-128-gcm", "password": "<password>" }
]
```

## Parameters

<!-- fields:node:shadowsocks -->

### `method`

Required. Allowed values are `2022-blake3-aes-128-gcm`, `2022-blake3-aes-256-gcm`, `2022-blake3-chacha20-poly1305`, `aes-128-gcm`, `aes-256-gcm`, or `chacha20-ietf-poly1305`.

Cipher. Legacy stream ciphers are unsupported.

### `password`

Required, string.

Password. For 2022, supply a base64-encoded key of 16 bytes for `2022-blake3-aes-128-gcm` or 32 bytes for the other two ciphers. Multi-user nodes use `server-key:user-key` and require one of the two AES ciphers.

### `multiplex`

Optional, object.

Multiplex TCP and UDP on a sing-box server. Incompatible with `udp_over_tcp`. See [Multiplexing](transport.md#multiplexing).

### `plugin`

Optional. Allowed values are `obfs-local`, `simple-obfs`, or `v2ray-plugin`.

Built-in plugin. `obfs-local` and `simple-obfs` are equivalent. `v2ray-plugin` supports only WebSocket mode.

### `plugin_opts`

Optional, string.

Separate plugin options with semicolons and escape special characters with `\`. For simple-obfs, specify `obfs=http` or `obfs=tls` and optionally `obfs-host=domain` and `obfs-uri=/path`. For v2ray-plugin, options include `tls`, `host=domain`, `path=/path`, `mux=0`, and, with `tls`, `cert=file` or `certRaw=contents`.

### `udp_over_tcp`

Optional, boolean or object.

Carry UDP over TCP. Requires a sing-box server and cannot be combined with `multiplex`. See [UDP over TCP](transport.md#udp-over-tcp).

### Common parameters

See [Common parameters](common.md) for `name`, `server`, and `detour`.

<!-- /fields -->

## Shadowsocks 2022

The key length must match the cipher. Keep the local clock accurate. A difference of more than 30 seconds causes connection failure.

For multi-user servers, set `password` to `server-key:user-key`, or `relay-key:server-key:user-key` through a relay. Only the two AES ciphers support multiple users.

## UDP

UDP goes directly to the same port on the node, bypassing plugins. Enable `udp_over_tcp` if the server's UDP port is unreachable.

## Plugins

Plugins work only on TCP. They're built into Rivulet and need no installation. Separate options in `plugin_opts` with semicolons.

simple-obfs (`obfs-local` or `simple-obfs`) makes traffic resemble ordinary HTTP or TLS. `obfs-host` sets the apparent hostname.

```jsonc
"plugin": "obfs-local",
"plugin_opts": "obfs=http;obfs-host=www.example.com"
```

v2ray-plugin supports only `websocket` mode and accepts the following options.

| Option | Description |
| --- | --- |
| `tls` | Enable TLS |
| `host=domain` | WebSocket host and TLS server name. Defaults to `cloudfront.com` |
| `path=/path` | Defaults to `/` |
| `cert=file`, `certRaw=contents` | Additional trusted certificate. File paths are relative to the configuration directory and changes reload automatically |
| `mux=0` | Disable multiplexing. Must match the server. Enabled by default |

`loglevel` and `fastOpen` have no effect. Other plugins such as kcptun are unsupported.

## Limitations

- The protocol has no explicit response for an incorrect password or cipher. Typically the connection closes or stops responding.
- With a plugin, the whole connection closes when one side stops sending.
