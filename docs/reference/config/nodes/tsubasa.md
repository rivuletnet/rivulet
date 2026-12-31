# Tsubasa

Tsubasa 通过 UDP 连接服务器，在隧道中传送 IP 包。Rivulet 使用 `tsubasa-tun` 构建号 310 起采用的[第 2 版协议](https://github.com/AFK-in-RL/tsubasa/blob/v314.03/PROTOCOL.md)，由用户态协议栈转发 TCP 和 UDP。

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

<!-- fields:node:tsubasa -->

### `password`

必填，字符串。

与服务端一致的密码，不能为空。

### `address`

可选，字符串，默认 `10.9.0.2/24`。

本机在隧道中的 IPv4 地址和前缀长度。填写网络地址时，在子网内随机选择可用地址。

### `fec`

可选，布尔值，默认 `true`。

启用前向纠错，每组 8 个数据帧配 2 个纠错帧。

### `obfs`

可选，布尔值，默认 `false`。

启用 Tsubasa v2 的 UDP 混淆，对应分享链接中的 `obfs=tls`。

### `paths`

可选，整数，默认 `1`。

连接同一服务器的 UDP 套接字数量，取值为 1 到 16。

### 通用参数

另有 `name`、`server`，见[通用参数](common.md)。不支持 `detour`。

<!-- /fields -->

## 多台设备

同时连接同一台服务器的设备应各自指定不同的隧道地址，例如 `10.9.0.2/24` 和 `10.9.0.3/24`。如果多台设备使用相同地址，服务器会把返回的数据发给最后声明该地址的会话。

填写 `10.9.0.0/24` 时，Rivulet 从该子网中随机选择地址，仍有可能与其他设备冲突。

## 分享链接

```text
tsubasa://PASSWORD@server.example:15300?obfs=tls&ip=10.9.0.2/24#home
```

`ip` 对应 `address`。`obfs=tls` 对应 `obfs: true`，使用第 2 版协议第 7 节的混淆，不建立 TLS 连接。链接包含密码，应妥善保管。

链接还可指定 `transport=udp`、`paths=1` 到 `paths=16`，以及 `fec=true` 或 `fec=false`。遇到不支持的传输方式或参数时，导入会跳过该节点。

## iOS 上的密钥准备

从 Rivulet 启动 VPN 时，主 App 会为当前配置中已下载的 Tsubasa 节点准备密钥。同一密码只需计算一次，首次启动的用时取决于不同密码的数量。结果加密保存在受系统数据保护的共享缓存中，不参与设备同步。

VPN 运行中新增节点或更换密码后，如果出现密钥未准备好的提示，请从 Rivulet 重新启动 VPN。系统清理缓存后也需要重新准备。其他节点仍可使用。

## 使用限制

已使用原版 `tsubasa-tun 314.03` 验证 TCP、UDP、混淆和双向丢包恢复。只支持 IP 包模式，不支持 Streams、后量子密钥交换、QUIC 外观（QUIC look）、模拟 TCP（fake TCP）或多跳。`paths` 大于 1 时，所有路径仍连接同一台服务器。
