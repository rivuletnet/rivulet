# Rivulet

[中文](README.md)

[Download](#download) · [Manual](https://rivuletnet.github.io/rivulet/) · [Design](docs/design.md) · [Examples](docs/examples/index.md)

Rivulet is a proxy kernel written in Rust. It has apps for macOS, Windows, iOS and Android, and also runs with just a command line or a web panel.

It forwards traffic by rules and keeps track of which rule and node each connection used and where its time went. When something is slow or will not connect, you can find out whether the site, the node, DNS or your own network is at fault.

<p align="center">
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/public/shots/mac-home-dark.webp"><img src="docs/public/shots/mac-home-light.webp" width="820" alt="The home page on macOS"></picture>
</p>

This is a pre-release. The configuration format may change before the first stable release; see the release notes. The apps and the documentation are in Chinese for now, the command line is in English.

## Kernel

### Network insight

A site that opened in 200 ms yesterday takes two seconds today, and the app only shows a spinner. Rivulet records how long the stages of a connection take and compares them with how fast the same site and node usually are on the same network, which shows the stage that got slower. When dozens of connections fail for one reason, it reports one problem.

The data comes from your ordinary traffic is kept on the device and is not uploaded. [Design](docs/design.md#洞察)

<p align="center">
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/public/shots/mac-insight-dark.webp"><img src="docs/public/shots/mac-insight-light.webp" width="820" alt="The insight page on macOS"></picture>
</p>

### Hot reload

Changing the configuration does not restart the kernel. If you replace one node, connections through the others, the DNS cache and the Tailscale login stay as they are. A new configuration takes effect only after all of it has been checked; with an error in it, the old one keeps running.

You can look before you apply. `rivulet config plan` lists the settings that would change and the connections affected, and `rivulet rules preview` tries new rules on your recent connections. [Design](docs/design.md#配置热重载)

### Undoing changes

A change you are not sure about can be temporary and undo itself. What is already in the file can be taken back too: each configuration keeps up to 20 versions, comments included. [Design](docs/design.md#撤回改动)

```sh
rivulet overlays add --for 10m patch.json   # undone after 10 minutes
rivulet config rollback 42                  # back to version 42
```

### Updates without interruption

On macOS, Linux, and Windows with the system service, updating the kernel does not cut the network. The new process takes over the ports and the virtual interface, and the old one exits once its connections are done, after ten minutes at most by default. This does not work yet for connections through a Tailscale endpoint, which close during the update. [Design](docs/design.md#不中断的更新) · [What still closes](docs/guide/running.md#更新时的连接)

### Adjusting to broken networks

Some networks have IPv6 that goes nowhere, some block QUIC, some drop large packets. Rivulet switches to another way of connecting, tries the original one again later, and goes back once it works. Adjusting the packet size is not available on Windows and iOS. Rivulet also recognizes networks that want you to log in first, as in hotels and airports.

`rivulet networks conclusions` shows what the kernel has concluded about the current network. You can clear any of it. [Details](docs/guide/runtime-adaptation.md)

### Rules and DNS

Rules match domains, addresses, ports, transport and application protocols, apps, the current network and the device a connection comes from, and conditions combine with and, or and not. A match goes to a node, a group, Tailscale or WireGuard, or it is connected directly or blocked, with TCP, UDP and ping handled separately where needed. The rule sets of sing-box, mihomo and Surge work as they are, in the [supported formats](docs/reference/config/rule-sets.md). To see why a site goes through a certain node, ask `rivulet why`:

```console
$ rivulet why -v www.example.com
www.example.com:443 over tcp in mode rule (generation 1)
  rule 1: missed (domain_suffix)
=> outbound tokyo (final)
```

Domains that go through a proxy are by default resolved by the node, direct ones by the DNS of the current network. A rule with `resolve` looks the domain up locally first. [Rules](docs/reference/config/rules/index.md) · [DNS](docs/reference/config/dns/index.md)

### Proxies and overlay networks

A phone runs one VPN at a time, so a proxy app and Tailscale cannot both be on. Rivulet has Tailscale and WireGuard built in, on the same virtual interface as the proxies, and they work together. Reaching your Tailscale devices needs no extra rules. [Design](docs/design.md#代理与组网)

### Derived configuration

A working configuration needs only nodes and rules:

```jsonc
{
  "nodes": [{ "name": "tokyo", "type": "socks", "server": "tokyo.example.org:1080" }],
  "rules": [{ "domain_suffix": "example.org", "to": "direct" }],
  "final": "tokyo"
}
```

Who resolves the names of nodes, whether the local network is direct, which addresses the virtual interface gets: the kernel decides what you leave out and follows what you write. `rivulet config facts` lists the value in effect for each setting and where it came from. [Configuration](docs/reference/config/index.md#默认行为)

### Protocols

| Kind | Supported |
| --- | --- |
| Proxy | Naive, VLESS (REALITY, Vision, Encryption), VMess, Trojan, Hysteria2, TUIC, Snell v4 to v6, AnyTLS, Shadowsocks, TrustTunnel, MASQUE, SOCKS, HTTP |
| Overlay | Tailscale, WireGuard |
| Import | Whole configurations of Clash, mihomo, sing-box and Surge, node links and subscriptions |

See [nodes](docs/reference/config/nodes/index.md) for the parameters of each protocol and [importing](docs/guide/import.md) for what is converted.

## Apps

All four apps run the same kernel and can share one configuration. Each is built with the native controls of its system.

<p align="center">
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/public/shots/iphone-home-dark.webp"><img src="docs/public/shots/iphone-home-light.webp" width="31%" alt="The home page on iOS"></picture>
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/public/shots/iphone-insight-dark.webp"><img src="docs/public/shots/iphone-insight-light.webp" width="31%" alt="The insight page on iOS"></picture>
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/public/shots/iphone-rules-dark.webp"><img src="docs/public/shots/iphone-rules-light.webp" width="31%" alt="The rules page on iOS"></picture>
</p>

- **Following**: keep the configuration on one computer, and phones and other computers follow it and update when it changes. Each device runs on its own; no traffic goes through that computer. [More](docs/design.md#多台设备)
- **Sharing**: encrypt a configuration and send it to someone, or hand it straight to a device nearby. [More](docs/guide/devices.md#分享给别人)
- **Agents**: Claude Code, Codex and other agents use the `rivulet` command to look into network problems and edit the configuration, with no plugin to install. From your computer they can also look at a phone that allows it. The macOS and Windows apps tell you when they change it, and you can usually undo it within an hour. [More](docs/design.md#控制接口与-agent)

Rivulet does not come with nodes. You need your own server or a subscription.

## Download

Packages are on the [releases page](https://github.com/rivuletnet/rivulet/releases).

| System | File name ends with | Requires |
| --- | --- | --- |
| macOS | `macos-arm64.dmg` | macOS 27, Apple silicon |
| Windows | `windows-x86_64-setup.exe` | 64-bit Windows 11 |
| Android | `android-arm64.apk` | Android 12 or later, 64-bit ARM |
| Linux | `linux-x86_64.tar.gz`, `linux-arm64.tar.gz` | glibc 2.28 or later |

The iOS app requires iOS 27 and can only be [built from source](docs/start/build.md) for now. Check downloads against `SHA256SUMS` on the releases page.

The macOS and Windows packages have no developer signature, so the system may block them the first time. On macOS, open System Settings › Privacy & Security and choose Open Anyway; a version you download by hand asks again. On Windows, choose More info, then Run anyway.

For Linux and servers, see the [command line guide](docs/start/cli.md).

## Documentation

In Chinese: [Manual](docs/index.md) · [Design](docs/design.md) · [Examples](docs/examples/index.md) · [Command line](docs/reference/cli.md) · [Questions](docs/guide/faq.md)

## Feedback and contributions

[Open an issue](https://github.com/rivuletnet/rivulet/issues/new/choose) for problems and suggestions, and report security problems [in private](SECURITY.md). Read [CONTRIBUTING.md](CONTRIBUTING.md) before sending code.

## License

The code is licensed under [GPL-3.0-or-later](LICENSE), with an [additional permission](EXCEPTION) to distribute it together with the listed Windows components. See [BRANDING](BRANDING) for the name and the icon, and [NOTICE](NOTICE) for the bundled data.
