# 命令行参考

`rivulet run` 启动内核，其余命令大多用来查看和控制正在运行的内核。本页列出全部命令，并说明 `--help` 没有写明的行为和限制。各项功能是什么、怎样使用，见「功能」部分的各页，下文在相应位置给出链接。各命令的选项见 `rivulet <命令> --help`。编写脚本或客户端时，另见[控制接口](control.md)。

使用系统服务时，查询和修改默认都需要权限。Linux 和 macOS 上请在下文的 `rivulet` 前加 `sudo`，Windows 上请使用管理员终端。管理员也可以在[本机设置](device.md#控制接口)的 `control.unix_users` 中授权指定用户，授权后该用户可以完全控制内核。

## 命令一览

| 命令 | 用途 | 例子 |
| --- | --- | --- |
| `rivulet status` | 内核、网络和需要处理的事项 | `rivulet status` |
| `rivulet why` | 目标的去向和依据 | `rivulet why example.com` |
| `rivulet diagnose` | 实际连接一次，找出失败的步骤 | `rivulet diagnose example.com` |
| `rivulet flows` | 查看和断开连接 | `rivulet flows closed --since 30m` |
| `rivulet networks` | 记住的网络和网络结论 | `rivulet networks conclusions` |
| `rivulet insight` | 网站、节点和网络的长期表现 | `rivulet insight problems --since 24h` |
| `rivulet dns` | 经内核解析域名 | `rivulet dns query example.com` |
| `rivulet nodes` | 节点的表现和测速 | `rivulet nodes test` |
| `rivulet groups` | 出口组和手动选择 | `rivulet groups select 代理 东京` |
| `rivulet mode` | 查看或切换路由模式 | `rivulet mode rule` |
| `rivulet capture` | 系统代理和虚拟网卡的开关 | `rivulet capture set tun on` |
| `rivulet standby` | 暂停和恢复代理 | `rivulet standby on` |
| `rivulet config` | 检查、预览、应用和退回配置 | `rivulet config plan` |
| `rivulet overlays` | 临时修改 | `rivulet overlays add --for 10m 修改.json` |
| `rivulet changes` | 撤销 agent 或配对设备的改动 | `rivulet changes undo` |
| `rivulet profiles` | 多份配置 | `rivulet profiles select 工作` |
| `rivulet managed` | 随提供方更新的配置 | `rivulet managed update` |
| `rivulet device` | 本机设置 | `rivulet device show` |
| `rivulet rules` | 规则的命中次数和预演 | `rivulet rules list` |
| `rivulet rule-sets` | 规则集的状态、更新和查询 | `rivulet rule-sets match example.com` |
| `rivulet subscriptions` | 节点订阅 | `rivulet subscriptions update 机场` |
| `rivulet devices` | 配对的设备和权限 | `rivulet devices pair` |
| `rivulet follow` | 跟随另一台设备的配置 | `rivulet follow start 书房 日常` |
| `rivulet share` | 加密分享一份配置 | `rivulet share seal work.jsonc > work.rivulet` |
| `rivulet tailscale` | Tailscale 登录、状态和文件 | `rivulet tailscale status` |
| `rivulet logs` | 内核日志 | `rivulet logs -f --level warn` |
| `rivulet events` | 持续输出事件 | `rivulet events --kind network_changed` |
| `rivulet run` | 在前台启动内核 | `rivulet run -c config.jsonc` |
| `rivulet supervise` | 启动内核，并在异常时重启 | `rivulet supervise -c config.jsonc` |
| `rivulet service` | 安装和管理系统服务 | `sudo rivulet service install` |
| `rivulet cleanup` | 撤销残留的系统网络改动 | `sudo rivulet cleanup` |
| `rivulet update` | 检查和安装新版本 | `rivulet update` |
| `rivulet upgrade` | 用另一个程序替换运行中的内核 | `rivulet upgrade` |
| `rivulet version` | 构建号和交接版本 | `rivulet version` |
| `rivulet paths` | 使用中的文件和目录 | `rivulet paths` |
| `rivulet passwd` | 生成控制接口账号的密码哈希 | `rivulet passwd` |
| `rivulet licenses` | 许可和第三方声明 | `rivulet licenses` |

命令组有 `list` 或 `status` 时可以省略，例如 `rivulet nodes` 等于 `rivulet nodes list`。

## 共同的约定

- **退出状态。** 成功为 0，执行失败为 1，用法错误为 2。结果表明目标不通或下载失败时，命令本身仍算成功：`diagnose`、`nodes test`、`rule-sets update` 和 `managed update` 都返回 0，脚本应检查输出内容。
- **`--json`。** 标准输出只包含一个 JSON 值，`events` 和 `logs -f` 每行一个。失败时标准错误输出 `{"error":{…}}`，格式见[错误](control.md#错误)。
- **凭据。** 密码、密钥和订阅地址显示为 `(redacted)`，加 `--show-secrets` 显示原文。含有 `(redacted)` 的内容不能写回配置。以下命令的输出本身就是凭据，不作遮盖：`config import`、`config convert` 和 `share open` 输出完整的配置，`share seal` 输出口令，加 `--json` 时口令与密文在同一个结果中，`devices pair` 输出配对码。
- **编号。** 供人阅读的输出中，规则从 1 开始编号。`--json` 输出和补丁中的位置从 0 开始。
- **时间。** 输出按本机时区显示，`--json` 中是 Unix 毫秒。`--since` 和 `--until` 接受时长（`30m`、`7d`）或本机时间（`21:00`、`2026-12-23T21:00`）。
- **目标。** 可以写主机、`主机:端口` 或网址，默认端口为 443。带端口的 IPv6 地址需要方括号，例如 `'[2001:db8::1]:8443'`。
- **表格宽度。** 在终端中，过长的名字会截短，`--wide` 显示全部列和完整名字。输出到管道或文件时不截短。
- **署名。** 每次修改都记录操作者。`--actor` 可以指定名字，未指定时记录命令本身，在 Claude Code、Codex 等 agent 中运行时记录 agent 的名字。

## 启动和停止

```sh
rivulet config check        # 只检查配置，不启动
rivulet run                 # 使用配置目录中的 config.jsonc
rivulet run -c path/to.jsonc
```

开启虚拟网卡需要以 root 运行，在 Windows 上需要管理员终端。配置无效、端口被占用或已有内核使用同一目录时，`run` 说明原因并以 1 退出。

`config check` 与启动时的检查相同，但不下载远程内容。提示和警告不影响退出状态，例如某条规则被前面的规则完全覆盖。

| 信号 | 作用 |
| --- | --- |
| `SIGHUP` | 重新读取配置并应用，保留已有连接 |
| `SIGINT`、`SIGTERM` | 恢复系统网络设置后退出，已有连接最多再等 1 秒，可用 `--shutdown-timeout` 调整 |

### 目录

| 用途 | 普通用户（Linux、macOS） | root（Linux / macOS） |
| --- | --- | --- |
| 配置 | `~/.config/rivulet` | `/etc/rivulet` / `/usr/local/etc/rivulet` |
| 状态 | `~/.local/state/rivulet` | `/var/lib/rivulet` / `/usr/local/var/lib/rivulet` |
| 缓存 | `~/.cache/rivulet` | `/var/cache/rivulet` / `/usr/local/var/cache/rivulet` |
| 运行时 | Linux 为 `$XDG_RUNTIME_DIR/rivulet`，macOS 为 `$TMPDIR/rivulet` | `/run/rivulet` / `/var/run/rivulet` |

普通用户的目录遵循 `XDG_CONFIG_HOME` 等变量。Windows 上，普通用户的配置在 `%APPDATA%\Rivulet`，其余在 `%LOCALAPPDATA%\Rivulet`。系统服务和管理员运行的内核使用 `%ProgramData%\Rivulet`。

`--config-dir`、`--state-dir`、`--cache-dir`、`--runtime-dir` 可以改变位置，对应的环境变量是 `RIVULET_CONFIG_DIR`、`RIVULET_STATE_DIR`、`RIVULET_CACHE_DIR` 和 `RIVULET_RUNTIME_DIR`。`rivulet paths` 显示正在运行的内核实际使用的位置。无权连接系统服务时，命令会标明权限不足，并列出系统服务的默认目录。

配置文件含有节点密码，应设为仅本人可读（`chmod 600`）。状态目录由较新版本写入时，旧版本会拒绝启动，此时应更新程序，不要删除其中的文件。

状态目录中的单个文件损坏时，内核将它改名为 `<原名>.unreadable-<时间>` 留在原处，以默认值继续启动，并在日志中写明位置。每个文件最多保留最近两份。

### 设备接管

```sh
rivulet capture set system-proxy on
rivulet capture set tun on
rivulet capture status
```

两个开关的作用和区别见[接管流量](../guide/capture.md)。只有一个可用的 `mixed` 或 `http` 监听时，系统代理自动使用它，有多个时用 `--inbound` 指定。已关闭的本机代理不算可用监听。

切换失败时，两个开关都恢复到操作之前的状态。重复设置同一个值会重新应用，可以用来恢复被其他程序改掉的设置。

### 待机

`rivulet standby on` 停止工作而不退出内核，`rivulet standby off` 恢复，`rivulet standby status` 显示当前是否待机。待机时停止的内容见[待机](../guide/running.md#待机)。

### 清理残留改动

内核正常退出时恢复全部系统网络设置。被强行结束后，剩余的改动在下次启动时恢复，也可以手动执行：

```sh
sudo rivulet cleanup
```

内核仍在运行时，这条命令拒绝执行。启动时指定过 `--state-dir` 的，清理时也要指定。部分改动无法撤销时以 1 退出，可以再次执行。它同时解除[崩溃时断网](../guide/capture.md#崩溃时断网)。

## 系统服务

```sh
sudo rivulet service install                        # 使用系统配置目录中的 config.jsonc
sudo rivulet service install --config /path/to.jsonc
rivulet service status
sudo rivulet service uninstall                      # 保留配置、状态和缓存
sudo rivulet service uninstall --purge              # 同时删除状态和缓存
```

`service install` 在启动或交接完成后等待新内核应答，最长等待 30 秒。更新正在运行的服务时，交接请求另有 65 秒的等待上限。启动失败或等待超时时，按提示查看服务日志。

服务与其他运行方式的区别见[运行方式](../guide/running.md#运行方式)。Windows 上在管理员终端中执行相同的命令，不加 `sudo`。

- **配置位置。** 配置文件所在目录及其各级上级目录必须属于 root，并且其他用户不能写入，否则拒绝安装。
- **程序副本。** 安装时将程序复制到系统目录，之后移动或重新编译原文件不影响服务。
- **卸载。** Linux 上卸载服务会删除服务使用的程序副本。按快速开始手动安装的 `/usr/local/bin/rivulet` 会保留，即使使用 `--purge` 也是如此。不再需要时可运行 `sudo rm /usr/local/bin/rivulet`。
- **再次安装。** 服务参数没有变化时，再次执行 `install` 会[升级](#升级)到新程序，不中断连接。参数有变化或指定 `--restart` 时重启服务。
- **控制权限。** 默认只有 root 能控制服务。`--allow-console-user` 另外允许当前登录桌面的用户，适用于 macOS 和 Windows。固定的用户写在本机设置的 `control.unix_users` 中。
- **与 App 的关系。** macOS 上，App 注册的服务与命令行安装的服务不能同时运行，已有前者时 `install` 会拒绝。
- **状态。** 没有安装服务时，`service status` 以 1 退出，加 `--json` 则返回 0，并在 `reason.code` 中给出 `service.not_installed`。

macOS 的日志在 `/usr/local/var/log/rivulet/rivulet.log`，Linux 用 `journalctl -u rivulet` 查看，Windows 的日志在 `%ProgramData%\Rivulet\log\rivulet.log`。

### 重启策略

服务运行的是 `rivulet supervise`，也可以单独使用，例如放入容器。它在内核 10 秒没有应答时将其结束，恢复系统网络设置，再重新启动。默认从卡死到恢复最多约 30 秒，其间流量直连，也可以改为[断网](../guide/capture.md#崩溃时断网)。

内核连续 5 次在启动后一分钟内失败时，停止重启，网络保持恢复后的状态，`rivulet service status` 显示原因。修正后重新启动服务，或发送重新读取配置的信号：

```sh
sudo launchctl kill SIGHUP system/dev.rivulet.service               # macOS
sudo systemctl kill --kill-whom=main -s HUP rivulet                 # Linux
sc.exe control rivulet paramchange                                  # Windows
```

内核正常运行时，这条信号使其重新读取配置。

## 查看状态

```sh
rivulet status          # 内核、配置、网络、所用节点、流量和需要处理的事项
rivulet status --all    # 另列内存明细和已自动处理的事项
```

没有需要处理的事项时显示 `nothing needs you`。有事项时按重要程度排列，能用命令处理的在下方给出命令。`needs you`、`slower or failing more` 和 `handled` 三个级别对应 App 中的「要你处理」「变慢或失败变多」和「已自动处理」，含义见[提醒](../guide/insight.md#提醒)。

## 修改配置和临时修改

```sh
rivulet config plan                       # 预览配置文件的改动：组件、受影响的连接和推导的设置
rivulet config apply                      # 应用配置文件
rivulet config edit 修改.json --dry-run   # 按补丁修改配置文件，先预览
rivulet config edit 修改.json
rivulet overlays add --for 10m 修改.json  # 临时修改，10 分钟后自动撤销
rivulet overlays list
rivulet overlays rm 2                     # 提前撤销
rivulet config facts                      # 当前每项设置的有效值和来源
```

`config edit` 保留文件中的注释和格式。配置文件在内核读取之后又被手动改过时，命令拒绝写入，需要先执行 `rivulet config apply`。

预览、临时修改和历史的用法见[修改和撤回](../guide/changes.md)。

`overlays add` 会先检查同一份补丁能否写入当前配置文件。可以写入时，按提示运行 `rivulet config edit 修改.json --replace-overlay 1`，将 `1` 换成临时修改的编号。写入和结束临时修改在同一版本中完成。写入失败时，临时修改仍按原定时间生效。

如果规则由提供方维护，可以继续临时使用。确定要自行维护规则时，先运行 `rivulet managed takeover` 并确认，再保存补丁。此后规则不再随提供方更新，订阅中的节点仍会更新。

### 补丁

补丁是一组按顺序执行的操作，任何一步失败时全部不执行：

```json
[
  {"op": "upsert", "section": "nodes", "name": "东京",
   "value": {"name": "东京", "type": "socks", "server": "tokyo.example.org:1080"}},
  {"op": "insert_rule", "section": "rules", "before": 0,
   "value": {"name": "临时", "domain_suffix": "example.com", "to": "东京"}},
  {"op": "remove_rule", "section": "rules", "rule": "旧规则"}
]
```

| 操作 | 字段 | 作用 |
| --- | --- | --- |
| `upsert` | `section`、`name`、`value` | 替换或追加一个组件 |
| `remove` | `section`、`name` | 删除组件 |
| `rename` | `section`、`name`、`to` | 改名，并更新配置中对它的引用 |
| `insert_rule` | `section`、`before` 或 `after`、`value` | 插入规则，未写位置时加在最后 |
| `replace_rule` | `section`、`rule`、`value` | 替换规则 |
| `remove_rule` | `section`、`rule` | 删除规则 |
| `set_rule_block` | `section`、`first`、`last`、`above`、`below` | 修改一段规则上方和下方的注释，不能用于临时修改 |
| `set` | `section`、`value` | 替换一个顶层段 |
| `remove_section` | `section` | 删除一个顶层段 |
| `set_managed`、`remove_managed` | `value` | 设置或去掉[提供方地址](config/managed.md) |

组件操作的 `section` 是 `nodes`、`groups`、`subscriptions`、`endpoints`、`rule_sets` 或 `dns.servers`，规则操作的是 `rules` 或 `dns.rules`。规则用从 0 开始的位置或唯一的 `name` 指定。`insert_rule` 和 `replace_rule` 可以用 `comment` 写注释。补丁也可以用 `--inline` 直接给出，或用 `-` 从标准输入读取。

### 热重载

应用失败时，原配置继续运行，命令以 1 退出，过程见[修改怎样生效](../guide/changes.md#修改怎样生效)。

被替换的节点仍为已有连接服务，直到这些连接结束。`--policy` 决定受影响的连接如何处理，受影响的连接包括使用被替换组件的，以及按新规则去向改变的：

| 取值 | 作用 |
| --- | --- |
| `preserve` | 保留，默认值 |
| `disconnect` | 立即断开 |
| `drain` | 等待它们自然结束 |

以下修改有例外：

- 修改 Tailscale 或 WireGuard 端点的身份、地址等设置时，端点重新启动，经过它的连接断开。具体字段见各端点的说明。
- 本机设置中写明 `tun.interface_name` 时，修改虚拟网卡的地址或 MTU 需要重启内核，热重载会拒绝。

### 历史和退回

```sh
rivulet config history
rivulet config show 42       # 第 42 版的内容
rivulet config rollback 42
```

每份配置保留最近 20 个版本，退回的范围和限制见[历史和退回](../guide/changes.md#历史和退回)。退回到使用另一份配置时的版本，会切换到那一份。

`rivulet changes undo` 撤销 agent 或配对设备在一小时内的一次改动，见[撤销 agent 和其他设备的改动](../guide/changes.md#撤销-agent-和其他设备的改动)。对方改过配置文件，而文件之后又被修改时，命令拒绝执行，不会覆盖新的内容。

### 多份配置

```sh
rivulet profiles add https://provider.example.org/profile --select
rivulet profiles add 试用                  # 复制当前配置
rivulet profiles add 工作 --file work.jsonc
rivulet profiles select 工作
```

从地址新建时，内容含有规则的，整份配置随该地址更新；只有节点的，加为一个订阅。下载失败时不会新建配置。同一地址只保留一份，再次添加会更新原来的配置。切换配置时本机设置不变，临时修改清除。

`--config` 指定的启动文件未命名时叫「默认」，其余保存在同目录的 `profiles/<名字>.jsonc`。

- 相对路径都以启动文件所在目录为基准，复制配置后引用的文件仍然有效。
- 选中的文件不存在，或者选择的记录无法读取时，内核改用启动文件，并在日志中说明原因。文件存在但内容无效时，内核报错并停止启动。
- 未使用的配置也按各自的间隔更新，失败不影响正在使用的配置。
- 当前配置中的 Tailscale、WireGuard 端点和测速设置会带入从地址新建的配置。提供方的内容与端点重名时报错，需要先为端点改名。
- 名字最长 100 字节，不能以点开头，不能包含路径分隔符和冒号。

### 没在使用的配置

`config show`、`config edit`、`config history`、`config rollback`、`managed` 和 `subscriptions` 都接受 `--profile <名称>`，用来查看和修改没有使用的配置，不影响当前连接。内核运行时，这些配置的订阅仍会自动更新。

### 托管配置

整份随提供方更新的配置用 `rivulet managed` 管理：

```sh
rivulet managed update
rivulet managed takeover     # 规则改由自己维护，节点继续更新
rivulet managed hand-back    # 放弃自己的改动，重新跟随提供方
```

后两条命令执行前要求确认，脚本中加 `--yes`。两者都可以用 `config rollback` 退回。更新失败时继续使用上一版。写法见[托管配置](config/managed.md)。

### 导入其他格式的配置

```sh
rivulet config import source.yaml > config.jsonc
rivulet config import source.yaml --write config.jsonc
rivulet config convert 旧配置.jsonc --output 新配置.jsonc
```

`import` 转换其他软件的配置，支持范围见[导入](../guide/import.md)。`convert` 转换 Rivulet 早期版本的配置，内核启动时也会自动转换。`--write` 写入已有的配置文件，并保留其他段的注释。两条命令都将转换报告写到标准错误，输出中含有原文的凭据。

### 本机设置

`rivulet device show` 显示[本机设置](device.md)和当前版本号，`rivulet device set 修改.jsonc --base 42` 替换文件中写出的顶层项，值为 `null` 时清除该项。此后本机设置有过改动时拒绝执行，需要重新查看。

临时关闭本机代理或网页面板时，保留 `device show` 中对应的 `proxy` 或 `control` 整项，将 `proxy.enabled` 或 `control.http.enabled` 设为 `false` 后用 `device set` 写入。再次开启时将该字段改为 `true`。

## 节点和测速

```sh
rivulet nodes list                 # 各节点最近的表现
rivulet nodes test                 # 测试所有组的成员
rivulet nodes test 东京 --url http://192.0.2.1/ --timeout 2s
rivulet groups list                # 列出各组、当前选择和成员数
rivulet groups list 代理           # 列出这一组的成员、当前选择和最近测得的延迟
rivulet groups select 代理 '日本 01'
```

`LATENCY` 是在已建立的连接上完成一次请求的时间，约为经节点到测试地址的一个往返。`NEW CONNECTION` 包括建立连接的时间。含义和默认测试地址见[测速](config/latency-test.md)。指定其他 `--url` 时，结果只用于本次显示，不影响自动组。

名称含空格时，请连同引号一起复制。`IN USE` 标明该成员当前承载的协议，未测速时延迟显示为 `-`。手动切换节点默认断开该组原节点上的连接，可以用 `--policy preserve` 保留。自动组不接受手动选择。

`rivulet mode` 显示当前模式和可选的模式。模式只影响带有 `mode` 条件的规则，默认为 `rule`。配置中没有相应规则时，切换模式不改变去向，写法见[模式](config/rules/index.md#模式)。

## 排查

从现象找到原因的顺序见[查看连接和排查](../guide/connections.md)。常用的命令如下：

| 问题 | 命令 |
| --- | --- |
| 某个网站现在走哪里，为什么 | `rivulet why -v example.com` |
| 连不上，断在哪一步 | `rivulet diagnose example.com` |
| 域名解析成什么，由谁回答 | `rivulet dns query example.com` |
| 刚才失败的连接 | `rivulet flows closed --since 10m` |
| 哪些连接被拒绝 | `rivulet flows rejected` |
| 昨晚为什么慢 | `rivulet insight problems --since 24h` |
| 换一套规则会影响哪些连接 | `rivulet rules preview new.jsonc` |

### 去向和诊断

`why` 只做推演，不发起连接。加 `-v` 逐条列出规则的判断，加 `--resolve` 允许解析域名，否则需要 IP 才能判断的规则会注明结果未定。推演不知道连接来自哪个应用，按应用匹配的规则可能与实际不同。解释一条真实连接用 `rivulet why --flow <编号>`，已结束的连接用 `rivulet flows show <编号>`。

### 诊断目标

`diagnose` 依次检查接管状态、DNS、规则和出口，再实际连接一次目标，并列出近十分钟的相关事件。443 端口还会检查 TLS 证书。UDP 目标只检查出口能否传输 UDP，不判断对方是否应答。

### 连接

`flows closed` 和 `flows rejected` 默认显示内存中最近的 500 条连接，内核自身的连接另计。`flows closed --since` 可以查看最近一小时，包括重启之前的。`flows close` 可以按编号断开，也可以使用与 `flows list` 相同的筛选条件，例如 `rivulet flows close --site example.com`。

常用的筛选条件有 `--site`、`--via`、`--app` 和 `--network`。加 `--timing` 显示各阶段耗时，加 `--transfer` 显示速度和停顿。

| `--timing` 的列 | 含义 |
| --- | --- |
| `CONNECT` | 连接节点的时间，直连时为连接目标的时间。复用已有连接时显示 `reused` |
| `TO NODE` | 到节点的一个往返 |
| `NODE REACHING SITE` | 节点连接目标的时间，前面有 `~` 时为估算值 |
| `FIRST BYTE` | 从接到连接到收到目标第一段数据的时间 |
| `FAILED IN` | 失败的阶段 |

有些节点协议不报告目标连接失败，这类连接可能显示为正常结束。应用自己断开的连接不算失败。

### 连接的主域名

连接和统计按主域名归组，例如 `www.example.com` 和 `img.example.com` 都属于 `example.com`。用域名筛选时，`--site` 需要填写主域名。填写子域名时，命令会报错并给出应填写的名字。`why` 和 `flows --site` 也接受 IPv4 或 IPv6 地址，按连接的原始目标地址精确匹配，不区分端口，也不按域名解析出的地址匹配。

### 连接所属的应用

iOS 不提供这项信息。其他平台在连接开始后才识别应用，识别完成前结束的连接可能显示为 `unknown`。macOS 上，应用的辅助进程归入主应用。规则中按应用匹配的写法见[按应用分流](config/rules/conditions.md#程序和应用)。

### 当前网络

```sh
rivulet networks list
rivulet networks rename current 家里
rivulet networks conclusions             # 对各网络和节点的结论
rivulet networks clear current           # 清除结论，重新尝试原来的走法
```

内核按路由器识别网络，不需要定位权限。标识只在本机有效，同一个网络的 Wi-Fi 和有线视为两个网络，所有蜂窝网络视为一个。没有命名的网络 90 天未连接后删除。结论的含义见[网络异常时的自动调整](../guide/runtime-adaptation.md)。

macOS 和安卓需要在 App 中授予定位权限，才能取得 Wi-Fi 名称。规则使用 `wifi_ssid` 时需要这项权限。

### 网络洞察

```sh
rivulet insight status                       # 最近 24 小时的概况
rivulet insight problems                     # 变慢或失败的记录，默认 35 天
rivulet insight sites example.com --since 7d # 一个网站经各出口的表现
rivulet insight review                       # 最近 15 分钟失败的连接和同期对照
rivulet insight timeline                     # 最近一小时的网络、配置和节点变化
rivulet insight traffic --since 24h          # 每小时的流量
```

统计的方法、判断的标准和保留的时间见[洞察](../guide/insight.md)。

`rivulet insight incidents` 列出最近七天内核自身的连接绕回虚拟网卡的记录。其他动作见 `rivulet insight --help`。

#### 按时间段看网站和出口

- 样本不足时只显示连接数，不给出快慢。
- 网站按主域名统计，专供页面加载图片或视频的域名计入所属网站。
- 时段按整点统计，8 天以前的按整日统计，最长 35 天。

### 站点图标

App 显示的网站图标由内核下载。内核只向最近 15 分钟内成功访问过的网站请求图标，不使用第三方图标服务。请求与应用访问该网站时走同一出口。

### 诊断报告

```sh
rivulet insight report --since 24h
rivulet insight report --keep domains --drop apps -o -
```

报告默认包括最近一小时，写入当前目录。地址、域名和网络名替换为代号，节点名和应用名保留。`--keep` 和 `--drop` 可以调整 `addresses`、`domains`、`networks`、`nodes`、`services` 和 `apps`。凭据、订阅地址和文件路径在任何选择下都不写入。节点名中如有个人信息，应加上 `--drop nodes`。

## 规则集和订阅

### 规则集

`rivulet rule-sets update` 立即更新，下载失败时继续使用上次的内容，失败原因显示在 `LAST CHECK` 列，命令仍返回 0。本地文件无法读取或名字不存在时返回 1。

`rivulet rule-sets match example.com` 列出哪些规则集包含该域名或地址。条目另有端口等条件时会注明，此时不一定命中。写法见[规则集](config/rule-sets.md)。

### 规则的命中次数

`rivulet rules list` 显示规则的注释、命中次数和最近一次命中。一条 TCP 连接计一次，一个 UDP 会话中的每个新目标计一次。移动规则、改名或重启后继续累计，修改条件或去向后从 0 开始。

### 节点订阅

`rivulet subscriptions list` 显示节点数、更新时间、失败原因和跳过的节点。更新失败时继续使用上次的节点。写法见[订阅](config/subscriptions.md)。

## 配对和分享

### 配对的设备

```sh
rivulet devices pair                  # 显示二维码和配对码
rivulet devices join '<配对码>'       # 在另一台电脑上执行
rivulet devices allow 手机            # 允许手机查看本机
rivulet devices allow-manage 书房     # 允许书房的电脑查看和管理本机
rivulet devices disallow 手机
rivulet devices rm 手机               # 移除
```

配对码默认 5 分钟内有效，`--for` 可以延长到 10 分钟。电脑在 TCP 27843 端口等待连接，端口被占用时改用其他端口，系统防火墙需要放行。

对方用 `devices join --follow` 或在 App 中选择跟随来配对时，本机同时打开「允许跟随」，对方可以取得包括节点密码在内的完整配置。其他权限默认关闭。`allow`、`allow-manage` 和 `allow-follow` 的区别见[三种权限](../guide/devices.md#三种权限)。`devices profiles <设备>` 列出对方可以跟随的配置，`devices rename` 只改变本机显示的名字。

### 管理另一台设备

```sh
rivulet --device 书房 status
rivulet --device 书房 flows list
rivulet --device 书房 groups select 代理 东京
rivulet --device 书房 overlays add --for 1h 修改.json
rivulet --device 书房 changes undo
```

`--device` 可用于查看类的命令、`events` 和 `logs -f`，不能用于测速和诊断，也不能与 `--show-secrets` 同时使用。

修改类的命令在对方确认之后才返回，30 秒内没有确认时对方自动退回，不能退回的情况见[自动退回](../guide/devices.md#自动退回)。可以修改的内容和限制见[管理另一台电脑](../guide/devices.md#管理另一台电脑)。

### 跟随另一台设备的配置

```sh
rivulet devices join '<配对码>' --follow
rivulet follow start 书房 日常 --select
rivulet follow status
rivulet follow stop               # 停止跟随，保留内容
```

传递的内容和更新的时机见[跟随配置](../guide/devices.md#跟随配置)，在本机加入自己的节点的写法见[跟随另一台设备](config/managed.md#跟随另一台设备)。`follow update` 立即检查一次。提供配置的一方必须是显示配对码的电脑，需要互相跟随时，两边各显示一次配对码。

### 分享配置

`share seal` 用随机口令加密一份配置，口令写到标准错误，密文写到标准输出，两者应通过不同途径发送。`share open` 询问口令并输出配置。两条命令都不需要内核运行。单份配置最大 8 MiB。

`share nearby` 供 App 在局域网中直接收发配置，协议见[附近的设备](control.md#附近的设备)。

## Tailscale

```sh
rivulet tailscale login                     # 显示登录链接，并等待登录完成
rivulet tailscale status                    # 登录状态、地址、对端和连接方式
rivulet tailscale ping nas
rivulet tailscale exit-node home-router     # 临时选择出口节点
rivulet tailscale exit-node --none          # 不使用出口节点
rivulet tailscale exit-node --clear         # 恢复本机设置中的选择
```

有多个端点时需要写出端点名。命令选择的出口节点优先于本机设置，重启后仍然有效。端点的写法见 [Tailscale](config/endpoints/tailscale.md)。

### 收发文件

```sh
rivulet tailscale file cp --targets
rivulet tailscale file cp a.jpg b.pdf phone:
rivulet tailscale file get --wait ~/Downloads
```

设备名后面需要冒号。默认只能在同一账号的设备之间发送。中断后重新发送时会接着传输，未完成的部分保留一小时。

收到的文件先放在收件箱，由 `file get` 取出，配置了 `taildrop_directory` 时直接写入该目录。目标目录有同名文件时，默认跳过并以 1 退出，文件仍留在收件箱，可以用 `--conflict=rename` 或 `--conflict=overwrite` 处理。

如果取出后无法保存到指定文件名，`file get` 会保留临时文件并打印路径。没收到内核回执时，临时文件可能不完整，请先检查收件箱。

## 更新和升级

### 检查软件更新

```sh
rivulet update                       # 检查
rivulet update --download            # 下载并核对
sudo rivulet update --install        # 安装，仅限 Linux
sudo rivulet update --automatic off  # 关闭自动检查
```

内核默认约每天检查一次。`rivulet update --automatic off` 关闭自动检查，`on` 重新打开，需要内核正在运行。

没有内置更新来源的版本不会检查更新，命令会提示如何从下载的安装包升级。`--json` 输出中 `phase` 的值为 `no_source`。自动检查和各平台的安装方法见[软件更新](../guide/running.md#软件更新)。macOS 和 Windows 在 App 中安装。

新旧版本不能交接时，`--install` 只替换文件，旧内核继续运行。加上 `--restart` 允许重启，已有连接会断开。

### 升级

```sh
rivulet upgrade                                  # 使用原路径上的新程序
rivulet upgrade --binary /path/to/rivulet
rivulet upgrade --drain-timeout 60
```

新内核处理新连接，旧内核继续处理已有连接，直到全部结束或达到 `--drain-timeout`，默认 600 秒。过程和仍会断开的连接见[更新时的连接](../guide/running.md#更新时的连接)。

两个版本能否交接由交接版本决定。`rivulet version` 显示程序的交接版本，`rivulet status --json` 中的 `handover_version` 是运行中内核的版本。两者不同时命令报错，旧内核继续运行，可以用 `sudo rivulet service install --restart` 重启到新版本。

新内核在 60 秒内没有准备完成、配置无效，或修改了虚拟网卡的名字、地址、MTU 时，升级取消，旧内核继续运行。`--binary` 指定的文件必须属于 root 或运行内核的用户，其他用户不能修改该文件及其所在目录。Windows 上只有已安装的系统服务支持升级。在终端中直接运行的内核升级后转入后台。

## 日志和事件

```sh
rivulet logs -n 200 --level warn
rivulet logs -f
rivulet logs level debug          # 开始保留 debug 日志，重启后恢复
rivulet events --kind network_changed,group_switched
```

内核在内存中保留最近 1000 条日志，默认级别为 `info`。日志不含凭据，但可能包含访问过的目标。`events` 默认不输出每秒的流量和日志，需要时用 `--kind traffic_total` 或 `--kind log` 指定。

最近一小时的连接记录和事件保存在状态目录，按小时的流量保留 35 天，均不上传。
