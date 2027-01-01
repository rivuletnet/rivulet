# HTTP

Forwards TCP connections with the HTTP proxy's `CONNECT` method. UDP is unsupported. Enabling TLS makes this an HTTPS proxy.

```jsonc
"nodes": [
  { "name": "Tokyo", "type": "http", "server": "proxy.example.org:8080", "username": "<username>", "password": "<password>" }
]
```

## Parameters

<!-- fields:node:http -->

### `password`

Optional, string.

Password. Requires `username`.

### `username`

Optional, string.

Username. Must be nonempty and cannot contain `:`.

### Common parameters

See [Common parameters](common.md) for `name`, `server`, `detour`, `tls.server_name`, `tls.certificate`, `tls.certificate_path`, and `tls.insecure`. TLS is off by default. Set `tls.enabled` to `true` to enable it.

<!-- /fields -->

## UDP

For UDP, put this node in a [group](../groups.md#udp) with a UDP-capable node or use a different protocol.

## Errors

A 407 response indicates authentication failure, 403 means the proxy refused the connection, and 504 indicates a timeout. Other status codes appear as received.
