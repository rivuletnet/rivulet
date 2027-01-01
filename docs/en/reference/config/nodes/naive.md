# Naive

Naive makes traffic resemble HTTPS requests from Chrome and defaults to HTTP/2. The protocol itself forwards only TCP. Use the naive branch of Caddy forwardproxy or a sing-box naive inbound on the server.

```jsonc
"nodes": [
  { "name": "Tokyo", "type": "naive", "server": "proxy.example.org", "username": "<username>", "password": "<password>" }
]
```

## Parameters

<!-- fields:node:naive -->

### `http_version`

Optional. Allowed values are `h2` or `h3`. Default is `h2`.

HTTP version. Use `h2` for HTTP/2 or `h3` for HTTP/3. HTTP/3 does not support `detour`.

### `password`

Optional, string.

Password. Requires `username`.

### `udp_over_tcp`

Optional, boolean or object.

Carries UDP through a TCP tunnel. Only sing-box servers support this. The official server does not. See [UDP over TCP](transport.md#udp-over-tcp).

### `username`

Optional, string.

Username. Cannot contain `:`.

### Common parameters

See [Common parameters](common.md) for `name`, `server`, `detour`, `tls.server_name`, `tls.certificate`, and `tls.certificate_path`. TLS is always on. You can omit `tls.enabled`. This protocol does not support `tls.insecure`.

<!-- /fields -->

## HTTP/3

Setting `http_version` to `h3` forces HTTP/3. The server must support it on the corresponding UDP port. Failures never fall back to HTTP/2. The QUIC fingerprint may differ from the official client.

## UDP

For a sing-box server, set `udp_over_tcp` to `true` to forward UDP. [Groups](../groups.md#udp) then treat the node as UDP-capable. Enabling this with the official server leaves UDP unusable. Over HTTP/2, UDP sessions close after ten minutes without sending data.

## Limitations

- An incorrect username or password produces an authentication failure. Over HTTP/2 it may only surface when data first flows.
- The connection closes when either side stops sending. Programs that finish sending before waiting for a reply may receive incomplete data.
- The sing-box options `extra_headers` and `insecure_concurrency` are unsupported.
