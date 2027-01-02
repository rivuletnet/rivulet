# Rivulet

一个用 Rust 构建的跨平台代理内核与原生客户端。

macOS · Windows · iOS · Android · Linux

[下载](#下载与安装) · [使用手册](https://rivuletnet.github.io/rivulet/) · [配置示例](https://rivuletnet.github.io/rivulet/examples/) · [设计理念](https://rivuletnet.github.io/rivulet/design) · [X (@rivuletdev)](https://x.com/rivuletdev) · [English](README.en.md) · [Русский](README.ru.md)

<p align="center">
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/public/shots/mac-home-dark.webp"><img src="docs/public/shots/mac-home-light.webp" width="820" alt="macOS 客户端的首页"></picture>
</p>

## 特性

- **[网络洞察](https://rivuletnet.github.io/rivulet/guide/insight)**：记录真实连接的表现，了解网络为什么变慢。数据只保存在本机。
- **[规则与 DNS](https://rivuletnet.github.io/rivulet/reference/config/rules/)**：按域名、应用、所在网络和来源设备分流，直接使用 sing-box、mihomo 和 Surge 的规则集。
- **[配置热重载](https://rivuletnet.github.io/rivulet/guide/changes)**：修改配置不用重启，不受影响的连接继续使用。支持预演、临时修改和回滚。
- **[平滑更新](https://rivuletnet.github.io/rivulet/guide/running#更新时的连接)**：电脑上更新内核不用断网。新内核接过端口和虚拟网卡，旧内核把已有的连接处理完再退出。
- **[网络自适应](https://rivuletnet.github.io/rivulet/guide/runtime-adaptation)**：根据不同网络环境自动调整连接行为，网络恢复后再改回来。
- **[设备互联](https://rivuletnet.github.io/rivulet/guide/devices)**：多台设备共享配置，在电脑上查看手机的连接，管理另一台电脑。
- **[Agent 支持](https://rivuletnet.github.io/rivulet/guide/agent)**：让 Codex、Claude Code 等直接诊断网络和修改配置，不需要安装插件。
- **[代理与组网](https://rivuletnet.github.io/rivulet/reference/config/endpoints/)**：在同一个虚拟网卡中同时使用代理、Tailscale 和 WireGuard。

## 客户端

四个客户端用的是同一个内核，配置可以通用，界面用各系统的原生控件编写。客户端和网页面板支持简体中文、英语和俄语，命令行使用英文。

<p align="center">
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/public/shots/mac-insight-dark.webp"><img src="docs/public/shots/mac-insight-light.webp" width="49%" alt="macOS 客户端的洞察页"></picture>
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/public/shots/windows-home-dark.webp"><img src="docs/public/shots/windows-home-light.webp" width="49%" alt="Windows 客户端的首页"></picture>
</p>
<p align="center">
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/public/shots/iphone-home-dark.webp"><img src="docs/public/shots/iphone-home-light.webp" width="31%" alt="iOS 客户端的首页"></picture>
  &emsp;
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/public/shots/android-home-dark.webp"><img src="docs/public/shots/android-home-light.webp" width="31%" alt="Android 客户端的首页"></picture>
</p>

## 下载与安装

| 平台 | 最低要求 | 安装包 |
| --- | --- | --- |
| macOS | macOS 27，Apple 芯片 | [`macos-arm64.dmg`](https://github.com/rivuletnet/rivulet/releases/latest) |
| [Windows 10 / 11](https://rivuletnet.github.io/rivulet/start/install#windows-10-和-windows-11) | Windows 10 21H2（内部版本 19044）及以上，x64 | [`windows-x86_64-setup.exe`](https://github.com/rivuletnet/rivulet/releases/latest) |
| Android | Android 12，64 位 ARM | [`android-arm64.apk`](https://github.com/rivuletnet/rivulet/releases/latest) |
| iOS | iOS 27 | 目前只能[从源码构建](https://rivuletnet.github.io/rivulet/start/build) |
| Linux | glibc 2.28 | [`linux-x86_64.tar.gz`、`linux-arm64.tar.gz`](https://github.com/rivuletnet/rivulet/releases/latest)，只有[命令行](https://rivuletnet.github.io/rivulet/start/cli)和[网页面板](https://rivuletnet.github.io/rivulet/guide/panel) |

macOS 和 Windows 的安装包没有开发者签名，首次打开时可能需要[手动放行](https://rivuletnet.github.io/rivulet/start/install#首次打开被系统拦下)。安装之后的步骤见[开始使用](https://rivuletnet.github.io/rivulet/)。

Rivulet 不提供节点，需要自备服务器或订阅。当前为预发布版，配置格式在正式版发布前可能有变动，以发布说明为准。

## 协议与兼容性

| 类别 | 支持 |
| --- | --- |
| [代理](https://rivuletnet.github.io/rivulet/reference/config/nodes/) | Naive、VLESS（REALITY、Vision、Encryption）、VMess、Trojan、Hysteria2、TUIC、[Tsubasa](https://rivuletnet.github.io/rivulet/reference/config/nodes/tsubasa)、Snell v4 到 v6、AnyTLS、Shadowsocks、TrustTunnel、MASQUE、SOCKS、HTTP |
| [组网](https://rivuletnet.github.io/rivulet/reference/config/endpoints/) | Tailscale、WireGuard |
| [规则集](https://rivuletnet.github.io/rivulet/reference/config/rule-sets) | sing-box、mihomo、Surge |
| [导入](https://rivuletnet.github.io/rivulet/guide/import) | Clash、mihomo、sing-box、Surge 的完整配置，以及节点链接和订阅 |

## 深入了解

- [工作原理](https://rivuletnet.github.io/rivulet/guide/how-it-works)：一条连接经过哪些步骤，各项设置分别影响哪一步。
- [配置参考](https://rivuletnet.github.io/rivulet/reference/config/)：配置文件的组成、每个字段和没有写明时的默认行为。
- [命令行参考](https://rivuletnet.github.io/rivulet/reference/cli)：`rivulet` 的全部命令。
- [Rivulet 的设计](https://rivuletnet.github.io/rivulet/design)：内核为什么这样设计，以及怎样做到。
- [常见问题](https://rivuletnet.github.io/rivulet/guide/faq)

## 贡献与许可

问题和建议请[提交 issue](https://github.com/rivuletnet/rivulet/issues/new/choose)，安全问题请[私下报告](SECURITY.md)。参与开发前请先看[贡献指南](CONTRIBUTING.md)。

代码采用 [GPL-3.0-or-later](LICENSE) 许可，另有一项[附加许可](EXCEPTION)，允许与其中列出的 Windows 组件一起分发。名称和图标的使用见 [BRANDING](BRANDING)，内置数据的来源和许可见 [NOTICE](NOTICE)。
