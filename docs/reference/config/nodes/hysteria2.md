# Hysteria2

Hysteria2 基于 QUIC，支持 TCP 和 UDP，适合丢包较多的网络。需要当前网络允许访问服务器的 UDP 端口。

```jsonc
"nodes": [
  { "name": "东京", "type": "hysteria2", "server": "proxy.example.org", "password": "<密码>" }
]
```

## 参数

<!-- fields:node:hysteria2 -->

### `password`

必填，字符串。

密码。服务端使用 userpass 认证时填写 `用户名:密码`。

### `congestion`

可选，取值为 `bbr`、`reno`，默认 `bbr`。

上传的拥塞控制算法。填写 `up_mbps` 后，只在服务端要求自动调速时使用。

### `down_mbps`

可选，整数。

向服务端声明的下载速率，单位为 Mbps。省略或为 `0` 表示未知。

### `hop_interval`

可选，字符串，默认 `30s`。

端口跳跃的切换间隔。

### `obfs`

可选，对象。

UDP 混淆，支持 Salamander。

#### `obfs.type`

必填，取值为 `salamander`，默认 `salamander`。

混淆类型。

#### `obfs.password`

必填，字符串。

混淆密码，需要与服务端一致。

### `server_ports`

可选，字符串数组。

端口跳跃使用的端口，填写后不使用 `server` 中的端口。

### `up_mbps`

可选，整数。

上传速率上限，单位为 Mbps。省略或为 `0` 时，由 `congestion` 控制速率。

### 通用参数

另有 `name`、`server`、`tls.server_name`、`tls.certificate`、`tls.certificate_path`、`tls.insecure`，见[通用参数](common.md)。始终使用 TLS，不需要填写 `tls.enabled`。不支持 `detour`。

<!-- /fields -->

## 速率

默认由 `congestion` 指定的算法根据网络状况调整上传速率。填写 `up_mbps` 之后，按该值与服务端上限中较小的一个发送，不因丢包降低速率，因此应当填写线路实际能够达到的数值。

## 会话

同一节点的连接共用一条 QUIC 连接，全部结束 25 秒后关闭。过大的 UDP 数据报分片发送，丢失任意一片时整个数据报丢弃。

## 使用限制

- 服务端关闭 UDP 转发时，TCP 仍可使用。
- 官方服务端可能在一端停止发送后结束整条连接，先结束发送、再等待应答的程序可能收不全数据。
