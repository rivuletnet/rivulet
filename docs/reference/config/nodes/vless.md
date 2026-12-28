# VLESS

VLESS 本身不加密数据，由 TLS、REALITY 或 VLESS Encryption 提供加密，支持 TCP 和 UDP。

```jsonc
"nodes": [
  {
    "name": "东京",
    "type": "vless",
    "server": "vless.example.org:443",
    "uuid": "00000000-0000-4000-8000-000000000001",
    "tls": { "enabled": true }
  }
]
```

没有启用任何一种加密时，数据和用户标识以明文发送。

## 参数

<!-- fields:node:vless -->

### `uuid`

必填，字符串。

用户 UUID。

### `encryption`

可选，字符串，默认 `none`。

服务端提供的 VLESS Encryption 客户端参数，`none` 表示不使用。不能与 Vision 同时使用。

### `flow`

可选，空字符串、`xtls-rprx-vision`、`xtls-rprx-vision-udp443`，默认 空字符串。

流控方式。Vision 需要使用 TLS 1.3 或 REALITY，不能与 `transport`、`multiplex` 同时使用，`packet_encoding` 只能是 `xudp`。

### `multiplex`

可选，对象。

多路复用，同时用于 TCP 和 UDP，需要 sing-box 服务端。见[多路复用](transport.md#多路复用)。

### `packet_encoding`

可选，取值为 `xudp`、空字符串，默认 `xudp`。

UDP 的编码方式。`xudp` 可以访问多个目标，空字符串表示每个会话只能访问一个目标。启用 `multiplex` 后不起作用。

### `transport`

可选，对象。

传输方式，省略时使用 TCP。见[传输方式](transport.md#传输方式)。

### 通用参数

另有 `name`、`server`、`detour`、`tls.server_name`、`tls.certificate`、`tls.certificate_path`、`tls.insecure`，见[通用参数](common.md)。默认不使用 TLS，将 `tls.enabled` 设为 `true` 后启用。

<!-- /fields -->

## Vision

`flow` 设为 `xtls-rprx-vision` 时启用，外层必须使用 TLS 1.3 或 REALITY，不能与 `transport`、`multiplex` 或 `encryption` 同时使用。

Vision 默认拦截发往 443 端口的 UDP，使浏览器改用 TCP。需要放行时使用 `xtls-rprx-vision-udp443`。UDP 数据报不超过 7526 字节。

## REALITY

REALITY 借用另一个网站的 TLS 握手，服务器不需要自己的证书。启用时需要同时填写 `tls.enabled`、`tls.server_name` 和 `tls.reality`：

```jsonc
"flow": "xtls-rprx-vision",
"tls": {
  "enabled": true,
  "server_name": "www.example.com",
  "reality": { "enabled": true, "public_key": "<服务端的公钥>", "short_id": "0123456789abcdef" }
}
```

REALITY 只能与 `grpc`、`xhttp` 或默认的 TCP 传输一起使用。提示收到目标网站的证书时，表示认证没有通过，应检查公钥、短 ID、`server_name` 和系统时间。

<!-- fields:node:vless@tls.reality. -->

### `tls.reality.enabled`

可选，布尔值，默认 `false`。

是否启用 REALITY。

### `tls.reality.mldsa65_verify`

可选，字符串。

ML-DSA-65 验证公钥，使用不带填充的 base64url 编码。

### `tls.reality.public_key`

视情况必填，字符串。

服务端的 X25519 公钥，使用不带填充的 base64url 编码。

### `tls.reality.short_id`

可选，字符串，默认 空字符串。

服务端允许的短 ID，最多 16 个十六进制字符，长度必须为偶数。

<!-- /fields -->

## VLESS Encryption

`encryption` 填写服务端提供的[客户端参数](https://xtls.github.io/config/outbounds/vless.html)，例如 `mlkem768x25519plus.native.1rtt.<公钥>`，不要填写服务端的 `decryption` 或私钥。

- 支持 `native`、`xorpub` 和 `random`，公钥支持 X25519 和 ML-KEM-768。多个公钥按服务端给出的顺序用点分隔，最多 16 个。
- `1rtt` 每次完整握手。`0rtt` 在取得票据后减少一次往返，票据失效时当前连接失败，之后的连接重新握手。

## 使用限制

- 协议没有认证结果，UUID 错误时服务端通常直接断开。
- 使用 `xudp` 时，单个 UDP 数据报不超过 8192 字节。
- 不支持 `packetaddr` 和更换 TLS 指纹。
