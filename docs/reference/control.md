# 控制接口

命令行、App 和网页面板都通过控制接口与内核通信，脚本和其他客户端也可以使用。接口采用 JSON-RPC 2.0。全部方法、参数、返回值和所需级别见源码中的 `crates/control/schema/control.json`，方法列在 `x-methods` 中。本页说明结构定义没有表达的行为。

简单的脚本可以直接使用 `rivulet <命令> --json`，输出就是对应方法的 `result`。

## 连接

### 本机

| 平台 | 地址 |
| --- | --- |
| Linux、macOS | 运行时目录中的 `control.sock` |
| Windows，系统服务或管理员 | `\\.\pipe\rivulet` |
| Windows，普通用户 | `\\.\pipe\rivulet-<用户 SID>` |

`rivulet paths` 显示实际的位置，目录规则见[目录](cli.md#目录)。每条消息占一行，以换行符结尾，例如：

```json
{"jsonrpc":"2.0","id":1,"method":"daemon.info","params":{}}
```

能够连接的是运行内核的用户、root 或管理员，以及 `control.unix_users` 列出的用户，操作级别均为最高。Windows 客户端应在连接后核对管道的所有者，避免连到其他程序创建的同名管道。

### HTTP

HTTP 端口默认关闭，在本机设置的 [`control`](device.md#控制接口) 中开启并设置账号。

| 路径 | 方法 | 作用 |
| --- | --- | --- |
| `/api/login` | `POST` | 正文为 JSON `{"username":"…","password":"…"}`，返回会话 Cookie |
| `/api/session` | `GET` | 当前账号、级别和到期时间 |
| `/api/control` | WebSocket | 控制接口，每个文本帧一条消息，需要会话 Cookie |
| `/api/logout` | `POST` | 结束会话 |

登录请求的 `Content-Type` 必须是 `application/json`。请求带有 `Origin` 时，必须与访问的主机一致。会话保存在内存中，内核重启、修改密码或删除账号后需要重新登录。连续失败 5 次后开始限制登录，等待时间从 30 秒逐次加倍，最长 15 分钟。最多同时有 64 个 HTTP 连接。

## 请求和回复

```json
{"jsonrpc":"2.0","id":1,"method":"selector.select","actor":"我的脚本",
 "params":{"group":"代理","member":"东京"}}
```

- `id` 相同的回复对应同一个请求。测速等产生流量的请求在完成后才回复，可能晚于后面的请求，应按 `id` 匹配，不能依赖顺序。
- 单个请求最大 1 MiB，回复最大 16 MiB。请求超出时返回错误并关闭连接。
- `actor` 是操作者的名字，最长 120 个字符，与 `method` 并列，只用于修改类请求。经 HTTP 登录时固定为账号名。操作者由客户端自行填写，不能作为安全依据。
- `"agent": true` 表示请求来自 AI agent。这类改动列在 `agent.changes` 中，一小时内可以用 `agent.undo` 撤销。
- 多数方法拒绝不认识的参数。

## 操作级别

| 级别 | 可以进行的操作 |
| --- | --- |
| `read_only` | 读取状态和记录 |
| `test_traffic` | 测速、诊断等产生流量的操作 |
| `modify_state` | 切换节点、修改配置和临时修改 |
| `destructive` | 断开连接、收发文件等 |

高级别包含低级别的全部操作。以下方法只能在本机连接上使用，与账号级别无关：替换内核、检查和安装更新、配对和设备权限、跟随配置、读取或管理其他设备，以及收发文件的内容。经 HTTP 登录的账号也不能修改 `control` 段。

### 凭据

本机连接返回原文，命令行显示时才遮盖。经 HTTP 登录的账号按级别返回：

| 内容 | `modify_state` 以下 | `modify_state` | `destructive` |
| --- | --- | --- | --- |
| 账号的密码哈希、端点私钥和预共享密钥 | 隐藏 | 隐藏 | 隐藏 |
| 节点密码、订阅地址、Tailscale 登录链接 | 隐藏 | 可见 | 可见 |
| 文件路径 | 仅文件名 | 可见 | 可见 |
| 规则集地址的查询参数 | 隐藏 | 隐藏 | 可见 |

隐藏的值显示为 `(redacted)` 或 `?(redacted)`。提交配置时可以原样带回，内核按账号名或规则集名换回原值。名字或地址已经改变、无法对应时，请求会被拒绝，需要填写真实的值。

## 错误

```json
{"jsonrpc":"2.0","id":1,"error":{"code":-32003,"message":"…","reason_code":"…","params":{}}}
```

客户端应根据 `code` 和 `reason_code` 判断，`message` 的文字可能变化。`params` 是说明原因所需的名字和数字，`data` 是下表中的附加内容。

| `code` | 含义 | 处理 |
| --- | --- | --- |
| `-32700`、`-32600` | 不是有效的 JSON 或请求 | 修正请求 |
| `-32601` | 没有这个方法 | 内核版本较旧 |
| `-32602` | 参数错误 | 修正请求，也可能是旧内核不认识新参数 |
| `-32603` | 内部错误 | 查看日志 |
| `-32001` | 配置已被其他人修改，`data.current_generation` 为当前代次 | 重新读取后再提交 |
| `-32002` | 配置无效，`data.diagnostics` 逐项给出位置和原因 | 修正配置 |
| `-32003` | 对象不存在 | 刷新列表 |
| `-32004` | 当前平台或运行方式不支持 | |
| `-32005` | 消息过大 | 减少每页数量 |
| `-32006` | 配置文件在读取后被改动 | 先执行 `rivulet config apply` |
| `-32007` | 级别不足，或只能在本机操作 | |
| `-32008` | 配对的设备无法访问 | 见 `reason_code` |

`rivulet --json` 失败时向标准错误输出同样的 `error` 对象。命令行自身的失败使用 `-32000`，例如没有内核在运行。

## 修改配置

内核每次应用配置都产生一个新的代次（`generation`）。修改请求可以带 `base_generation`，与当前代次不同时返回 `-32001`，避免覆盖其他人的修改。

- `config.plan` 只预览。`config.write` 写入配置文件并应用。`config.apply` 只应用，不写文件。
- `config.write` 接受[补丁](cli.md#补丁)或整份文本，两者只能给出一个。整份文本原样写入，包括注释。
- 编辑原文时，可以附上打开文件时的 `base_path`。本机连接还可以附上 `base_sha256`，即原文的 SHA-256，由此确认文件没有变化。
- `config.write` 的 `replaces_overlays` 列出要一并结束的临时修改，适用于将临时修改改为长期保留。
- `profile` 指定没有使用的配置，省略时为正在使用的配置。

## 事件

`events.subscribe` 开始接收事件，`kinds` 为需要的种类。省略或为空时包括除 `traffic`、`traffic_total` 和 `log` 以外的全部种类。`log` 包括全部级别，`log_warn` 只包括该级别及更严重的日志。在同一连接上再次订阅会替换原来的条件。

```json
{"jsonrpc":"2.0","method":"events.notification",
 "params":{"event":{"generation":42,"kind":"mode_changed","data":{"previous":"rule","mode":"global"}}}}
```

本机和 WebSocket 订阅各自缓存的事件默认最多 1024 条，估算占用上限为 16 MiB。达到任一上限时，内核先丢弃最早的事件。单条事件超过上限时也会丢弃。收到 `{"lost":N}` 表示漏了 N 条事件，应重新读取完整状态，原订阅继续有效。

维护一份状态时，先订阅，再读取当前值，之后逐条合并事件。`tailscale_status` 等事件只包含有变化的部分，`complete` 为真时才是全部内容。

### 配对设备的事件

`events.subscribe` 带 `device` 时，接收[配对设备](cli.md#管理另一台设备)的事件，每条连接只能订阅一台设备。除事件外还会收到：

| `params` | 含义 | 处理 |
| --- | --- | --- |
| `{"there":{"missed":true}}` | 已连上，此前的事件不完整 | 重新读取状态 |
| `{"there":{"missed":false}}` | 恢复连接，事件没有遗漏 | 继续 |
| `{"away":{"message":"…","code":"…"}}` | 暂时无法访问 | 显示原因，保留订阅 |

断开不超过 2 分钟且积累的事件不超过 256 KB 时，恢复后接着发送。

## 访问配对的设备

`link.query` 在另一台设备上调用只读方法，`link.change` 调用修改方法。`link.change` 必须带 `base_generation`，取自对方的 `daemon.info`；用于 `selector.select` 时，还必须带切换前的成员 `base_member`。修改得到对方确认后才返回。

错误的 `reason_code` 以 `link.` 开头。常见的有：

| `reason_code` | 含义 |
| --- | --- |
| `link.access_off`、`link.manage_off` | 对方没有允许查看或管理 |
| `link.not_connected`、`link.device_asleep`、`link.device_stopped`、`link.device_lost` | 对方不在线 |
| `link.removed` | 已被对方移除，需要重新配对 |
| `link.rules_only` | 修改了规则以外的内容 |
| `link.change_waiting`、`link.change_limit` | 有改动等待确认，或修改过于频繁 |
| `link.change_unconfirmed` | 修改后无法连接，已自动退回 |
| `link.change_unknown` | 连接中断，结果未知。未确认的改动会自动退回 |

## 分页

| 方法 | 继续读取的方式 |
| --- | --- |
| `flows.list` | `offset` 和 `limit`，默认 100 条，`total` 是符合条件的总数 |
| `config.get` | 拼接各页的 `text`，将 `next` 作为 `offset`。`revision` 改变时从头读取 |
| `config.facts` | 将 `next` 作为 `offset` |
| `insight.export`、`insight.report` | 将 `next` 作为 `after` |
| `logs.read` | 将最早一条的序号作为 `before_seq` |

连接列表在翻页期间会变化，应按 `id` 去除重复。`since_ms` 和 `until_ms` 只能用于已结束的连接。

## 传递文件

`tailscale.file.send`、`tailscale.file.take` 和 `update.take` 由调用方打开文件，不接受路径，也不能通过 HTTP 或远程设备调用。

在 Unix socket 上，随请求的第一批字节用 `SCM_RIGHTS` 传递文件描述符。

Windows 上，前两种方法通过本机命名管道传递文件句柄。把句柄值作为整数放在请求顶层的 `file_handle` 字段中，与 `method` 同级。发送时打开可读文件，取出时新建可写文件，都要用同步方式打开普通磁盘文件，并保持打开直到收到回复。内核核对调用方身份和权限后复制句柄。`update.take` 不支持这种方式。

## 版本兼容

- `daemon.info` 的 `features` 列出内核支持的方法。调用较新的方法前应先检查。
- 新版本可能增加字段、事件种类和枚举值，客户端应忽略不认识的内容。
- 旧内核会拒绝新增的参数。安全检查类参数（如 `base_sha256`）被拒绝时，不应去掉后重试。
- `handover_version` 只用于判断能否[升级](cli.md#升级)，与接口兼容无关。

## 容易误解的字段

- **时间和大小。** 以 `_ms` 结尾的时刻是 Unix 毫秒，时长是毫秒。流量均为字节，`_bps` 为比特每秒。
- **位置。** `rule`、`index` 和 `entry` 从 0 开始，`reason` 等文字中的编号从 1 开始。
- **`daemon.info` 的 `started_at_ms`** 是内核首次启动的时间，升级后不变。`active_since_ms` 是最近一次启动或结束待机的时间。
- **`network` 和 `network_id`。** 连接的 `network` 是传输协议，`network_id` 是所在网络的标识。
- **`registrable_domain` 和 `target.key`。** 前者将 `user.github.io` 视为独立的主域名，适合编写规则。后者将其归入 `github.io`，适合统计。
- **`timing` 的各项**分别测量，不能相加。首个字节之前的完整构成见 `timing.wait`，各段之和等于总时间。
- **`process` 和 `app`** 可能在连接开始之后才确定，由随后的 `traffic` 事件补充。
- **流量历史的 `split`** 分为直连、代理和组网三类。总数减去三者之和，是没有分类的部分。
- **问题的 `last_ms`** 是最后一次出现异常的时间，不是恢复的时间。

## 附近的设备

`rivulet share nearby --name <名字>` 供 App 在局域网中直接收发配置。标准输入每行一个命令，标准输出每行一个事件，关闭标准输入即退出。

| 命令 | 作用 |
| --- | --- |
| `{"do":"show"}`、`{"do":"hide"}` | 开始或停止对附近设备可见 |
| `{"do":"look"}`、`{"do":"rest"}` | 开始或停止查找 |
| `{"do":"send","to":"<id>","name":"日常","text":"…"}` | 询问对方是否接收，新的请求取代旧的 |
| `{"do":"cancel"}` | 取消发送 |
| `{"do":"answer","offer":"<offer>","accept":true}` | 接收或拒绝 |

| 事件 | 含义 |
| --- | --- |
| `{"event":"devices","devices":[…]}` | 当前可见的全部设备，每项有 `id`、`name`、`platform` |
| `{"event":"trouble","trouble":"denied"}` | `denied` 为系统不允许访问局域网，`failed` 为其他原因，`null` 为已恢复 |
| `{"event":"waiting","digits":"4821"}` | 等待对方确认，两边的数字应当一致 |
| `{"event":"declined"}`、`{"event":"sent"}` | 对方拒绝，或已收到 |
| `{"event":"failed","why":"…"}` | `unreachable` 连不上，`busy` 对方正忙，`version` 版本不兼容，`lost` 中断或两分钟内没有答复 |
| `{"event":"offered","offer":"…","device":"…","platform":"…","name":"…","digits":"…"}` | 其他设备请求发送配置 |
| `{"event":"withdrawn","offer":"…"}` | 对方取消，或传输中断 |
| `{"event":"received","offer":"…","name":"…","text":"…"}` | 收到配置 |

界面应同时显示四位数字，由双方核对。确认之前不会传输配置内容。
