# Transport

These settings determine how connections reach the server. Each needs matching server configuration. Omit any option the server hasn't enabled.

## Transport types

Applies to VLESS, VMess, and Trojan. Omit `transport` for plain TCP transport. Otherwise the type and path must match the server.

```jsonc
"transport": { "type": "ws", "path": "/example" }
```

| `type` | Transport |
| --- | --- |
| `ws` | WebSocket |
| `httpupgrade` | HTTP Upgrade. Data flows directly after the handshake without WebSocket framing |
| `grpc` | gRPC |
| `http` | HTTP/2. Requires TLS |
| `xhttp` | XHTTP over HTTP/2 |

If no host is set for `ws` or `httpupgrade`, Rivulet tries `Host` in `headers`, then `tls.server_name`, then `server`.

For `xhttp` with `mode` set to `auto`, REALITY uses `stream-one`, regular TLS uses `stream-up`, and plaintext uses `packet-up`. HTTP/1.1, HTTP/3, a separate download server, and custom XMUX are unsupported.

With `ws` or packetized `xhttp` uploads, the entire connection closes when one side stops sending. Programs that finish sending before waiting for a reply may miss it.

<!-- fields:transport -->

### `type`

Required. Allowed values are `ws`, `httpupgrade`, `xhttp`, `grpc`, or `http`.

### `early_data_header_name`

Optional, string. Applies only to `ws`.

Header carrying early data. If omitted, early data is appended to the path. For Xray servers use `Sec-WebSocket-Protocol`.

### `headers`

Optional, object. Applies only to `ws`, `httpupgrade`, `xhttp`, `http`.

Additional request headers. Values can be strings or arrays of strings and override matching defaults. `ws` and `httpupgrade` ignore `Connection`, `Upgrade`, `Sec-WebSocket-Key`, `Sec-WebSocket-Version`, and `Sec-WebSocket-Extensions`. For `xhttp` and `http` set the hostname in `host`.

### `max_early_data`

Optional, integer. Default is `0`. Applies only to `ws`.

Maximum early data sent with the handshake request, in bytes. `0` disables it.

### `path`

Optional, string. Applies only to `ws`, `httpupgrade`, `xhttp`, `http`.

Request path. Defaults to `/`. A missing leading `/` is added automatically.

### `host`

- For `httpupgrade`, optional string. Request hostname. Defaults to `Host` in `headers`, then TLS `server_name`, then `server`.
- For `xhttp`, optional string. Request hostname. Defaults to the TLS server name or node address.
- For `http`, optional string or array of strings. Request hostname. One is chosen at random per request. Defaults to the node address.

### `websocket_key`

Optional, boolean. Default is `false`. Applies only to `httpupgrade`.

Include `Sec-WebSocket-Key` and `Sec-WebSocket-Version` in the request. Xray accepts these headers. sing-box rejects them.

### `mode`

Optional. Allowed values are `auto`, `stream-one`, `stream-up`, or `packet-up`. Default is `auto`. Applies only to `xhttp`.

Transfer mode. Choose automatically, use one bidirectional stream, separate upload and download, or upload in packets.

### `no_grpc_header`

Optional, boolean. Default is `false`. Applies only to `xhttp`.

Omit the gRPC content type for streaming uploads.

### `idle_timeout`

Optional, string. Applies only to `grpc`, `http`.

Send a PING after this much idle time. Omit to disable.

### `multi_mode`

Optional, boolean. Default is `false`. Applies only to `grpc`.

Use Xray's multi-mode transport (TunMulti). Requires an Xray server.

### `permit_without_stream`

Optional, boolean. Default is `false`. Applies only to `grpc`.

Send PING even without active connections.

### `ping_timeout`

Optional, string. Default is `15s`. Applies only to `grpc`, `http`.

Time to wait for a PING response.

### `service_name`

Optional, string. Applies only to `grpc`.

Service name. Must match the server. A leading `/` makes it the complete request path.

### `user_agent`

Optional, string. Applies only to `grpc`.

Request User-Agent. Defaults to Chrome's.

### `method`

Optional, string. Default is `PUT`. Applies only to `http`.

Request method.

<!-- /fields -->

## Multiplexing

Applies to Shadowsocks, VLESS, VMess, and Trojan. Sharing a session across connections reduces handshakes. This sing-box extension must also be enabled on the server. Sessions close after 20 seconds of inactivity.

```jsonc
"multiplex": { "enabled": true }
```

The three protocols differ in how connections affect one another. `h2mux` and `yamux` provide independent flow control per connection. With `smux`, a slow reader can block other connections in the session, and either side finishing its send closes the entire connection.

TCP Brutal is unsupported. Setting `brutal` raises an error.

<!-- fields:multiplex -->

### `enabled`

Optional, boolean. Default is `false`.

Whether to enable this feature.

### `max_connections`

Optional, integer.

Maximum sessions. `0` means unlimited. Setting this overrides `max_streams`.

### `max_streams`

Optional, integer.

Maximum connections per session before a new session opens. Ignored when `max_connections` is set. Overrides `min_streams`.

### `min_streams`

Optional, integer.

Minimum connections per session. A new session opens only when all sessions reach this threshold. With only `max_connections` set, each connection opens a session until the limit is reached. If both limits are omitted, the minimum is 8.

### `padding`

Optional, boolean. Default is `false`.

Add random padding at the start of a session. Must match the server.

### `protocol`

Optional. Allowed values are `h2mux`, `smux`, or `yamux`. Default is `h2mux`.

Multiplexing protocol. Must match the server.

<!-- /fields -->

## UDP over TCP

Applies to Shadowsocks, SOCKS, and Naive. Carries UDP through the node's TCP tunnel if UDP cannot reach the server or the protocol lacks native UDP. Only sing-box servers support this. Enabling it with other servers breaks UDP.

```jsonc
"udp_over_tcp": true
```

Use `true` for defaults or supply an object.

<!-- fields:udp_over_tcp -->

### `enabled`

Optional, boolean. Default is `false`.

Whether to enable this feature.

### `version`

Optional. Allowed values are `2` or `1`. Default is `2`.

Protocol version.

<!-- /fields -->
