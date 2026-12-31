# Tsubasa

Tsubasa 默认通过 UDP 连接服务器。Rivulet 使用 `tsubasa-tun` 构建号 310 起采用的[第 2 版协议](https://github.com/AFK-in-RL/tsubasa/blob/v314.03/PROTOCOL.md)，转发 IPv4 的 TCP 和 UDP。默认情况下，服务端启用了 `-streams` 就由服务端为每条 TCP 连接拨号，否则通过隧道传送 TCP 的 IP 包。

```jsonc
"nodes": [
  {
    "name": "家",
    "type": "tsubasa",
    "server": "server.example:15300",
    "password": "<密码>",
    "address": "10.9.0.2/24",
    "obfs": true
  }
]
```

服务器可以填写域名或 IP，必须带端口。隧道内只支持 IPv4。连接目标是域名时，Rivulet 先[解析域名](../dns/index.md)，再通过隧道连接目标的 IPv4 地址。

## 参数

<!-- fields:node:tsubasa@!transport -->

### `password`

必填，字符串。

最终服务端的密码，不能为空。

### `address`

可选，字符串，默认 `10.9.0.2/24`。

本机在隧道中的 IPv4 地址和前缀长度。填写网络地址时，在子网内随机选择可用地址。

### `also`

可选，字符串数组。

同一服务器的其他入口，每个地址增加一条路径，和 `paths` 合计最多 16 条。只用于未设置 `look` 和 `relay_password` 的 UDP 连接。

### `fec`

可选，布尔值，默认 `true`。

为 IP 包添加纠错帧。Rivulet 根据服务端报告的收包情况调整数量，丢包少时少发，丢包多时多发。没有报告时，每 8 个数据帧配 2 个纠错帧。

### `look`

可选，取值为 `quic`、`tls`。

握手外观。省略时不启用。`quic` 只用于 UDP，`tls` 只用于模拟 TCP。启用时需要 `pq`，不能同时开启 `obfs`，且 `paths` 必须为 1。

### `obfs`

可选，布尔值，默认 `false`。

启用 Tsubasa v2 的 UDP 混淆，对应分享链接中的 `obfs=tls`。

### `paths`

可选，整数，默认 `1`。

连接 `server` 的路径数，取值为 1 到 16。多路径使用多个 UDP 套接字。

### `pq`

可选，布尔值，默认 `true`。

要求服务端支持后量子密钥交换。不支持时连接失败。只有显式设为 `false` 才关闭。

### `relay_password`

可选，字符串。

入口中继的密码，不能为空。填写时 `server` 指向入口中继，`paths` 必须为 1。

### `sni`

可选，字符串。

握手使用的单个 DNS 名称，只能在指定 `look` 时填写，省略时使用 `www.example.com`。

### `streams`

可选，取值为 `true`、`false`。

省略时，服务端支持可靠流就用它转发 TCP，否则用 IP 包。`true` 要求服务端支持可靠流，`false` 只用 IP 包。UDP 始终使用 IP 包。

### 通用参数

另有 `name`、`server`，见[通用参数](common.md)。不支持 `detour`。

<!-- /fields -->

## 传输方式与握手

<!-- fields:node:tsubasa@transport -->

### `transport`

可选，取值为 `udp`、`faketcp`，默认 `udp`。

连接服务器或入口中继的方式。`faketcp` 必须配合 `look: tls` 使用。

<!-- /fields -->

| `transport` | `look` | 可开启 `obfs` | 可关闭 `pq` | 路径数 |
| --- | --- | --- | --- | --- |
| `udp`（默认） | 省略 | 是 | 是 | 1 到 16，使用中继时为 1 |
| `udp` | `quic` | 否 | 否 | 1 |
| `faketcp` | `tls` | 否 | 否 | 1 |

启用 `look` 时只使用现代浏览器式握手。服务端不支持所要求的握手或密钥交换时，连接失败，不自动改用旧握手或关闭后量子密钥交换。`faketcp` 使用受保护的系统 TCP 连接传输第 9 节的 TLS 记录，未实现需要原始套接字的传输方式。系统可能合并 TCP 段，在部分链路上仍有停顿风险。

## TCP 可靠流

省略 `streams` 时，Rivulet 在与最终服务端的认证握手中协商可靠流。只有握手成功且服务端未通告可靠流能力时，TCP 才走 IP 包。握手超时、认证失败或密钥交换失败时，连接失败。所有路径共用同一种 TCP 模式。重连时若协商出的模式改变，旧连接会关闭，不会切换模式重发数据。

使用可靠流时，Rivulet 解析目标 IPv4 地址，服务端向该地址建立 TCP 连接。客户端在首次使用 UDP 时才启动隧道内的 IP 协议栈。UDP 通过隧道地址收发，需要服务端允许 IP 包。

以下配置要求服务端开启可靠流（如 `tsubasa-tun -multi -streams`），否则连接失败。

```jsonc
"nodes": [
  {
    "name": "可靠流",
    "type": "tsubasa",
    "server": "server.example:15300",
    "password": "<密码>",
    "address": "10.9.0.2/24",
    "streams": true
  }
]
```

可靠流采用长格式，按流独立排序和控制接收窗口，支持单向结束、丢包重传和接收端纠错。`fec` 控制 IP 包纠错。可靠流使用自己的确认与恢复机制。当前没有启用短格式、流内 UDP 或跨休眠续传。

排查可靠流卡顿时，可临时用 `RIVULET_TSUBASA_DIAG=1 rivulet run` 启动客户端。标准错误中的 `TSUBASA_UPLOAD` 按隧道累计发送窗口阻塞时间、确认和重传次数，`TSUBASA_RX` 分段统计接收量和纠错耗时。诊断输出会影响性能，日常使用请移除该环境变量。

## 入口中继

使用一个入口中继连接最终服务端时，`server` 填入口中继的地址和端口，`relay_password` 填入口中继的密码，`password` 仍填最终服务端的密码。`transport`、`look` 和 `obfs` 描述本机到入口中继的一段。

```jsonc
"nodes": [
  {
    "name": "经中继",
    "type": "tsubasa",
    "server": "relay.example:15300",
    "password": "<最终服务端密码>",
    "relay_password": "<入口中继密码>",
    "look": "quic",
    "sni": "site.example"
  }
]
```

中继使用 Tsubasa 第 2 版协议第 10 节的转发方式，不能用普通代理链的 `detour` 代替。

## 同一服务器的多个入口

如果服务器既有 IPv4 又有 IPv6，或有其他主机向它转发 UDP，可以将这些地址填入 `also`。每项填写域名或 IP，省略端口时沿用 `server` 的端口。IPv6 指定端口时写成 `[2001:db8::7]:15301`。地址和端口的组合不能重复。

```jsonc
"nodes": [
  {
    "name": "双栈入口",
    "type": "tsubasa",
    "server": "192.0.2.7:15300",
    "also": ["2001:db8::7", "forward.example:15301"],
    "password": "<密码>"
  }
]
```

Rivulet 优先尝试主入口，其他入口依次间隔 250 毫秒开始尝试。最先完成握手的入口建立会话，其余路径收到同一会话的认证回包后才会承载数据。路径失去响应后，其他可用路径继续传输，原路径通过保活探测恢复。所有入口都必须通往同一个服务端实例。多台独立服务器应分别配置节点。

## 多台设备

同时连接同一台服务器的设备应各自指定不同的隧道地址，例如 `10.9.0.2/24` 和 `10.9.0.3/24`。如果多台设备使用相同地址，服务器会把返回的数据发给最后声明该地址的会话。

填写 `10.9.0.0/24` 时，Rivulet 从该子网中随机选择地址，仍有可能与其他设备冲突。

## 分享链接

```text
tsubasa://PASSWORD@server.example:15300?obfs=tls&ip=10.9.0.2/24#home
```

`ip` 对应 `address`。`obfs=tls` 对应 `obfs: true`，使用第 2 版协议第 7 节的混淆，不建立 TLS 连接。链接包含密码，应妥善保管。

以下链接使用入口中继和 QUIC 外观。

```text
tsubasa://PASSWORD@relay.example:15300?via=RELAY_PASSWORD&look=quic&sni=site.example&hello=browser#home
```

- `also` 的多个入口用英文逗号隔开，例如 `tsubasa://PASSWORD@192.0.2.7:15300?also=2001:db8::7,forward.example:15301#home`。
- `via` 对应 `relay_password`。两个密码中的特殊字符都要按 URL 规则编码，例如 `+` 写成 `%2B`，`&` 写成 `%26`。
- `transport`、`look`、`sni` 和 `paths` 的取值与配置相同。`hello=browser` 只能和 `look` 一起使用，省略 `hello` 时使用相同的握手。
- `pq`、`streams` 和 `fec` 接受 `true`、`false`、`1` 或 `0`。例如 `pq=0` 明确关闭后量子密钥交换。省略 `streams` 表示自动协商，`streams=0` 则固定使用 IP 包。

订阅中的链接含有重复参数、不支持的选项或不兼容的组合时，导入会跳过该节点。

## iOS 上的密钥准备

从 Rivulet 启动 VPN 时，主 App 会为当前配置中已下载的 Tsubasa 节点准备密钥。同一密码只需计算一次，首次启动的用时取决于不同密码的数量。结果加密保存在受系统数据保护的共享缓存中，不参与设备同步。

VPN 运行中新增节点或更换密码后，如果出现密钥未准备好的提示，请从 Rivulet 重新启动 VPN。系统清理缓存后也需要重新准备。其他节点仍可使用。

## 使用限制

不支持 `faketcp-auto`、多个入口中继或多个隧道地址。`paths` 大于 1 时，所有路径仍连接同一台服务器。
