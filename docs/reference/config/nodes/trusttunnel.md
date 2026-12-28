# TrustTunnel

[TrustTunnel 1.0](https://github.com/TrustTunnel/TrustTunnel/blob/master/PROTOCOL.md) 通过 HTTP 转发 TCP、UDP 和 ping，默认使用 HTTP/2。

```jsonc
"nodes": [
  { "name": "东京", "type": "trusttunnel", "server": "proxy.example.org", "username": "alice", "password": "<密码>" }
]
```

## 参数

<!-- fields:node:trusttunnel -->

### `password`

必填，字符串。

密码。

### `username`

必填，字符串。

用户名，不能包含 `:`。

### `http_version`

可选，取值为 `h2`、`h3`，默认 `h2`。

HTTP 版本，`h2` 为 HTTP/2，`h3` 为 HTTP/3。HTTP/3 不支持 `detour`。

### 通用参数

另有 `name`、`server`、`detour`、`tls.server_name`、`tls.certificate`、`tls.certificate_path`、`tls.insecure`，见[通用参数](common.md)。始终使用 TLS，不需要填写 `tls.enabled`。`detour` 只能用于 HTTP/2。

<!-- /fields -->

## HTTP/3

`http_version` 设为 `h3` 时使用 HTTP/3，需要服务端启用，并允许访问其 UDP 端口。连接失败时不会改用 HTTP/2。

## 域名解析

TCP 的目标域名由服务端解析，UDP 的目标域名按本机的 DNS 设置解析。

## 使用限制

- ping 只在服务端允许时可用。
- UDP 和 ping 不能访问 `::/96` 中的 IPv6 地址，TCP 不受影响。
