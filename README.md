# Rivulet

[English](README.en.md)

[下载](#下载) · [使用手册](https://rivuletnet.github.io/rivulet/) · [Rivulet 的设计](docs/design.md) · [配置示例](docs/examples/index.md)

Rivulet 是用 Rust 编写的代理内核，有 macOS、Windows、iOS 和 Android 客户端，也可以只用命令行或网页面板。

它按规则转发流量，同时记下每条连接走了哪条规则、哪个节点、时间花在哪一步。网速变慢或者连不上时，可以查出问题在网站、节点、DNS 还是本地网络。

<p align="center">
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/public/shots/mac-home-dark.webp"><img src="docs/public/shots/mac-home-light.webp" width="820" alt="macOS 客户端的首页"></picture>
</p>

当前为预发布版，配置格式在正式版发布前可能有变动，以发布说明为准。

## 内核

### 网络洞察

同一个网站，昨天 200 毫秒打开，今天要两秒，应用只会一直转圈。Rivulet 记录每条连接各个阶段的用时，再和同一网络下这个网站、这个节点平时的速度比较，找出慢在哪一段。几十条连接因为同一个原因失败，只报告一个问题。

数据来自平时上网产生的连接，保存在本机，不上传。[设计说明](docs/design.md#洞察)

<p align="center">
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/public/shots/mac-insight-dark.webp"><img src="docs/public/shots/mac-insight-light.webp" width="820" alt="macOS 客户端的洞察页"></picture>
</p>

### 配置热重载

修改配置不需要重启内核。换掉一个节点，其他节点上的连接、DNS 缓存和 Tailscale 登录状态都不受影响。新配置要全部检查通过才会生效，有错误时继续用原来的。

应用之前可以先看结果：`rivulet config plan` 列出会改变的设置和受影响的连接，`rivulet rules preview` 用最近的真实连接试算新规则。[设计说明](docs/design.md#配置热重载)

### 撤回改动

没有把握的修改可以设为临时的，到期自动撤销。已经写进配置文件的也能退回，每份配置最多保留 20 个版本，注释会一起恢复。[设计说明](docs/design.md#撤回改动)

```sh
rivulet overlays add --for 10m patch.json   # 10 分钟后自动撤销
rivulet config rollback 42                  # 退回到第 42 版
```

### 不中断的更新

在 macOS、Linux 和以系统服务运行的 Windows 上，更新内核不会断网。新进程接过端口和虚拟网卡，旧进程处理完手上的连接再退出，默认最多等十分钟。经 Tailscale 端点的连接目前还做不到，更新时会断开。[设计说明](docs/design.md#不中断的更新) · [会断开的情况](docs/guide/running.md#更新时的连接)

### 网络异常时的自动调整

有的网络 IPv6 不通，有的拦截 QUIC，有的会丢弃较大的数据包。Rivulet 遇到这些情况会换一种方式连接，过一段时间再试原来的方式，恢复了就改回去，其中数据包大小的调整不支持 Windows 和 iOS。酒店和机场那种需要先登录的网络也能识别。

内核对当前网络下过什么结论，可以用 `rivulet networks conclusions` 查看，也可以清除。[详细说明](docs/guide/runtime-adaptation.md)

### 规则与 DNS

规则可以按域名、地址、端口、传输协议、应用协议、应用、所在网络和来源设备分流，条件之间可以用与、或、非组合。命中的连接可以交给节点、组、Tailscale 或 WireGuard，也可以直连或拦截，TCP、UDP 和 ping 可以分别处理。sing-box、mihomo 和 Surge 的规则集可以直接使用，[支持的格式](docs/reference/config/rule-sets.md)见手册。不清楚一个网站为什么走某个节点时，用 `rivulet why` 查看：

```console
$ rivulet why -v www.example.com
www.example.com:443 over tcp in mode rule (generation 1)
  rule 1: missed (domain_suffix)
=> outbound 东京 (final)
```

经代理的域名默认交给节点解析，直连的域名由当前网络的 DNS 解析。规则要求先解析（`resolve`）的域名会先在本地查询。[规则](docs/reference/config/rules/index.md) · [DNS](docs/reference/config/dns/index.md)

### 代理与组网

手机同一时间只能开一个 VPN，开了代理就用不了 Tailscale。Rivulet 内置 Tailscale 和 WireGuard，与代理共用一个虚拟网卡，可以同时使用。访问 Tailscale 里的设备不需要另写规则。[设计说明](docs/design.md#代理与组网)

### 配置推导

一份能用的配置只需要节点和规则：

```jsonc
{
  "nodes": [{ "name": "东京", "type": "socks", "server": "tokyo.example.org:1080" }],
  "rules": [{ "domain_suffix": "example.org", "to": "direct" }],
  "final": "东京"
}
```

节点的域名由谁解析、局域网是否直连、虚拟网卡用什么地址，不写就由内核决定，写了就按写的执行。`rivulet config facts` 列出每一项实际的值和来源。[编写配置](docs/reference/config/index.md#默认行为)

### 协议

| 类别 | 支持 |
| --- | --- |
| 代理 | Naive、VLESS（REALITY、Vision、Encryption）、VMess、Trojan、Hysteria2、TUIC、Snell v4 到 v6、AnyTLS、Shadowsocks、TrustTunnel、MASQUE、SOCKS、HTTP |
| 组网 | Tailscale、WireGuard |
| 导入 | Clash、mihomo、sing-box、Surge 的完整配置，以及节点链接和订阅 |

各协议的参数见[节点](docs/reference/config/nodes/index.md)，导入范围见[从其他软件导入](docs/guide/import.md)。

## 客户端

四个客户端用的是同一个内核，配置可以通用，界面用各系统的原生控件编写。

<p align="center">
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/public/shots/iphone-home-dark.webp"><img src="docs/public/shots/iphone-home-light.webp" width="31%" alt="iOS 客户端的首页"></picture>
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/public/shots/iphone-insight-dark.webp"><img src="docs/public/shots/iphone-insight-light.webp" width="31%" alt="iOS 客户端的洞察页"></picture>
  <picture><source media="(prefers-color-scheme: dark)" srcset="docs/public/shots/iphone-rules-dark.webp"><img src="docs/public/shots/iphone-rules-light.webp" width="31%" alt="iOS 客户端的规则页"></picture>
</p>

- **配置跟随**：在一台电脑上维护配置，手机和其他电脑跟随它，修改后自动更新。每台设备各自运行，流量不经过那台电脑。[说明](docs/design.md#多台设备)
- **配置分享**：加密后发给别人，或者直接传给附近的设备。[说明](docs/guide/devices.md#分享给别人)
- **Agent 接入**：Claude Code、Codex 等 agent 在电脑上用 `rivulet` 命令排查网络和修改配置，不需要安装插件，也能查看已允许接入的手机。它们改了配置，macOS 和 Windows 客户端会提醒，一小时内通常可以撤销。[说明](docs/design.md#控制接口与-agent)

Rivulet 不提供节点，需要自备服务器或订阅。

## 下载

安装包见[发布页](https://github.com/rivuletnet/rivulet/releases)。

| 系统 | 文件名结尾 | 要求 |
| --- | --- | --- |
| macOS | `macos-arm64.dmg` | macOS 27，Apple 芯片 |
| Windows | `windows-x86_64-setup.exe` | 64 位 Windows 11 |
| Android | `android-arm64.apk` | Android 12 或更高版本，64 位 ARM |
| Linux | `linux-x86_64.tar.gz`、`linux-arm64.tar.gz` | glibc 2.28 或更高版本 |

iOS 客户端需要 iOS 27，目前只能[从源码构建](docs/start/build.md)。macOS 和 Windows 的安装包没有开发者签名，首次打开时可能需要[手动放行](docs/start/install.md#首次打开被系统拦下)。发布页的 `SHA256SUMS` 用于核对下载的文件。

Linux 和服务器上的用法见[命令行](docs/start/cli.md)。

## 文档

[使用手册](docs/index.md) · [Rivulet 的设计](docs/design.md) · [配置示例](docs/examples/index.md) · [命令行参考](docs/reference/cli.md) · [常见问题](docs/guide/faq.md)

## 反馈与贡献

问题和建议请[提交 issue](https://github.com/rivuletnet/rivulet/issues/new/choose)，安全问题请[私下报告](SECURITY.md)。参与开发前请先看[贡献指南](CONTRIBUTING.md)。

## 许可证

代码采用 [GPL-3.0-or-later](LICENSE) 许可，另有一项[附加许可](EXCEPTION)，允许与其中列出的 Windows 组件一起分发。名称和图标的使用见 [BRANDING](BRANDING)，内置数据的来源和许可见 [NOTICE](NOTICE)。
