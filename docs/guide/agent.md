# 交给 agent

Claude Code、Codex 等能够运行终端命令的 agent 可以直接使用 `rivulet` 命令，查找网络问题、修改配置并确认结果。它们与使用者使用同一套命令行，不需要安装插件或 MCP 服务。

## 开始使用

需要满足两个条件：

- **能够运行命令。** macOS 和 Windows 的 App 自带命令行，在「设置」中打开「命令行」后即可使用。Linux 见[命令行](../start/cli.md)。
- **有权控制内核。** 能够在终端中运行 `rivulet status` 就说明已经具备。macOS 上由 App 安装的系统服务允许当前登录的用户控制。用命令行安装的服务默认只允许 root，授权方法见[控制接口](../reference/device.md#控制接口)。

此后直接描述问题或目标即可，例如「查一下为什么 example.com 打不开」「让公司的域名走 WireGuard」。agent 从 `rivulet --help` 和各命令的帮助中了解用法，每个命令都写明它解决什么问题，并附有例子。命令失败时会给出原因。

## 能做什么

命令行提供的功能都可以使用，常见的工作有：

| 工作 | 使用的命令 |
| --- | --- |
| 查明网站打不开或变慢的原因 | `status`、`why`、`diagnose`、`flows`、`insight` |
| 增加或修改规则，加入节点、订阅和组 | `config edit`、`overlays` |
| 修改之前检查影响 | `config plan`、`rules preview` |
| 改错后恢复 | `changes undo`、`config rollback` |
| 查看手机上的问题 | 命令前加 `--device` |

修改配置立即生效，不需要重启，也不会中断无关的连接。agent 因此可以在修改之后立刻检查结果，不对再改。没有把握的修改可以要求它先作为[临时修改](changes.md#临时修改)使用，到期自动撤销。

内核保存着最近一小时的连接，以及 35 天内的问题汇总，因此可以在事后询问，例如「昨晚九点为什么很卡」，不需要让问题重新出现。

## 哪些内容会被 agent 看到

查询命令输出中的密码、密钥和订阅地址显示为 `(redacted)`，不会进入对话。以下内容需要注意：

- 加上 `--show-secrets` 会显示原文。`config import`、`config convert` 和 `share open` 输出的是完整的配置，`share seal` 会输出口令，`devices pair` 会输出配对码，同样含有原文。
- 配置文件本身没有加密。agent 能够直接读取该文件时，也就能看到其中的密码。
- 访问过的网站、应用名和节点名不作遮盖，会随命令的输出发送给 agent 使用的模型服务。

## 查看和撤销修改

agent 的修改不需要逐次批准，生效之后可以整体撤销。macOS 和 Windows 的 App 会提醒是哪个 agent 作出的修改，以及改了什么。一小时内可以在 App 中撤销，或者运行：

```sh
rivulet changes list
rivulet changes undo
```

超过一小时，或者配置文件之后又有其他修改时，在[历史](changes.md#历史和退回)中退回到之前的版本。历史中记录了每个版本由谁修改。

`rivulet` 命令通过环境变量识别 Claude Code、Codex 和 Gemini CLI，其他 agent 可以将 `AI_AGENT` 设为自己的名字。没有识别出来的 agent，其修改按普通命令记录，不会提醒，也不在 `rivulet changes list` 中，但仍可以在历史中退回。

## 手机上的问题

agent 不能在手机上运行，但可以从电脑上查看手机。先将手机与电脑[配对](devices.md#配对)，在手机上打开「允许接入」，并保持 VPN 启动：

```sh
rivulet --device 手机 flows closed --since 10m
rivulet --device 手机 insight problems --since 24h
```

手机只能查看，不能从电脑上修改。手机[跟随](devices.md#跟随配置)这台电脑的配置时，agent 在电脑上修改来源，手机随后自动更新，之后可以再从手机的连接记录中确认。没有使用跟随时，由使用者按 agent 给出的结论在手机上修改。

## 权限

能够在本机运行命令的 agent 与使用者本人权限相同，Rivulet 不对它另设限制。需要限制时，应使用 agent 自身的命令许可设置，例如只允许运行查看类的命令。

agent 的名字由它的运行环境提供，只用于显示和记录，不能作为安全依据。
