# Rivulet

A cross-platform proxy kernel built in Rust, with native apps.

macOS · Windows · iOS · Android · Linux

[Download](#download) · [Manual](https://rivuletnet.github.io/rivulet/en/) · [Examples](https://rivuletnet.github.io/rivulet/en/examples/) · [Design](https://rivuletnet.github.io/rivulet/en/design) · [X (@rivuletdev)](https://x.com/rivuletdev) · [中文](README.md) · [Русский](README.ru.md)

<p align="center">
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/public/shots/mac-home-dark.webp"><img src="docs/public/shots/mac-home-light.webp" width="820" alt="The home page on macOS"></picture>
</p>

## Features

- **[Insights](https://rivuletnet.github.io/rivulet/en/guide/insight)** uses real connection timings to help explain slowdowns. Your data stays on the device.
- **[Rules and DNS](https://rivuletnet.github.io/rivulet/en/reference/config/rules/)** route traffic by domain, app, current network, or source device. Use existing sing-box, mihomo, and Surge rule sets directly.
- **[Hot reload](https://rivuletnet.github.io/rivulet/en/guide/changes)** applies configuration changes while unaffected connections keep running. Preview edits, try them temporarily, or roll them back.
- **[Seamless updates](https://rivuletnet.github.io/rivulet/en/guide/running#connections-during-updates)** let a new desktop kernel take over listening ports and the virtual interface while the previous kernel finishes its connections.
- **[Adapting to networks](https://rivuletnet.github.io/rivulet/en/guide/runtime-adaptation)** lets Rivulet adjust how it connects on each network and switch back automatically after recovery.
- **[Connected devices](https://rivuletnet.github.io/rivulet/en/guide/devices)** can share a configuration. Inspect phone connections from a computer or manage another computer remotely.
- **[Agents](https://rivuletnet.github.io/rivulet/en/guide/agent)** such as Codex and Claude Code can diagnose network problems and edit configurations without plugins.
- **[Proxies and overlay networks](https://rivuletnet.github.io/rivulet/en/reference/config/endpoints/)** can share one virtual interface. Use proxies, Tailscale, and WireGuard together.

## Apps

All four apps run the same kernel and can share one configuration. Each uses native controls. The apps and web panel are available in Simplified Chinese, English, and Russian. The CLI uses English.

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
| [Windows 10 / 11](https://rivuletnet.github.io/rivulet/en/start/install#windows-10-and-windows-11) | Windows 10 21H2 (build 19044) or later, x64 | [`windows-x86_64-setup.exe`](https://github.com/rivuletnet/rivulet/releases/latest) |
| Android | Android 12, 64-bit ARM | [`android-arm64.apk`](https://github.com/rivuletnet/rivulet/releases/latest) |
| iOS | iOS 27 | [built from source](https://rivuletnet.github.io/rivulet/en/start/build) only, for now |
| Linux | glibc 2.28 | [`linux-x86_64.tar.gz`, `linux-arm64.tar.gz`](https://github.com/rivuletnet/rivulet/releases/latest), with the [command line](https://rivuletnet.github.io/rivulet/en/start/cli) and the [web panel](https://rivuletnet.github.io/rivulet/en/guide/panel) only |

The macOS and Windows packages are unsigned. You may need to [allow the app to open](https://rivuletnet.github.io/rivulet/en/start/install#blocked-on-first-launch) on first launch. For the next steps, see [Getting started](https://rivuletnet.github.io/rivulet/en/).

Rivulet does not come with nodes. You need your own server or a subscription. The configuration format may change before the first stable release. Check the release notes for changes.

## Protocols and compatibility

| Kind | Supported |
| --- | --- |
| [Proxy](https://rivuletnet.github.io/rivulet/en/reference/config/nodes/) | Naive, VLESS (REALITY, Vision, Encryption), VMess, Trojan, Hysteria2, TUIC, [Tsubasa](https://rivuletnet.github.io/rivulet/en/reference/config/nodes/tsubasa), Snell v4 to v6, AnyTLS, Shadowsocks, TrustTunnel, MASQUE, SOCKS, HTTP |
| [Overlay](https://rivuletnet.github.io/rivulet/en/reference/config/endpoints/) | Tailscale, WireGuard |
| [Rule sets](https://rivuletnet.github.io/rivulet/en/reference/config/rule-sets) | sing-box, mihomo, Surge |
| [Import](https://rivuletnet.github.io/rivulet/en/guide/import) | Complete Clash, mihomo, sing-box, and Surge configurations, node links, and subscriptions |

## Learn more

- [How it works](https://rivuletnet.github.io/rivulet/en/guide/how-it-works) follows a connection through each stage and explains which settings affect it.
- [Configuration](https://rivuletnet.github.io/rivulet/en/reference/config/) describes every field and its default behavior.
- [Command line](https://rivuletnet.github.io/rivulet/en/reference/cli) covers every `rivulet` command.
- [Design](https://rivuletnet.github.io/rivulet/en/design) explains how the kernel works and why it was built this way.
- [Frequently asked questions](https://rivuletnet.github.io/rivulet/en/guide/faq)

## Contributing and license

[Open an issue](https://github.com/rivuletnet/rivulet/issues/new/choose) for problems and suggestions, and report security problems [in private](SECURITY.md). Read [CONTRIBUTING.md](CONTRIBUTING.md) before sending code.

The code is licensed under [GPL-3.0-or-later](LICENSE), with an [additional permission](EXCEPTION) to distribute it together with the listed Windows components. See [BRANDING](BRANDING) for the name and the icon, and [NOTICE](NOTICE) for the bundled data.
