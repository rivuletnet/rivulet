# SOCKS

SOCKS5 forwards TCP and UDP and resolves destination hostnames on the proxy server. SOCKS4 is unsupported. The only valid `version` is `"5"`.

```jsonc
"nodes": [
  { "name": "Tokyo", "type": "socks", "server": "proxy.example.org:1080" }
]
```

## Parameters

<!-- fields:node:socks -->

### `password`

Optional, string.

Password of up to 255 bytes. Requires `username`.

### `udp_over_tcp`

Optional, boolean or object.

Carry UDP over TCP instead of using `UDP ASSOCIATE`. Requires a sing-box server. See [UDP over TCP](transport.md#udp-over-tcp).

### `username`

Optional, string.

Username of 1 to 255 bytes.

### Common parameters

See [Common parameters](common.md) for `name`, `server`, and `detour`.

<!-- /fields -->

## UDP

By default, SOCKS5 uses `UDP ASSOCIATE`. If the server returns an unusable relay address (`0.0.0.0`, `::`, or a loopback address from a remote server), Rivulet uses the address in `server`.

If a sing-box server lacks UDP support, enable `udp_over_tcp`. Fragmented UDP datagrams are unsupported.
