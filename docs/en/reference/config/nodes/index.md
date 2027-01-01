# Nodes

A node describes how to connect to a proxy server. Rules, groups, and `final` refer to nodes by name. A node forwards the connections it receives to their destinations.

Each item in the `nodes` array declares one node.

```jsonc
"nodes": [
  { "name": "Tokyo", "type": "trojan", "server": "tokyo.example.org:443", "password": "<password>" },
  { "name": "Hong Kong", "type": "snell", "server": "hk.example.org:443", "version": 6, "psk": "<key of at least 12 bytes>" }
]
```

Choose a `name`, specify the protocol in `type`, and enter the server address and port in `server`. The remaining parameters vary by protocol and must match the server.

## Sources of nodes

- **Manual configuration.** Declare each of your own servers in `nodes`.
- **Subscription.** Enter the provider's URL as a [node subscription](../subscriptions.md). Rivulet downloads and periodically refreshes the nodes. They stay separate from `nodes`.
- **Share link.** Paste the link into the app or use `rivulet config import` to convert it into a `nodes` entry. See [Importing from other software](../../../guide/import.md).

## Referring to a node

You can use a node name in the following places.

- A rule's `to` field or `final`.
- A group's `members`.
- Another node's `detour`, which routes that node through this one to form a [proxy chain](common.md#previous-hop).
- The outbound route for subscription and rule set downloads or DNS queries.

If a rule names a node directly, switching nodes requires editing the rule. It's usually easier to reference a [group](../groups.md) and select a node within it.

## Supported protocols

| `type` | Protocol | UDP | Notes |
| --- | --- | --- | --- |
| `shadowsocks` | [Shadowsocks](shadowsocks.md) | Yes | 2022 and AEAD ciphers |
| `snell` | [Snell](snell.md) | Yes | v4, v5, and v6 |
| `anytls` | [AnyTLS](anytls.md) | Yes | |
| `naive` | [Naive](naive.md) | sing-box servers only | HTTP/2 or HTTP/3 |
| `trojan` | [Trojan](trojan.md) | Yes | |
| `vless` | [VLESS](vless.md) | Yes | REALITY, Vision, and VLESS Encryption |
| `vmess` | [VMess](vmess.md) | Yes | AEAD authentication only |
| `hysteria2` | [Hysteria2](hysteria2.md) | Yes | QUIC |
| `tuic` | [TUIC](tuic.md) | Yes | v5 over QUIC |
| `tsubasa` | [Tsubasa](tsubasa.md) | Yes | v2 with IP packets or reliable TCP streams, IPv4 or dual-stack tunnels |
| `trusttunnel` | [TrustTunnel](trusttunnel.md) | Yes | HTTP/2 or HTTP/3, supports ping |
| `masque` | [MASQUE](masque.md) | Yes | HTTP/2 or HTTP/3, supports ping |
| `http` | [HTTP](http.md) | No | Optional TLS |
| `socks` | [SOCKS](socks.md) | Yes | SOCKS5 |

Name, address, previous hop, and TLS use [common parameters](common.md). VLESS, VMess, and Trojan also support [alternative transports](transport.md).

## Connection options

Beyond addresses and credentials, node parameters determine how to reach a server. You can omit all of these settings. Except for the previous hop and trusted certificates, each requires corresponding server settings.

| Goal | Setting | Protocols |
| --- | --- | --- |
| Chain proxies through another node | [`detour`](common.md#previous-hop) | All proxies except Hysteria2, TUIC, Tsubasa, and HTTP/3 |
| Trust a self-signed certificate or private CA | [`tls.certificate`](common.md#tls) | TLS protocols |
| Use another site's TLS handshake | [REALITY](vless.md#reality) | VLESS |
| Use WebSocket, gRPC, HTTP/2, or XHTTP | [`transport`](transport.md#transport-types) | VLESS, VMess, Trojan |
| Share a session across connections | [`multiplex`](transport.md#multiplexing) | Shadowsocks, VLESS, VMess, Trojan with a sing-box server |
| Carry UDP over TCP | [`udp_over_tcp`](transport.md#udp-over-tcp) | Shadowsocks, Naive, SOCKS with a sing-box server |
| Hop between ports or obfuscate UDP | [`server_ports`, `obfs`](hysteria2.md) | Hysteria2 |
| Mimic regular HTTP, TLS, or WebSocket | [Plugins](shadowsocks.md#plugins) | Shadowsocks |
| Switch to HTTP/2 where UDP is unavailable | `http_version` | Naive, TrustTunnel, MASQUE |

## Built-in destinations

`direct` connects directly to the destination. `block` blocks the connection. Both work anywhere a destination is accepted, without a declaration.

These names are reserved for nodes of the corresponding type. For example, a node named `direct` must have `type: direct`. Direct and Block nodes may also have other names. Groups, endpoints, and subscriptions that create groups automatically need distinct names.

Neither Direct nor Block accepts `detour`. To use a node or group, specify it directly as the destination.

## Sessions and network changes

Depending on the protocol, several connections can share a session on a node to avoid repeating handshakes. After a network change or wake from sleep, new connections use fresh sessions instead of reusing sessions from the previous network.
