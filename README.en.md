# Rivulet

A cross-platform proxy kernel built in Rust, with native apps. The command-line interface is in English.

macOS · Windows · iOS · Android · Linux

[Download](#download) · [Manual](https://rivuletnet.github.io/rivulet/en/) · [Examples](https://rivuletnet.github.io/rivulet/en/examples/) · [Design](https://rivuletnet.github.io/rivulet/en/design) · [中文](README.md) · [Русский](README.ru.md)

<p align="center">
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/public/shots/mac-home-dark.webp"><img src="docs/public/shots/mac-home-light.webp" width="820" alt="The home page on macOS"></picture>
</p>

## Features

- **[Insights](https://rivuletnet.github.io/rivulet/en/guide/insight)**: records how your real connections perform, so you can see why the network got slow. The data stays on the device.
- **[Rules and DNS](https://rivuletnet.github.io/rivulet/en/reference/config/rules/)**: route by domain, app, current network and source device, using the rule sets of sing-box, mihomo and Surge as they are.
- **[Hot reload](https://rivuletnet.github.io/rivulet/en/guide/changes)**: change the configuration without a restart, while unaffected connections carry on. Preview a change, make it temporary, or roll it back.
- **[Seamless updates](https://rivuletnet.github.io/rivulet/en/guide/running#connections-during-updates)**: update the kernel on a computer without cutting the network. The new kernel takes over the ports and the virtual interface, and the old one exits once its connections are done.
- **[Adapting to networks](https://rivuletnet.github.io/rivulet/en/guide/runtime-adaptation)**: adjusts how it connects to suit each network, and goes back when the network recovers.
- **[Connected devices](https://rivuletnet.github.io/rivulet/en/guide/devices)**: share one configuration between devices, look at a phone's connections from a computer, and manage another computer.
- **[Agents](https://rivuletnet.github.io/rivulet/en/guide/agent)**: Codex, Claude Code and others can diagnose the network and edit the configuration directly, with no plugin to install.
- **[Proxies and overlay networks](https://rivuletnet.github.io/rivulet/en/reference/config/endpoints/)**: use proxies, Tailscale and WireGuard at the same time on one virtual interface.

## Apps

All four apps run the same kernel and can share one configuration. Each is built with the native controls of its system.

<p align="center">
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/public/shots/mac-insight-dark.webp"><img src="docs/public/shots/mac-insight-light.webp" width="49%" alt="The Insights page on macOS"></picture>
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/public/shots/windows-home-dark.webp"><img src="docs/public/shots/windows-home-light.webp" width="49%" alt="The home page on Windows"></picture>
</p>
<p align="center">
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/public/shots/iphone-home-dark.webp"><img src="docs/public/shots/iphone-home-light.webp" width="31%" alt="The home page on iOS"></picture>
  &emsp;
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/public/shots/android-home-dark.webp"><img src="docs/public/shots/android-home-light.webp" width="31%" alt="The home page on Android"></picture>
</p>

## Download

| Platform | Requires | Package |
| --- | --- | --- |
| macOS | macOS 27, Apple silicon | [`macos-arm64.dmg`](https://github.com/rivuletnet/rivulet/releases/latest) |
| Windows | 64-bit Windows 11 | [`windows-x86_64-setup.exe`](https://github.com/rivuletnet/rivulet/releases/latest) |
| Android | Android 12, 64-bit ARM | [`android-arm64.apk`](https://github.com/rivuletnet/rivulet/releases/latest) |
| iOS | iOS 27 | [built from source](https://rivuletnet.github.io/rivulet/en/start/build) only, for now |
| Linux | glibc 2.28 | [`linux-x86_64.tar.gz`, `linux-arm64.tar.gz`](https://github.com/rivuletnet/rivulet/releases/latest), with the [command line](https://rivuletnet.github.io/rivulet/en/start/cli) and the [web panel](https://rivuletnet.github.io/rivulet/en/guide/panel) only |

The macOS and Windows packages are unsigned. You may need to [allow the app to open](https://rivuletnet.github.io/rivulet/en/start/install#blocked-on-first-launch) on first launch. For the next steps, see [Getting started](https://rivuletnet.github.io/rivulet/en/).

Rivulet does not come with nodes. You need your own server or a subscription. This is a pre-release: the configuration format may change before the first stable release; see the release notes.

## Protocols and compatibility

| Kind | Supported |
| --- | --- |
| [Proxy](https://rivuletnet.github.io/rivulet/en/reference/config/nodes/) | Naive, VLESS (REALITY, Vision, Encryption), VMess, Trojan, Hysteria2, TUIC, [Tsubasa](https://rivuletnet.github.io/rivulet/en/reference/config/nodes/tsubasa), Snell v4 to v6, AnyTLS, Shadowsocks, TrustTunnel, MASQUE, SOCKS, HTTP |
| [Overlay](https://rivuletnet.github.io/rivulet/en/reference/config/endpoints/) | Tailscale, WireGuard |
| [Rule sets](https://rivuletnet.github.io/rivulet/en/reference/config/rule-sets) | sing-box, mihomo, Surge |
| [Import](https://rivuletnet.github.io/rivulet/en/guide/import) | Whole configurations of Clash, mihomo, sing-box and Surge, node links and subscriptions |

## Learn more

- [How it works](https://rivuletnet.github.io/rivulet/en/guide/how-it-works): the steps a connection goes through, and which setting affects which step.
- [Configuration](https://rivuletnet.github.io/rivulet/en/reference/config/): the parts of the file, every field, and what happens when you leave one out.
- [Command line](https://rivuletnet.github.io/rivulet/en/reference/cli): all commands of `rivulet`.
- [Design](https://rivuletnet.github.io/rivulet/en/design): why the kernel is designed the way it is, and how it works.
- [Questions](https://rivuletnet.github.io/rivulet/en/guide/faq)

## Contributing and license

[Open an issue](https://github.com/rivuletnet/rivulet/issues/new/choose) for problems and suggestions, and report security problems [in private](SECURITY.md). Read [CONTRIBUTING.md](CONTRIBUTING.md) before sending code.

The code is licensed under [GPL-3.0-or-later](LICENSE), with an [additional permission](EXCEPTION) to distribute it together with the listed Windows components. See [BRANDING](BRANDING) for the name and the icon, and [NOTICE](NOTICE) for the bundled data.
