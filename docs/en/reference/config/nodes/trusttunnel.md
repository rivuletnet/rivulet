# TrustTunnel

[TrustTunnel 1.0](https://github.com/TrustTunnel/TrustTunnel/blob/master/PROTOCOL.md) forwards TCP, UDP, and ping over HTTP, defaulting to HTTP/2.

```jsonc
"nodes": [
  { "name": "Tokyo", "type": "trusttunnel", "server": "proxy.example.org", "username": "alice", "password": "<password>" }
]
```

## Parameters

<!-- fields:node:trusttunnel -->

### `password`

Required, string.

Password.

### `username`

Required, string.

Username. Cannot contain `:`.

### `http_version`

Optional. Allowed values are `h2` or `h3`. Default is `h2`.

HTTP version. Use `h2` for HTTP/2 or `h3` for HTTP/3. HTTP/3 does not support `detour`.

### Common parameters

See [Common parameters](common.md) for `name`, `server`, `detour`, `tls.server_name`, `tls.certificate`, `tls.certificate_path`, and `tls.insecure`. TLS is always on. You can omit `tls.enabled`. Only HTTP/2 supports `detour`.

<!-- /fields -->

## HTTP/3

Setting `http_version` to `h3` uses HTTP/3. The server must enable it and its UDP port must be reachable. Connection failures never fall back to HTTP/2.

## Name resolution

The server resolves TCP destination names. UDP uses local DNS settings.

## Limitations

- Ping works only if the server allows it.
- UDP and ping cannot reach IPv6 addresses in `::/96`. TCP is unaffected.
