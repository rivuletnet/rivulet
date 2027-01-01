# MASQUE

MASQUE creates an IP tunnel with [CONNECT-IP](https://www.rfc-editor.org/rfc/rfc9484.html) for TCP, UDP, and ping. It defaults to HTTP/3. The server must support HTTP Basic authentication and assign tunnel addresses, as [Xray's MASQUE inbound](https://xtls.github.io/en/config/inbounds/masque.html) does.

```jsonc
"nodes": [
  { "name": "Tokyo", "type": "masque", "server": "proxy.example.org:443", "username": "guest", "password": "<password>" }
]
```

## Parameters

<!-- fields:node:masque -->

### `password`

Required, string.

Password.

### `username`

Required, string.

Username. Cannot contain `:`.

### `host`

Optional, string.

Request hostname. Defaults to the TLS server name or node address.

### `http_version`

Conditionally required. Allowed values are `h2` or `h3`. Default is `h3`.

HTTP version. Use `h2` for HTTP/2 or `h3` for HTTP/3. HTTP/3 does not support `detour`.

### `mtu`

Optional, integer. Default is `1280`.

Maximum IP packet size inside the tunnel in bytes.

### `path`

Optional, string. Default is `/.well-known/masque/ip/*/*/`.

Request path. Must match the server.

### Common parameters

See [Common parameters](common.md) for `name`, `server`, `detour`, `tls.server_name`, `tls.certificate`, `tls.certificate_path`, and `tls.insecure`. TLS is always on. You can omit `tls.enabled`. Only HTTP/2 supports `detour`.

<!-- /fields -->

## Tunnel

Rivulet creates the tunnel on first use and manages it internally. It needs no system privileges and does not appear in the system interface list. Local DNS resolves destination names. IPv4, IPv6, and ping availability depend on the server. If the assigned address changes, the tunnel closes and the next connection creates another.

For a custom path, `path` must match on both sides. Both `{target}` and `{ipproto}` expand to `*`.

## HTTP/2

Where UDP is unavailable, set `http_version` to `h2`. HTTP/3 requires a network path capable of carrying 1,280-byte packets.

## Limitations

Cloudflare WARP device authentication, fixed tunnel addresses, and CONNECT-UDP are unsupported.
