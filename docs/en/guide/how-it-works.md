# How it works

Rivulet receives network connections from your device, routes each according to the configuration, and records the result. This page follows one connection. Later sections cover settings for each step.

## The life of a connection

### Capture

Traffic enters Rivulet in three ways.

- **Proxy port.** Rivulet opens a local port for both HTTP and SOCKS5. Apps must configure a proxy explicitly. Other LAN devices can use it too.
- **System proxy.** Point system proxy settings at that port. Apps that honor them, such as browsers, use Rivulet. Other apps are unaffected.
- **Virtual interface (TUN).** The system routes traffic to a virtual network interface that Rivulet reads. Apps need no proxy support. This also captures UDP and ping.

The system proxy and virtual interface can run together. Phones mainly use a virtual interface provided by the system VPN. See [Capturing traffic](capture.md) for trade-offs and limitations.

### Identify the destination

Most rules use domain names, while connections arriving through the virtual interface carry only a destination address. Apps usually look up names first. When Rivulet answers those queries it can recover the name from the address. Only if that history is missing and rules require a name does it inspect the app's initial data.

Connections through a proxy port usually include the domain name.

### Match rules

[Rules](../reference/config/rules/index.md) run from top to bottom until one matches. That rule determines the route. With no match, `final` supplies the destination.

LAN and Tailscale traffic considers only rules explicitly covering the target. Without a match, LAN devices use Direct and Tailscale devices use their endpoint. Neither uses `final`.

### Route the connection

A rule returns a name identifying one of the following destinations.

- `direct` connects directly to the target.
- `block` blocks the connection.
- A [node](../reference/config/nodes/index.md) forwards through a proxy server.
- A [group](../reference/config/groups.md) selects one of several nodes. Referencing a group lets you switch nodes without editing the rules.
- An [endpoint](../reference/config/endpoints/index.md) sends traffic into a Tailscale or WireGuard network.

### Record the result

The matched rule, outbound route, stage timings, and failure reason stay on the device for [Connections](connections.md) and [Insights](insight.md). Rivulet never uploads them.

## Where DNS fits

Apps resolve a name before connecting, so the answer affects later steps. Without explicit DNS servers, Rivulet checks the domain's route first. Direct domains receive real addresses. Proxied domains receive virtual addresses so Rivulet can pass the domain to the node when connecting. For IP-only nodes, Rivulet [looks up the address](../reference/config/dns/index.md) through that node.

Usually you can leave DNS alone without duplicating routing rules. See [DNS](../reference/config/dns/index.md).

## Two kinds of settings

| | Contents | Portable across devices? |
| --- | --- | --- |
| [Configuration](../reference/config/index.md) | Nodes, groups, rules, and DNS determining where connections go | Yes, unchanged |
| [Device settings](../reference/device.md) | Capture methods, listening ports, endpoint keys, and control interface | Specific to one device |

A device can store several configurations and use one at a time. Switching preserves device settings. Changes take effect immediately and retain history. See [Making and undoing changes](changes.md).

## Components

- The **kernel** performs all the steps above. On computers it can run as a system service and continue after the app closes. See [Running and updating](running.md).
- The **app** displays status and edits settings. Forwarding happens in the kernel.
- The **`rivulet` CLI** provides full inspection, editing, and troubleshooting functions for servers, scripts, and [agents](agent.md). See [Command line](../start/cli.md).
- The **web panel** lets you inspect and control the kernel in a browser. The kernel serves it when enabled. It defaults to off. See [Web panel and remote control](panel.md).

Each device runs its own kernel. See [Multiple devices](devices.md) to share configurations or view a phone from your computer. See [Platform differences](platforms.md) for available features.
