# AnyTLS

AnyTLS 在 TLS 连接中转发 TCP 和 UDP，并重复使用空闲的连接，以减少握手次数。

```jsonc
"nodes": [
  { "name": "东京", "type": "anytls", "server": "proxy.example.org", "password": "<密码>" }
]
```

## 参数

<!-- fields:node:anytls -->

### `password`

必填，字符串。

密码。

### `client_metadata`

可选，字符串。

向服务端报告的客户端名称和版本，默认为空。

### `idle_session_check_interval`

可选，字符串，默认 `30s`。

检查空闲会话的间隔。不超过 5 秒时按 30 秒处理。

### `idle_session_timeout`

可选，字符串，默认 `30s`。

关闭空闲超过该时长的会话。不超过 5 秒时按 30 秒处理。

### `min_idle_session`

可选，整数，默认 `0`。

至少保留的空闲会话数量，优先保留最新建立的会话。

### 通用参数

另有 `name`、`server`、`detour`、`tls.server_name`、`tls.certificate`、`tls.certificate_path`、`tls.insecure`，见[通用参数](common.md)。始终使用 TLS，不需要填写 `tls.enabled`。

<!-- /fields -->

## 会话

每个会话同一时间只承载一条连接。连接正常结束之后，会话留给下一条连接使用。服务端下发的填充方案自动用于之后的会话。

由服务器先发送数据的协议（如 SSH、SMTP）在建立连接时最多多等待 20 毫秒。重复使用的会话在 3 秒内没有得到服务端应答时，连接以超时结束。

UDP 使用 UDP over TCP 第 2 版，不需要另外设置。

## 自签证书

官方 `anytls-server` 默认在每次启动时生成临时的自签证书，只有开启 `tls.insecure` 才能连接，此时他人可以冒充服务端。建议服务端使用固定的证书，并在 `tls.certificate` 或 `tls.certificate_path` 中填写该证书，`tls.server_name` 与证书中的名字保持一致。

## 使用限制

- 密码错误时服务端直接断开连接，通常显示为认证失败。连接 v0.0.8 之前的服务端时，其他原因造成的断开也可能显示为认证失败。
- 服务端把一端停止发送视为整条连接结束。先结束发送、再等待应答的程序可能收不全数据。
- 不支持 REALITY、ECH 和更换 TLS 指纹，填写相关字段时报错。
