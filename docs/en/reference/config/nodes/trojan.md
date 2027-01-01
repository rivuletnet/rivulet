# Trojan

[Trojan](https://trojan-gfw.github.io/trojan/protocol) forwards TCP and UDP over ordinary TLS connections and authenticates with a password.

```jsonc
"nodes": [
  { "name": "Tokyo", "type": "trojan", "server": "proxy.example.org:443", "password": "<password>" }
]
```

## Parameters

<!-- fields:node:trojan -->

### `password`

Required, string.

Password.

### `multiplex`

Optional, object.

Multiplex TCP and UDP. Requires a sing-box server. See [Multiplexing](transport.md#multiplexing).

### `transport`

Optional, object.

Transport. Defaults to TCP. See [Transport types](transport.md#transport-types).

### Common parameters

See [Common parameters](common.md) for `name`, `server`, `detour`, `tls.server_name`, `tls.certificate`, `tls.certificate_path`, and `tls.insecure`. TLS is always on. You can omit `tls.enabled`.

<!-- /fields -->

## Incorrect password

The protocol returns no authentication result. With a wrong password, the server may return another site's content, which Rivulet cannot recognize as an error. Check the password if a connection succeeds but the page looks wrong.
