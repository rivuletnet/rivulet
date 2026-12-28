# VMess

VMess 是自带加密和认证的代理协议，支持 TCP 和 UDP。只支持使用 AEAD 认证的服务端，不支持旧式的 MD5 认证（`alterId` 大于 0）。

```jsonc
"nodes": [
  {
    "name": "东京",
    "type": "vmess",
    "server": "vmess.example.org:443",
    "uuid": "00000000-0000-4000-8000-000000000001",
    "tls": { "enabled": true }
  }
]
```

## 参数

<!-- fields:node:vmess -->

### `uuid`

必填，字符串。

用户 UUID。

### `global_padding`

可选，布尔值，默认 `false`。

加入随机填充。`security` 为 `none` 或 `zero` 时不能启用。

### `multiplex`

可选，对象。

多路复用，同时用于 TCP 和 UDP，需要 sing-box 服务端。见[多路复用](transport.md#多路复用)。

### `packet_encoding`

可选，空字符串、`xudp`，默认 空字符串。

UDP 的编码方式。`xudp` 可以访问多个目标，空字符串表示每个会话只能访问一个目标。

### `security`

可选，取值为 `auto`、`aes-128-gcm`、`chacha20-poly1305`、`none`、`zero`，默认 `auto`。

数据的加密方式。`none` 和 `zero` 不加密，只应在启用 TLS 时使用。

### `transport`

可选，对象。

传输方式，省略时使用 TCP。见[传输方式](transport.md#传输方式)。

### 通用参数

另有 `name`、`server`、`detour`、`tls.server_name`、`tls.certificate`、`tls.certificate_path`、`tls.insecure`，见[通用参数](common.md)。默认不使用 TLS，将 `tls.enabled` 设为 `true` 后启用。

<!-- /fields -->

## 加密

`security` 为 `auto` 时使用 `aes-128-gcm`。协议自带的加密在单条连接传输大量数据后安全性下降，建议同时启用 TLS。较新的 Xray 已拒绝 `none` 和 `zero`。

## 使用限制

- 认证依赖系统时间，本机时间需要准确。
- UDP 数据报不超过 16303 字节，使用 `xudp` 时不超过 8192 字节。
- 不支持 `packetaddr` 和长度认证。
