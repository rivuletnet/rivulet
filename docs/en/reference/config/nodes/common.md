# Common parameters

These parameters have the same meaning across protocols. Each protocol page lists the ones it supports.

## Name and address

<!-- fields:node:vmess@name,server -->

### `name`

Required, string.

Name used by rules, `detour`, groups, and the command line to refer to this node.

### `server`

Required, string.

Server address in `host:port` or `[IPv6]:port` form. You can omit the port for protocols with a default.

<!-- /fields -->

When omitted, the port defaults to the following values.

| Protocol | Default port |
| --- | --- |
| SOCKS | 1080 |
| HTTP | 80, or 443 with TLS |
| Naive, AnyTLS, Hysteria2, Trojan, TUIC, MASQUE, TrustTunnel | 443 |
| VLESS, VMess | 443 with TLS, otherwise required |
| Snell, Shadowsocks, Tsubasa | Required |

If `server` is a hostname, DNS on the current network resolves it outside the proxy. To use a different resolver, see [Resolving node hostnames](../dns/rules.md#resolving-node-hostnames).

## Previous hop

<!-- fields:node:vmess@detour -->

### `detour`

Optional, string.

The hop used to reach this node.

<!-- /fields -->

Specify another node to connect to it first and reach this node through it. The previous hop also resolves this node's hostname. `detour` accepts only a node or `direct`. Groups and cycles are invalid.

```jsonc
"nodes": [
  { "name": "Relay", "type": "snell", "server": "relay.example.org:443", "version": 6, "psk": "<key of at least 12 bytes>" },
  { "name": "Tokyo", "type": "trojan", "server": "tokyo.example.org:443", "password": "<password>", "detour": "Relay" }
]
```

Direct, Block, Hysteria2, TUIC, and Tsubasa do not support a previous hop. Naive, TrustTunnel, and MASQUE support one only over HTTP/2.

## TLS

`tls` controls the encrypted connection to the server. Trojan, Naive, AnyTLS, Hysteria2, TUIC, TrustTunnel, and MASQUE always use TLS, so you can usually omit it. For VLESS, VMess, and HTTP, set `tls.enabled` to `true` to enable TLS.

Rivulet verifies the server certificate by default. For a self-signed certificate or private CA, add trust with `tls.certificate` or `tls.certificate_path` and leave verification on. If `server` is an IP address, you usually need to set `tls.server_name` to the hostname on the certificate.

<!-- fields:node:vmess@tls. -->

### `tls.certificate`

Optional, string or an array of the same type.

Additional trusted CA certificate in PEM format, as one string or an array of lines. Use for self-signed certificates or a private CA.

### `tls.certificate_path`

Optional, string.

PEM file containing an additional trusted CA certificate. Relative paths start at the configuration directory. Changes reload automatically.

### `tls.enabled`

Optional, boolean. Default is `false`.

Whether to enable TLS.

### `tls.insecure`

Optional, boolean. Default is `false`.

Skip server certificate verification. This prevents detection of server impersonation.

### `tls.server_name`

Optional, string.

TLS server name for SNI and certificate verification. Defaults to the hostname in `server`.

<!-- /fields -->
