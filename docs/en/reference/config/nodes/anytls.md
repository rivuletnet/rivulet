# AnyTLS

AnyTLS forwards TCP and UDP over TLS and reuses idle connections to reduce handshakes.

```jsonc
"nodes": [
  { "name": "Tokyo", "type": "anytls", "server": "proxy.example.org", "password": "<password>" }
]
```

## Parameters

<!-- fields:node:anytls -->

### `password`

Required, string.

Password.

### `client_metadata`

Optional, string.

Client name and version reported to the server. Empty by default.

### `idle_session_check_interval`

Optional, string. Default is `30s`.

How often to check for idle sessions. Values of five seconds or less are treated as 30 seconds.

### `idle_session_timeout`

Optional, string. Default is `30s`.

Close sessions idle for longer than this duration. Values of five seconds or less are treated as 30 seconds.

### `min_idle_session`

Optional, integer. Default is `0`.

Minimum number of idle sessions to keep. Newer sessions take priority.

### Common parameters

See [Common parameters](common.md) for `name`, `server`, `detour`, `tls.server_name`, `tls.certificate`, `tls.certificate_path`, and `tls.insecure`. TLS is always on. You can omit `tls.enabled`.

<!-- /fields -->

## Sessions

Each session carries one connection at a time. When a connection ends normally, the session remains available for the next one. Padding schemes supplied by the server apply automatically to subsequent sessions.

Server-first protocols such as SSH and SMTP can add up to 20 ms to setup. If the server fails to respond on a reused session within three seconds, the connection times out.

UDP uses UDP over TCP v2 automatically.

## Self-signed certificates

By default, the official `anytls-server` generates a temporary self-signed certificate on each start. Connecting requires `tls.insecure`, which allows server impersonation. Prefer a stable server certificate, supply it in `tls.certificate` or `tls.certificate_path`, and set `tls.server_name` to the name on the certificate.

## Limitations

- An incorrect password causes an immediate disconnect, usually reported as authentication failure. With servers older than v0.0.8, other disconnects can produce the same error.
- The server closes the entire connection when either side stops sending. Programs that finish sending before waiting for a reply may receive incomplete data.
- REALITY, ECH, and custom TLS fingerprints are unsupported. Setting those fields raises an error.
