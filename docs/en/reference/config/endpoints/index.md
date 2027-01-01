# Endpoints

An endpoint joins this device to a Tailscale or WireGuard network.

Rules can route traffic to nodes or endpoints. A node is a server that forwards traffic on your behalf. An endpoint makes this device a network member, so it can reach other devices and they can reach it. Endpoints and proxies share a virtual interface, allowing both to run together on a phone.

```jsonc
"endpoints": [
  { "name": "Home network", "type": "tailscale" }
]
```

## Endpoint types

| `type` | Network | Traffic sent to it |
| --- | --- | --- |
| `tailscale` | [Tailscale](tailscale.md) or Headscale | Other devices' addresses and names automatically, without rules |
| `wireguard` | [WireGuard](wireguard.md) | Connections selected by rules or `final` |

You can declare multiple endpoints and even join multiple Tailscale networks simultaneously.

## Use cases

| Task | Tailscale | WireGuard |
| --- | --- | --- |
| Reach other devices | Automatic, including by name | Match peer address ranges with rules |
| Reach a peer's subnet | Automatic with [`accept_routes`](tailscale.md#accessing-advertised-subnets) | Include the subnet in `allowed_ips` and match it with a rule |
| Access the internet through a peer | Select an [exit node](tailscale.md#exit-nodes) | Include `0.0.0.0/0` in the peer's `allowed_ips`. See [Internet access through a peer](wireguard.md#internet-access-through-a-peer) |
| Let other devices use local services | Yes | Yes |
| Let devices reach a subnet or the internet through this device | [Advertise subnets or act as an exit node](tailscale.md#access-from-other-devices). Routing rules apply | Yes. Routing rules apply |
| Resolve device names | [MagicDNS](../dns/servers.md#magicdns) | No |
| Transfer files | [Taildrop](tailscale.md#file-transfers) | No |

Endpoints support TCP, UDP, and ping. Add one to a [group](../groups.md) to switch between a proxy and an exit node.

## Where settings go

The configuration's `endpoints` section describes networks and can be shared across devices. Store local identity, keys, and addresses under `endpoints` in [Device settings](../../device.md#local-endpoint-identity), keyed by endpoint name.

For Tailscale, sign in through the app or `rivulet tailscale login`. For WireGuard, enter your private key and tunnel address in device settings.
