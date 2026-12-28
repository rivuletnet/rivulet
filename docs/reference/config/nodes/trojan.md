# Trojan

[Trojan](https://trojan-gfw.github.io/trojan/protocol) 把流量放在普通的 TLS 连接中转发，以密码认证，支持 TCP 和 UDP。

```jsonc
"nodes": [
  { "name": "东京", "type": "trojan", "server": "proxy.example.org:443", "password": "<密码>" }
]
```

## 参数

<!-- fields:node:trojan -->

### `password`

必填，字符串。

密码。

### `multiplex`

可选，对象。

多路复用，同时用于 TCP 和 UDP，需要 sing-box 服务端。见[多路复用](transport.md#多路复用)。

### `transport`

可选，对象。

传输方式，省略时使用 TCP。见[传输方式](transport.md#传输方式)。

### 通用参数

另有 `name`、`server`、`detour`、`tls.server_name`、`tls.certificate`、`tls.certificate_path`、`tls.insecure`，见[通用参数](common.md)。始终使用 TLS，不需要填写 `tls.enabled`。

<!-- /fields -->

## 密码错误时的表现

协议没有认证结果。密码错误时，服务器可能返回另一个网站的内容，Rivulet 无法据此报告错误。连接成功但网页内容不对时，应检查密码。
