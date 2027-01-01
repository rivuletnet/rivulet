# Capturing traffic

Rules apply only to connections reaching Rivulet. Capture brings traffic in via a proxy port, system proxy, or virtual interface. [Device settings](../reference/device.md) store these choices locally and keep them across configuration switches.

## Three methods

| | Proxy port | System proxy | Virtual interface (TUN) |
| --- | --- | --- | --- |
| Apps covered | Apps with explicit proxy settings | Apps honoring system proxy settings | All apps |
| UDP | SOCKS5 apps with UDP support | Usually bypasses | Captured |
| App DNS queries | Bypass | Bypass | Captured |
| Ping | Bypasses | Bypasses | Captured |
| Privileges | None | Root on macOS, none on Windows | Root or administrator |
| Platforms | All | macOS, Windows | All, via system VPN on phones |

For everyday use, enable the virtual interface. Apps need no proxy support and rules also handle DNS and UDP. Use the system proxy for browsers alone or where available without administrator privileges. The proxy port suits CLI programs, individual apps, or other LAN devices.

All three can run together. With the system proxy and virtual interface enabled, apps honoring system proxy settings enter through the port and others through the interface. Rivulet binds its own node connections to physical interfaces to avoid recapture.

## Turning capture on and off

The system proxy and virtual interface have independent switches, both off by default. Toggle them in the app or with `rivulet capture`.

```sh
rivulet capture set tun on
rivulet capture set system-proxy off
rivulet capture status
```

Selections persist across kernel restarts. Failed changes restore both switches to their previous states and report the cause.

Other programs may change system proxy, DNS, or route settings. If this persists for five seconds, the app alerts you and offers to restore capture. Reapplying the same setting on the CLI has the same effect.

To pause Rivulet, turn off both switches or use [Standby](running.md#standby). Turning off the switches leaves proxy ports open. Standby stops all traffic listeners.

## Proxy port

The proxy listens on loopback and accepts HTTP and SOCKS5 on the same port, configured by [`proxy`](../reference/device.md#proxy-port). Connections supplying the destination domain need no further identification.

The app first enables the local proxy on port `7488`. Turning it off and back on reuses the saved port and listener name.

Other LAN devices cannot use this port by default. Tailscale and WireGuard peers can reach it via [this device's tunnel address](../reference/config/endpoints/tailscale.md#access-from-other-devices). To restrict access, use an authenticated [listener](../reference/listeners.md) or limit the port in Tailscale access controls. For a TV, console, or computer on your LAN, add a [listener](../reference/listeners.md) on `0.0.0.0` or the local LAN address with a username and password. Enter this device's address and port in the other device's network settings. Rules apply as usual and can distinguish source addresses or usernames. Without a password, anyone on the network can use the port.

## System proxy

Rivulet points system proxy settings at its own port, so it needs an active listener. If none is available, the macOS and Windows apps enable the local proxy using its saved port. On the CLI, enable a listener first. With several available, select one via `--inbound` or `capture.inbound` in device settings.

- macOS updates the primary network service, such as Wi-Fi. Switching to Ethernet moves the settings with it.
- Windows updates the current user's proxy settings.
- Existing proxy auto-configuration (PAC) is suspended until you turn the system proxy off.
- Proxy settings written by other programs in the meantime are preserved.

Apps ignoring system proxy settings remain unaffected. These often include CLI programs, games, and some chat apps. Linux lacks a unified system proxy setting. Use a proxy port or virtual interface.

## Virtual interface

The system routes traffic to the virtual interface, where Rivulet reconstructs connections. Added routes are more specific than the unchanged default route. System DNS also moves to an interface address. Answering app queries lets Rivulet associate later IP connections with names. See [Where DNS fits](how-it-works.md#where-dns-fits).

On macOS, iPhone, and Android, the system sends traffic for the current subnet directly, outside the virtual interface and routing rules.

Only one Rivulet virtual interface can run per device. Insufficient privileges cause startup failure with the denied step identified. Windows needs `wintun.dll` next to `rivulet.exe`. The installer includes it.

The following sections describe interface behavior. See [Device settings](../reference/device.md#virtual-interface) for all parameters.

### Addresses

Without `tun.address`, Rivulet independently selects the first available IPv4 and IPv6 ranges in order.

| Order | IPv4 | IPv6 |
| --- | --- | --- |
| 1 | `172.19.0.1/30` | `fdfe:dcba:9876::1/126` |
| 2 | `172.30.255.253/30` | `fd31:7269:7675::1/126` |
| 3 | `10.254.255.253/30` | `fd5b:8ac3:14d2::1/126` |
| 4 | `192.168.254.253/30` | `fda7:22c4:9b06::1/126` |

Ranges already used by interfaces or routes are skipped. Specify `address` if all are occupied. iOS cannot inspect system routes and always uses the first candidate. Explicit addresses still apply if they overlap other networks. `rivulet config check` warns about overlaps.

With `interface_name` set, changing the address or MTU requires restarting the kernel. Otherwise Rivulet creates a new interface without a restart.

### Protocol support

Forwarding depends on the protocol and the destination selected by rules.

| Protocol | Direct | Tailscale and WireGuard endpoints | Proxy nodes |
| --- | --- | --- | --- |
| TCP | Forward | Forward | Forward |
| UDP | Forward | Forward | Forward if supported, otherwise reject |
| Ping | Forward with actual latency | Forward | TrustTunnel and MASQUE forward, others reject |
| Other IP protocols such as GRE | Forward except on Android | Drop | Drop |

- Most proxy nodes cannot forward ping. To check whether a proxied site works, use [`rivulet diagnose`](connections.md#make-a-test-connection).
- Other IP protocols match no `network` condition. Use `ip_protocol`.
- For other IP protocols, replies may reach the wrong app if multiple apps use the same protocol with one host. For example, two GRE tunnels to one host cannot run together.
- Rejected UDP, ping, and other protocol traffic is logged only once per 60 seconds. Configuration changes, node switches, or network changes trigger reevaluation.

### Strict routing

Some programs bypass the virtual interface, for example by querying a router directly. IPv6 also bypasses an IPv4-only interface on a dual-stack device. `tun.strict_route` rejects traffic for unconfigured address families and port 53 queries outside the virtual interface. It defaults to off.

| Platform | Limits |
| --- | --- |
| macOS | DNS from other root processes is exempt. Earlier allow rules in pf can prevent enforcement |
| Windows | Blocked TCP fails immediately. UDP is silently dropped. With `system_dns` enabled, the system DNS client uses only virtual interface resolvers regardless of this setting |

## Phones

Mobile systems require apps to create virtual interfaces through the system VPN. Starting the VPN enables capture and prompts for permission the first time. The CLI can inspect phone capture status but cannot toggle it.

Phones can also open a proxy port under More › Local Proxy for apps with explicit proxy support.

### Choosing VPN apps

Android lets you capture only selected apps or exclude selected apps. Unlike [app rules](../reference/config/rules/conditions.md#processes-and-apps), exclusions bypass Rivulet completely and never appear in Connections. Apps inside the VPN still follow rules. Use this to proxy a few apps or exclude an app that malfunctions with VPN access.

Change the VPN app selection in Settings, corresponding to `include_package` or `exclude_package`. Reconnect the VPN to apply it. Uninstalled apps are ignored. If none of the apps in `include_package` are installed, no apps enter the VPN. Apps sharing a user ID must be selected together.

## Using another VPN

Phones allow one VPN at a time. Starting another disconnects Rivulet and triggers a notification.

Computers can run multiple VPNs. The outcome depends on the other VPN's routes. A VPN limited to certain subnets can coexist and usually receives their traffic. If a full-tunnel VPN uses identical routes to Rivulet, opening the virtual interface fails with the conflicting route identified.

To use proxies alongside Tailscale or WireGuard, configure them as [endpoints](../reference/config/endpoints/index.md) in Rivulet. No separate VPN is needed.

## After exit or a crash

A normal exit restores all system settings. After forced termination the system removes the virtual interface and its routes. For persistent settings such as system proxy, Rivulet records original values before editing. The service supervisor or next startup restores them. You can also run cleanup manually.

```sh
sudo rivulet cleanup
```

Settings changed by other programs in the meantime remain intact. See [Cleaning up leftover changes](../reference/cli.md#cleaning-up-leftover-changes).

## Blocking traffic after a crash

Between a crash and restart, traffic goes directly by default. This preserves connectivity but exposes normally proxied traffic to the local network. Set `tun.block_when_down` to `true` to reject traffic normally routed into the virtual interface during that window, including existing connections. Upgrades and hot reload keep networking available.

This option requires the [system service](running.md#system-service) on Linux or macOS. Linux also requires kernel 5.12 or later and systemd. Elsewhere it has no effect and `rivulet config check` warns you.

| Destination | During blocking |
| --- | --- |
| This device, LAN, DHCP | Reachable |
| Ranges excluded by `tun.route_exclude_address` | Reachable |
| Port 53 at any address, including routers | Rejected |
| Other addresses | Rejected |

If the kernel cannot restart, restore access in any of these ways.

- Stop the service. On Linux run `sudo systemctl stop rivulet`. On macOS run `sudo launchctl bootout system/dev.rivulet.service`, substituting `dev.rivulet.Rivulet.daemon` for an app-installed service.
- Run `sudo rivulet cleanup`.
- Restart the computer.

`rivulet service status` shows whether traffic is blocked, when blocking began, and how to release it. Be aware of these limits.

- Blocking does not cover the time between boot and service startup or a manual service restart.
- Even during normal operation, port 53 traffic bypassing the virtual interface is rejected as with strict routing.
- Linux also blocks programs binding directly to physical interfaces, such as NetworkManager connectivity checks. Containers using LAN DNS cannot resolve names. After a network switch during blocking, devices with public addresses on the new network remain unreachable until recovery.
- macOS exempts programs binding directly to physical interfaces. Root processes can query LAN DNS servers. Single-address ranges (`/32` or `/128`) are exempt.
