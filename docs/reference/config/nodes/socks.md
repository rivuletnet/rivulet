# SOCKS

通过 SOCKS5 代理转发 TCP 和 UDP，目标域名交给代理服务器解析。不支持 SOCKS4，`version` 只能填写 `"5"`。

```jsonc
"nodes": [
  { "name": "东京", "type": "socks", "server": "proxy.example.org:1080" }
]
```

## 参数

<!-- fields:node:socks -->

### `password`

可选，字符串。

密码，最多 255 字节，需要同时填写 `username`。

### `udp_over_tcp`

可选，布尔值或对象。

通过 TCP 连接传送 UDP，不使用 `UDP ASSOCIATE`。只有 sing-box 服务端支持。见[UDP over TCP](transport.md#udp-over-tcp)。

### `username`

可选，字符串。

用户名，1 到 255 字节。

### 通用参数

另有 `name`、`server`、`detour`，见[通用参数](common.md)。

<!-- /fields -->

## UDP

默认使用 SOCKS5 的 `UDP ASSOCIATE`。服务端返回的中继地址无法使用时（`0.0.0.0`、`::`，或者远程服务器返回的回环地址），改用 `server` 的地址。

服务端不支持 UDP，而它本身是 sing-box 时，可以启用 `udp_over_tcp`。不支持分片的 UDP 数据报。
