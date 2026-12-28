# Naive

Naive 使流量与 Chrome 访问网站的 HTTPS 流量一致，默认使用 HTTP/2。协议本身只转发 TCP。服务端可以是 Caddy forwardproxy 的 naive 分支，也可以是 sing-box 的 naive 入站。

```jsonc
"nodes": [
  { "name": "东京", "type": "naive", "server": "proxy.example.org", "username": "<用户名>", "password": "<密码>" }
]
```

## 参数

<!-- fields:node:naive -->

### `http_version`

可选，取值为 `h2`、`h3`，默认 `h2`。

HTTP 版本，`h2` 为 HTTP/2，`h3` 为 HTTP/3。HTTP/3 不支持 `detour`。

### `password`

可选，字符串。

密码，需要同时填写 `username`。

### `udp_over_tcp`

可选，布尔值或对象。

通过 TCP 隧道传送 UDP。只有 sing-box 服务端支持，官方服务端不支持。见[UDP over TCP](transport.md#udp-over-tcp)。

### `username`

可选，字符串。

用户名，不能包含 `:`。

### 通用参数

另有 `name`、`server`、`detour`、`tls.server_name`、`tls.certificate`、`tls.certificate_path`，见[通用参数](common.md)。始终使用 TLS，不需要填写 `tls.enabled`。不支持 `tls.insecure`。

<!-- /fields -->

## HTTP/3

`http_version` 设为 `h3` 时只使用 HTTP/3，需要服务端在对应的 UDP 端口提供支持。连接失败时不会改用 HTTP/2。HTTP/3 的 QUIC 特征可能与官方客户端不同。

## UDP

服务端是 sing-box 时，可以将 `udp_over_tcp` 设为 `true` 来转发 UDP，此后节点在[组](../groups.md#udp)中视为支持 UDP。官方服务端不支持，启用后 UDP 无法使用。使用 HTTP/2 时，UDP 会话 10 分钟没有发送数据即关闭。

## 使用限制

- 用户名或密码错误时显示为认证失败。使用 HTTP/2 时，错误可能到首次收发数据时才出现。
- 一端停止发送时整条连接结束，先结束发送、再等待应答的程序可能收不全数据。
- 不支持 sing-box 的 `extra_headers` 和 `insecure_concurrency`。
