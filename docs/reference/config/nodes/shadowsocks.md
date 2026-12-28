# Shadowsocks

Shadowsocks 是使用预共享密钥的加密代理协议，支持 TCP 和 UDP。Rivulet 支持 2022 版和 AEAD 加密方式，不支持旧式的流加密。

```jsonc
"nodes": [
  { "name": "东京", "type": "shadowsocks", "server": "ss.example.org:8388", "method": "aes-128-gcm", "password": "<密码>" }
]
```

## 参数

<!-- fields:node:shadowsocks -->

### `method`

必填，取值为 `2022-blake3-aes-128-gcm`、`2022-blake3-aes-256-gcm`、`2022-blake3-chacha20-poly1305`、`aes-128-gcm`、`aes-256-gcm`、`chacha20-ietf-poly1305`。

加密方式。不支持旧式的流加密。

### `password`

必填，字符串。

密码。2022 版填写 base64 编码的密钥，`2022-blake3-aes-128-gcm` 为 16 字节，另外两种为 32 字节。多用户节点填写 `服务端密钥:用户密钥`，只有两种 AES 加密方式支持。

### `multiplex`

可选，对象。

多路复用，同时用于 TCP 和 UDP，需要 sing-box 服务端。不能与 `udp_over_tcp` 同时启用。见[多路复用](transport.md#多路复用)。

### `plugin`

可选，取值为 `obfs-local`、`simple-obfs`、`v2ray-plugin`。

内置插件。`obfs-local` 和 `simple-obfs` 相同，`v2ray-plugin` 只支持 WebSocket 模式。

### `plugin_opts`

可选，字符串。

插件参数，用分号分隔，特殊字符用 `\` 转义。simple-obfs 必须填写 `obfs=http` 或 `obfs=tls`，可选 `obfs-host=域名` 和 `obfs-uri=/路径`。v2ray-plugin 可选 `tls`、`host=域名`、`path=/路径`、`mux=0`，以及启用 `tls` 后的 `cert=文件` 或 `certRaw=内容`。

### `udp_over_tcp`

可选，布尔值或对象。

通过 TCP 连接传送 UDP，只有 sing-box 服务端支持。不能与 `multiplex` 同时启用。见[UDP over TCP](transport.md#udp-over-tcp)。

### 通用参数

另有 `name`、`server`、`detour`，见[通用参数](common.md)。

<!-- /fields -->

## 2022 版

密钥长度必须符合所选的加密方式。本机时间需要准确，相差超过 30 秒时连接失败。

多用户的服务端将 `password` 写成 `服务端密钥:用户密钥`，经过中转时依次写 `中转密钥:服务端密钥:用户密钥`。只有两种 AES 加密方式支持多用户。

## UDP

UDP 直接发往节点的同一端口，不经过插件。服务端的 UDP 无法访问时，可以启用 `udp_over_tcp`。

## 插件

插件只处理 TCP，由 Rivulet 内置，不需要安装。`plugin_opts` 用分号分隔各个选项。

simple-obfs（`obfs-local` 或 `simple-obfs`）把流量伪装为普通的 HTTP 或 TLS，`obfs-host` 指定伪装的域名：

```jsonc
"plugin": "obfs-local",
"plugin_opts": "obfs=http;obfs-host=www.example.com"
```

v2ray-plugin 只支持 `websocket` 模式，可以使用以下选项：

| 选项 | 说明 |
| --- | --- |
| `tls` | 启用 TLS |
| `host=域名` | WebSocket 的主机名和 TLS 的服务器名，默认 `cloudfront.com` |
| `path=/路径` | 默认 `/` |
| `cert=文件`、`certRaw=内容` | 额外信任的证书。文件路径以配置文件所在目录为基准，改动后自动加载 |
| `mux=0` | 关闭多路复用，需要与服务端一致，默认开启 |

`loglevel` 和 `fastOpen` 不起作用。不支持 kcptun 等其他插件。

## 使用限制

- 密码或加密方式错误时，协议没有明确的应答，通常表现为连接断开或没有响应。
- 使用插件时，一端停止发送后整条连接结束。
