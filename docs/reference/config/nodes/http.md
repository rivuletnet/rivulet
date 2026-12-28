# HTTP

通过 HTTP 代理的 `CONNECT` 方法转发 TCP 连接，不支持 UDP。启用 TLS 之后即为 HTTPS 代理。

```jsonc
"nodes": [
  { "name": "东京", "type": "http", "server": "proxy.example.org:8080", "username": "<用户名>", "password": "<密码>" }
]
```

## 参数

<!-- fields:node:http -->

### `password`

可选，字符串。

密码，需要同时填写 `username`。

### `username`

可选，字符串。

用户名，不能为空，不能包含 `:`。

### 通用参数

另有 `name`、`server`、`detour`、`tls.server_name`、`tls.certificate`、`tls.certificate_path`、`tls.insecure`，见[通用参数](common.md)。默认不使用 TLS，将 `tls.enabled` 设为 `true` 后启用。

<!-- /fields -->

## UDP

需要转发 UDP 时，应与支持 UDP 的节点一起放入[组](../groups.md#udp)，或者改用其他协议。

## 失败的原因

代理返回 407 时显示为认证失败，403 表示被代理拒绝，504 表示超时，其他状态码原样显示。
