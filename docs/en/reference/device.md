# Device settings

Device settings cover traffic capture, listening ports, endpoint keys, and who can control the kernel on this device. They're stored separately and stay in place when you switch configurations.

Edit common options in Settings in the app. On the command line, inspect them with `rivulet device show` and change them with [`rivulet device set`](cli.md#device-settings).

## File

Settings live in `device.jsonc` in the [state directory](cli.md#directories) and use the same format as the configuration.

```jsonc [device.jsonc]
{
  "proxy": { "port": 7488 },
  "capture": { "system_proxy": true }
}
```

The kernel reads this file only at startup. It writes changes back while running, discarding comments. The file may contain private keys and authentication codes. Restrict read access to its owner.

The following top-level fields are available.

| Field | Contents |
| --- | --- |
| `proxy` | [Proxy port](#proxy-port) |
| `capture` | [Capture methods](#capture-methods) |
| `tun` | [Virtual interface](#virtual-interface) parameters |
| `inbounds` | Additional [listeners](listeners.md) |
| `endpoints` | [Local endpoint identity](#local-endpoint-identity) |
| `control` | [Control interface](#control-interface) |
| `standby` | [Standby](../guide/running.md#standby) stops all listeners, endpoints, and capture, leaving only the control interface |

## Proxy port

`proxy` opens one loopback port for both SOCKS5 and HTTP. It requires no authentication. Tailscale or WireGuard peers can access it through [this device's tunnel address](config/endpoints/tailscale.md#access-from-other-devices). For LAN access, authentication, or multiple ports, use [listeners](listeners.md).

The app initially uses port `7488` for the local proxy. Set `proxy.enabled` to `false` to stop listening while retaining the port and name. A disabled listener still requires `port` and cannot serve as the system proxy. To reenable it, set `enabled` to `true` or omit the field.

<!-- fields:device@proxy. -->

### `proxy.port`

Required, integer.

Listening port.

### `proxy.enabled`

Optional, boolean. Default is `true`.

Whether to enable the local proxy.

### `proxy.name`

Optional, string.

Listener name.

<!-- /fields -->

## Capture methods

The system proxy and virtual interface are independent. Both default to off and can run together. See [Capturing traffic](../guide/capture.md) to choose between them. Switch in the app or use [`rivulet capture`](cli.md#traffic-capture).

Phones use the system VPN to create a virtual interface and ignore these switches.

<!-- fields:device@capture. -->

### `capture.inbound`

Optional, string.

System proxy listener name. Requires `system_proxy`. Mandatory with more than one mixed or HTTP listener.

### `capture.system_proxy`

Optional, boolean. Default is `false`.

Set the system proxy to a local mixed or HTTP listener.

### `capture.tun`

Optional, boolean. Default is `false`.

Capture traffic through TUN. On computers, specifying `tun` parameters alone does not enable capture.

<!-- /fields -->

## Virtual interface

All `tun` parameters are optional. Enable capture separately with `capture.tun`. See [Capturing traffic](../guide/capture.md#virtual-interface) for address selection, protocol handling, strict routing, and the scope and limits of blocking traffic after a crash.

<!-- fields:device@tun. -->

### `tun.address`

Optional, array of strings.

Interface addresses and prefix lengths. Defaults to free IPv4 and IPv6 ranges. With `system_dns` enabled, leave another usable address in the range, for example by using `/30`.

### `tun.auto_route`

Optional, boolean. Default is `true`.

Automatically add routes into the virtual interface while preserving the system default route. Only covers address families configured on the interface. Disable for manual routing.

### `tun.block_when_down`

Optional, boolean. Default is `false`.

Block traffic normally captured by the interface if the kernel stops unexpectedly or cannot start. LAN traffic is unaffected. Requires `auto_route` and the Linux or macOS system service.

### `tun.dns_hijack`

Optional, boolean. Default is `true`.

Have Rivulet answer DNS queries entering the virtual interface, including UDP and TCP to port 53 at any address.

### `tun.exclude_package`

Optional, array of strings.

Exclude these apps from capture. Android only.

### `tun.include_package`

Optional, array of strings.

Capture only these apps. Android only. Incompatible with `exclude_package`.

### `tun.interface_name`

Optional, string.

Interface name. Defaults to system assignment. macOS accepts only `utun` followed by digits. Linux accepts `%d` for automatic numbering.

### `tun.mtu`

Optional, integer. Default is `9000`.

Interface MTU. iOS automatically lowers values above its system limit.

### `tun.name`

Optional, string.

Listener name used by routing rules to identify traffic entering through TUN.

### `tun.route_address`

Optional, array of strings.

Address ranges to route into the interface. Defaults to all. Specifying an address family absent from the interface raises an error.

### `tun.route_exclude_address`

Optional, array of strings.

Ranges excluded from `route_address` that bypass the virtual interface.

### `tun.strict_route`

Optional, boolean. Default is `false`.

Prevent bypass. Uncaptured address families become unreachable and DNS queries outside the interface are rejected. Requires `auto_route`.

### `tun.system_dns`

Optional, boolean.

Set system DNS to an address on the virtual interface. Defaults to the value of `auto_route`. Requires `dns_hijack`.

<!-- /fields -->

## Local endpoint identity

[Endpoints](config/endpoints/index.md) in the configuration describe networks. Store the device's identity here under each endpoint name.

```jsonc [device.jsonc]
{
  "endpoints": {
    "Home network": { "hostname": "laptop", "exit_node": "nas" },
    "office": { "private_key": "<local private key>", "address": ["10.42.0.2/32"] }
  }
}
```

`address`, `listen_port`, `private_key`, and `peers` apply to WireGuard. The remaining settings apply to Tailscale.

<!-- fields:device@endpoints. -->

### `address`

Optional, array of strings.

Local tunnel addresses. Multiple addresses are allowed.

### `advertise_exit_node`

Optional, boolean. Default is `false`.

Offer this device as an exit node to other devices after administrator approval.

### `advertise_routes`

Optional, array of strings.

Subnets advertised to the tailnet. Takes effect after administrator approval. Routing rules apply to peers' connections to these subnets.

### `advertise_tags`

Optional, array of strings.

Tags to request for access control, such as `["tag:server"]`.

### `auth_key`

Optional, string.

Preauthorization key for initial sign-in or after expiration. If omitted, run `rivulet tailscale login` for a sign-in link.

### `ephemeral`

Optional, boolean. Default is `false`.

Register as an ephemeral device. The control server removes it when offline.

### `exit_node`

Optional, string.

Exit node by MagicDNS name, device name, or tailnet address. Traffic sent to this endpoint for destinations outside the tailnet exits through that node.

### `hostname`

Optional, string.

Device name shown on the tailnet and used to generate the MagicDNS name. Up to 63 bytes. Defaults to the hostname on computers, model on iPhone, and system device name or model on Android.

### `listen_port`

Optional, integer. Default is `0`.

UDP port. `0` picks a random port on each start. Use a fixed port for peers initiating connections to this device.

### `peers`

Optional, object.

Local peer settings keyed by peer public key.

#### `peers.<name>.pre_shared_key`

Optional, string.

Base64-encoded pre-shared key, identical on both ends. Generate with `wg genpsk`.

### `private_key`

Optional, string.

Local private key encoded in base64. Generate with `wg genkey`.

### `state_directory`

Optional, string. Default is `tailscale`.

Directory for sign-in keys. Relative paths start at the configuration directory. Defaults to `tailscale` for the first endpoint, then `tailscale-2`, `tailscale-3`, and so on.

### `taildrop_directory`

Optional, string.

Directory for incoming Taildrop files. Relative paths start at the configuration directory. Omit to use the inbox and retrieve files in the app or with `rivulet tailscale file get`.

<!-- /fields -->

## Control interface

`control` specifies which users and accounts can control the kernel. See [Web panel and remote control](../guide/panel.md) for uses, access levels, and remote access, and [Control interface](control.md) for the protocol. Set `control.http.enabled` to `false` to stop the panel and remote listener while retaining the port, address, and TLS settings. `listen_port` remains required. Local control stays available.

This example enables the panel on one address and creates an account.

```jsonc [device.jsonc]
{
  "control": {
    "http": { "listen": "192.0.2.10", "listen_port": 7489 },
    "accounts": [
      {
        "username": "admin",
        "password_hash": "$argon2id$v=19$m=19456,t=2,p=1$HjsrXvkHTD/up63B8SB7tA$k2WF9My4bAhCwsVNSBP+7gwQ1bNb8VThrEEPZNDC9tE",
        "level": "modify_state"
      }
    ]
  }
}
```

Replace the example `password_hash` with the result of `rivulet passwd`. Open `http://192.0.2.10:7489/` and sign in. For remote access, configure `http.tls` to avoid sending passwords in plaintext. Builds without the web panel display an information page and still provide the control interface.

- Users who can connect to the local control interface have full access. On Windows, enter usernames in `unix_users`, for example `COMPUTER\username`.
- To allow the current desktop user, start with `--allow-console-user`. See [System service](cli.md#system-service).
- Accounts signed in over HTTP cannot modify `control`.
- Changes take effect immediately without restarting. Certificate file updates load automatically. If the new certificate is invalid, the previous one stays active.

### Control interface parameters

<!-- fields:control -->

### `accounts`

Optional, array of objects.

Accounts for the web panel and remote control.

#### `accounts[].level`

Required. Allowed values are `read_only`, `test_traffic`, `modify_state`, or `destructive`.

Allowed operations. Each level includes the preceding one. `read_only` permits viewing, `test_traffic` adds latency tests and diagnostics, `modify_state` adds node selection and configuration changes, and `destructive` adds disconnecting connections.

#### `accounts[].password_hash`

Required, string.

Password hash generated with `rivulet passwd`.

#### `accounts[].username`

Required, string.

Username of 1 to 64 characters using only ASCII letters, digits, `.`, `_`, `-`, and `@`.

### `http`

Optional, object.

HTTP listener for the web panel and remote control. Omit to disable.

#### `http.listen_port`

Required, integer.

Listening port.

#### `http.enabled`

Optional, boolean. Default is `true`.

Whether to enable the web panel and remote control.

#### `http.listen`

Optional, string. Default is `127.0.0.1`.

Listening IP. Defaults to local access only. Configure `tls` for remote access.

#### `http.session_ttl`

Optional, string. Default is `1d`.

Login lifetime in positive whole seconds.

#### `http.tls`

Optional, object.

HTTPS certificate and private key, reloaded automatically on file changes.

##### `http.tls.certificate_path`

Required, string.

PEM certificate file. Relative paths start at the configuration directory.

##### `http.tls.key_path`

Required, string.

PEM private key file. Relative paths start at the configuration directory.

### `unix_users`

Optional, array of strings or integers.

Additional system users allowed to control the kernel, by username or UID, besides the user running it.

<!-- /fields -->
