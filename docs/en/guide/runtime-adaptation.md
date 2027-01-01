# Automatic network adjustments

When only part of a network fails, such as IPv6 or QUIC, the kernel changes how it connects and switches back after recovery. It calls these findings conclusions. They come from real connections and appear under Handled in [Insights](insight.md#alerts). Usually no action is needed. This page explains how to inspect and clear findings or override behavior. See [Design](../design.md#network-changes) for the underlying criteria.

## Possible findings

| Finding | Name for clearing | Kernel response |
| --- | --- | --- |
| IPv6 unreachable | `ipv6-unreachable` | Direct uses IPv4 only. Proxied connections pass hostnames to nodes whenever possible |
| QUIC unreachable | `quic-unreachable` | Reject QUIC immediately so apps can switch to TCP |
| Large packets lost | `mtu-blackhole` | Use smaller segments on new connections. Limited to Linux, Android, and the macOS system service |
| Web sign-in required | `captive-portal` | Connect directly to the sign-in page and keep other traffic subject to rules |
| Suspicious DNS answer | `suspect-dns` | Ignore local resolution for this domain for five minutes and reevaluate rules |

## Inspecting findings

```sh
rivulet networks conclusions
rivulet networks conclusions --wide   # Include evidence counts and scope
```

`network` applies to direct connections on this network. `node` applies only to the indicated node. Use `rivulet flows show <id>` to check whether a connection was affected.

## Clearing findings

The kernel periodically rechecks using real traffic. Manual clearing is rarely necessary. If you're sure the network has recovered, clear findings immediately.

```sh
rivulet networks clear current                    # All findings for this network
rivulet networks clear current ipv6-unreachable   # One type
rivulet networks clear Tokyo                      # One node
```

New connections retry the original approach after clearing. Existing connections stay unchanged. Persistent problems produce the same findings again.

## Network sign-in

Once the kernel confirms sign-in is required, `rivulet status` shows the login page address. Open it in a browser and sign in. Any successful proxied connection restores normal operation. Android uses the system login notification without displaying an address.

If the page loads incompletely, allow all traffic to go directly for ten minutes.

```sh
rivulet networks bypass-portal
```

Direct access ends early once sign-in finishes. The command refuses to run without a detected login page.

## Specifying behavior in the configuration

Explicit settings take priority over automatic adjustments.

- **IPv6.** Setting `dns.strategy` explicitly prevents automatic findings from disabling IPv6, even if you specify the default `prefer_ipv4`. See [DNS strategy](../reference/config/dns/index.md).
- **DNS answers.** Suspicious-answer detection excludes names answered by `dns.hosts`, DNS rules, or explicit resolvers.
- **QUIC.** To always block QUIC, reject it with a [rule](../reference/config/rules/index.md#common-tasks). Configuration cannot disable automatic QUIC detection.

## Persistence

Network findings persist per network. Rivulet reuses them on reconnection and rechecks on first use. Records expire after 90 days without connecting. Cellular and node findings stay in memory only. Suspicious DNS findings never persist.

Waking after at least 30 seconds of sleep [counts as a network change](running.md#sleep-and-network-changes). Relay-only Tailscale endpoints check existing connections. Set `wake_relay_probe` to `false` to disable that check.
