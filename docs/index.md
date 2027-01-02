---
title: Rivulet 使用手册
---

# 开始使用

Rivulet 按规则决定每条连接直连、经过代理还是被拦截。它不提供节点，使用前需要准备订阅地址或自己的服务器。

## 安装

从[发布页](https://github.com/rivuletnet/rivulet/releases/latest)下载对应的文件。

| 系统 | 要求 | 安装方法 |
| --- | --- | --- |
| macOS | macOS 27，Apple 芯片 | 打开 `.dmg`，将 Rivulet 拖到「应用程序」 |
| [Windows 10 / 11](start/install.md#windows-10-和-windows-11) | Windows 10 21H2（内部版本 19044）及以上，x64 | 运行安装包，按提示确认管理员权限 |
| Android | Android 12 以上，64 位 ARM | 打开 `.apk`，按系统提示允许安装 |
| iPhone、iPad | iOS 27 | 目前只能[从源码构建](start/build.md) |
| Linux、服务器 | glibc 2.28 以上 | 见[命令行](start/cli.md) |

macOS 和 Windows 首次打开时可能被系统拦下，需要[手动放行](start/install.md#首次打开被系统拦下)。

客户端和网页面板默认跟随系统语言，支持简体中文、英语和俄语。手动选择的语言只保存在本机，不随配置同步。命令行始终使用英文。

## 添加订阅

打开 Rivulet，在引导中选择导入配置，粘贴订阅地址。地址的内容带有规则时直接使用，只有节点时，流量经「节点选择」组，默认使用延迟最低的节点。

- 用过 Clash、sing-box 或 Surge 时，可以[导入原来的配置](guide/import.md)。
- 使用自己的服务器时，见[节点](reference/config/nodes/index.md)。

## 连接网络

按引导选择接管方式。需要让所有应用都经过 Rivulet 时选 TUN，只需要浏览器时选系统代理。手机固定使用系统 VPN，第一次打开时系统会询问是否允许添加。各种方式的区别见[接管流量](guide/capture.md)。

## 确认可用

在浏览器中打开一个网站。首页开始显示流量，说明已经接管。网站打不开时，按[查看连接和排查](guide/connections.md#某个网站打不开时)中的顺序查找原因。

到这里已经可以日常使用。需要进一步设置时，建议按以下顺序阅读：

1. [工作原理](guide/how-it-works.md)：一条连接经过哪些步骤，各项设置分别影响哪一步。
2. [配置](reference/config/index.md)：配置文件由哪些部分组成，没有写明的内容怎样处理。
3. [规则](reference/config/rules/index.md)：使某个网站或应用换一种走法。
4. [修改和撤回](guide/changes.md)：修改怎样生效，改错之后怎样恢复。
5. [洞察](guide/insight.md)：网络变慢或失败时，怎样判断原因。

在几台设备上使用时，见[多台设备](guide/devices.md)。让 Claude Code、Codex 等 agent 协助配置和排查时，见[交给 agent](guide/agent.md)。其他问题见[常见问题](guide/faq.md)。
