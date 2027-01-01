# Tsubasa

Tsubasa connects over UDP by default. Rivulet implements [protocol v2](https://github.com/AFK-in-RL/tsubasa/blob/v314.72/PROTOCOL.md), introduced in `tsubasa-tun` build 310, with IPv4 and dual-stack tunnels. By default, if the server enables `-streams`, it opens each TCP connection on your behalf. Otherwise the tunnel carries TCP as IP packets.

If you have a [`tsubasa://` link](#share-links), [import it](../../../guide/import.md) and add the node to an existing group. To send only certain sites through Tsubasa, set that node as their destination in [Rules](../rules/index.md) and leave the remaining rules in place. Open a site and check [Connections](../../../guide/connections.md) to see which rule matched and which node handled it.

```jsonc
"nodes": [
  {
    "name": "Home",
    "type": "tsubasa",
    "server": "server.example:15300",
    "password": "<password>",
    "address": "10.9.0.2/24",
    "obfs": true
  }
]
```

Specify a hostname or IP address and a port. The tunnel uses IPv4 only by default. For dual stack, append the IPv6 address or subnet assigned by the server to `address`. For destinations specified by name, Rivulet normally [resolves the name](../dns/index.md) through the tunnel and tries supported address families in the order returned.

## Parameters

<!-- fields:node:tsubasa@!transport -->

### `password`

Required, string.

The final server's password. It cannot be empty.

### `address`

Optional, string. Default is `10.9.0.2/24`.

The local tunnel address and prefix length. Put IPv4 first. For dual stack, append a comma and IPv6, as in `10.9.0.2/24,fd09::2/64`. A network address selects a random usable address in that subnet.

### `also`

Optional, array of strings.

Additional entry points to the same server. Each adds one path, up to 16 in total including `paths`. Available only for UDP without `look` or `relay_password`.

### `fec`

Optional, boolean. Default is `true`.

Adds forward error correction frames for IP packets. Rivulet sends more frames as reported packet loss rises and fewer as it falls. Without server reports, it sends two recovery frames per eight data frames.

### `look`

Optional. Allowed values are `quic` or `tls`.

Handshake style to mimic. Omit to disable. Use `quic` only with UDP and `tls` only with simulated TCP. Both require `pq` enabled, `obfs` disabled, and `paths` set to 1.

### `obfs`

Optional, boolean. Default is `false`.

Enables Tsubasa v2 UDP obfuscation. Equivalent to `obfs=tls` in a share link.

### `paths`

Optional, integer. Default is `1`.

Number of paths to `server`, from 1 to 16. Multiple paths use separate UDP sockets.

### `pq`

Optional, boolean. Default is `true`.

Requires post-quantum key exchange. The connection fails if the server lacks support. Only an explicit `false` disables this requirement.

### `relay_password`

Optional, string.

The entry relay's password. It cannot be empty. When set, `server` must point to the relay and `paths` must be 1.

### `sni`

Optional, string.

A single DNS name for the handshake. Valid only with `look`. Defaults to `www.example.com`.

### `streams`

Optional. Allowed values are `true` or `false`.

If omitted, TCP uses reliable streams when available and IP packets otherwise. Set `true` to require stream support or `false` to force IP packets. UDP always uses IP packets.

### Common parameters

See [Common parameters](common.md) for `name` and `server`. This protocol does not support `detour`.

<!-- /fields -->

## Transport and handshake

<!-- fields:node:tsubasa@transport -->

### `transport`

Optional. Allowed values are `udp` or `faketcp`. Default is `udp`.

How to connect to the server or entry relay. `faketcp` requires `look: tls`.

<!-- /fields -->

| `transport` | `look` | Can enable `obfs` | Can disable `pq` | Paths |
| --- | --- | --- | --- | --- |
| `udp` (default) | Omitted | Yes | Yes | 1–16, or 1 with a relay |
| `udp` | `quic` | No | No | 1 |
| `faketcp` | `tls` | No | No | 1 |

With `look` enabled, Rivulet uses only a modern browser-style handshake. If the server lacks the required handshake or key exchange, the connection fails. Rivulet never falls back to an older handshake or disables post-quantum key exchange automatically. `faketcp` carries the TLS records described in section 9 over a protected system TCP connection. The raw-socket transport is unimplemented. The system may coalesce TCP segments, which can still cause stalls on some links.

With `look: "quic"` and no relay, Rivulet uses Knocks if both peers support it. Once per session, it asks the server to send the first packet to a new local port. Traffic continues on the original connection until the new path is verified. If the server declines, the original connection stays in use. Leave `paths` at 1.

## Path MTU

IP packets inside the tunnel are limited to 1,380 bytes. With UDP as the outer transport on Linux and Android, Rivulet reads the system path MTU at connection time and disables outer IP fragmentation. If the MTU is unavailable, it assumes a maximum outer IP packet size of 1,280 bytes. All paths use the smallest limit among them.

Rivulet adjusts subsequent IP fragments, recovery frames, and new reliable stream data to the server's advertised size limit and ranges to avoid, padding before encryption as needed. Retransmissions preserve the segmentation of numbered stream data. When both ends use short headers, Rivulet reports repeated drops of packets of a particular size and sends probes at the server’s request. Measurements start over when the network or local port changes.

## Reliable streams for TCP

By default, Rivulet negotiates the TCP mode with the final server during the handshake. It falls back to IP packets only if the handshake succeeds and the server lacks stream support. Authentication failure or a handshake timeout closes the connection.

On Linux x86_64, Rivulet passed tests for automatic TCP mode negotiation, reliable streams, IP packet mode, and UDP forwarding with official server builds 314.03, 314.67, and 314.72. If the client requires reliable streams and the server runs without `-streams`, TCP connections fail.

With reliable streams, Rivulet resolves the destination and the server opens the TCP connection. The client starts the tunnel's IP stack only when UDP is first used. All paths share the same TCP mode. If it changes on reconnection, existing connections close.

This example requires reliable streams on the server (for example, `tsubasa-tun -multi -streams`). Otherwise the connection fails.

```jsonc
"nodes": [
  {
    "name": "Reliable streams",
    "type": "tsubasa",
    "server": "server.example:15300",
    "password": "<password>",
    "address": "10.9.0.2/24",
    "streams": true
  }
]
```

Rivulet uses short headers when both ends support them and keeps the long format with older servers. Each stream has its own ordering and receive window. Streams support half-closes, retransmission, and receiver-side error correction. `fec` controls recovery for IP packets. Streams use their own acknowledgments and recovery. Acknowledgments can carry compact path reports when both ends support them. UDP still travels as IP packets.

With a direct UDP connection to the server, Rivulet checks whether the original session is still available after sleep or a network outage. If the server confirms it, streams resume where they left off. Rivulet waits up to 24 hours if both ends negotiated extended retention, or up to two minutes otherwise. If the server closed the session or the timeout expires, existing connections end. This does not apply to relays, the QUIC handshake disguise or simulated TCP.

To diagnose stalls, temporarily start the client with `RIVULET_TSUBASA_DIAG=1 rivulet run`. On standard error, `TSUBASA_UPLOAD` reports cumulative time blocked by the send window, acknowledgments, and retransmissions per tunnel. `TSUBASA_RX` breaks down received volume and time spent on recovery by interval. Remove the variable after testing because diagnostics affect performance.

## Entry relay

To reach a final server through one entry relay, set `server` to the relay address and port and `relay_password` to its password. Keep the final server's password in `password`. The `transport`, `look`, and `obfs` settings cover the leg from this device to the relay.

```jsonc
"nodes": [
  {
    "name": "Via relay",
    "type": "tsubasa",
    "server": "relay.example:15300",
    "password": "<final server password>",
    "relay_password": "<entry relay password>",
    "look": "quic",
    "sni": "site.example"
  }
]
```

The relay uses the forwarding mechanism in section 10 of Tsubasa v2. A regular proxy chain using `detour` cannot substitute for it.

## Multiple entry points to one server

If the server has both IPv4 and IPv6 addresses, or other hosts forward UDP to it, list the extra addresses in `also`. Each entry accepts a hostname or IP address and inherits the port from `server` if omitted. Write IPv6 with a port as `[2001:db8::7]:15301`. Address and port pairs must be unique.

```jsonc
"nodes": [
  {
    "name": "Dual-stack entry",
    "type": "tsubasa",
    "server": "192.0.2.7:15300",
    "also": ["2001:db8::7", "forward.example:15301"],
    "password": "<password>"
  }
]
```

All entry points must reach the same server. Add separate nodes for independent servers.

Rivulet tries the primary entry point first, starting another attempt every 250 ms. The first handshake to finish establishes the session. Other paths join after server confirmation. Paths with lower latency and less loss carry more traffic. If a path fails, the others keep carrying traffic until it recovers.

On plain UDP, if downloads slow down and packet loss rises on all active paths for a sustained period, Rivulet tries a new local port on one path at a time. It switches only after a valid response and returns to the previous port if throughput does not improve. The session and server address stay the same.

## Multiple devices

Give devices connected to the same server simultaneously distinct tunnel addresses, such as `10.9.0.2/24` and `10.9.0.3/24`. For dual stack, assign distinct IPv6 addresses too.

With `10.9.0.0/24,fd09::/64`, Rivulet picks one random address in each subnet. Collisions with other devices are still possible. It announces only the selected host addresses (`/32` and `/128`) to the final server, leaving the rest of each subnet alone.

## Share links

```text
tsubasa://PASSWORD@server.example:15300?obfs=tls&ip=10.9.0.2/24#home
```

`ip` maps to `address`. `obfs=tls` maps to `obfs: true` and uses the obfuscation in section 7 of protocol v2. It does not establish TLS. Protect the link because it contains the password.

Dual-stack links use the same syntax for `ip` as the configuration uses for `address`. This link selects local addresses from two subnets. IPv6 UDP and packet-mode TCP require IPv6 forwarding on the server. With reliable streams, the server must be able to connect to IPv6 destinations.

```text
tsubasa://PASSWORD@server.example:15300?ip=10.9.0.0/24,fd09::/64#home
```

This link uses an entry relay and a QUIC-style handshake.

```text
tsubasa://PASSWORD@relay.example:15300?via=RELAY_PASSWORD&look=quic&sni=site.example&hello=browser#home
```

- Separate `also` entries with commas, as in `tsubasa://PASSWORD@192.0.2.7:15300?also=2001:db8::7,forward.example:15301#home`.
- `via` maps to `relay_password`. URL-encode special characters in both passwords, including `+` as `%2B` and `&` as `%26`.
- `transport`, `look`, `sni`, and `paths` accept the same values as in the configuration. `hello=browser` requires `look`. Omitting `hello` gives the same handshake.
- `pq`, `streams`, and `fec` accept `true`, `false`, `1`, or `0`. For example, `pq=0` explicitly disables post-quantum key exchange. Omit `streams` to negotiate automatically or use `streams=0` to force IP packets.

Subscription imports skip nodes whose links contain duplicate parameters, unsupported options, or incompatible combinations.

## Key preparation on iOS

When you start the VPN from Rivulet, the main app prepares keys for Tsubasa nodes already downloaded for the current configuration. It computes each distinct password once, so first startup time depends on the number of different passwords. Results are encrypted in a shared cache protected by system data protection and excluded from device sync.

If you add a node or change a password while the VPN is running and see a key preparation warning, restart the VPN from Rivulet. Keys also need preparing again after the system clears the cache. Other nodes remain usable.

## Limitations

Rivulet does not support `faketcp-auto`, multiple entry relays, IPv6-only tunnels, or multiple tunnel addresses in one family. Even with `paths` greater than 1, all paths reach the same server.
