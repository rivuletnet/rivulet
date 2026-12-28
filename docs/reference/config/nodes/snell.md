# Snell

Snell 是 Surge 团队设计的加密代理协议，支持 TCP 和 UDP。Rivulet 支持 v4、v5 和 v6。

```jsonc
"nodes": [
  { "name": "东京", "type": "snell", "server": "snell.example.org:443", "version": 6, "psk": "<至少 12 位的密钥>" }
]
```

## 参数

<!-- fields:node:snell -->

### `psk`

必填，字符串。

预共享密钥。v6 至少为 12 字节，超过 193 字节时官方服务端会出错。

### `version`

必填，取值为 `6`、`5`、`4`。

协议版本，必须与服务端一致。`4` 和 `5` 相同。

### `mode`

可选，取值为 `default`、`unshaped`、`unsafe-raw`，默认 `default`。

v6 的模式，必须与服务端一致，其他版本不能填写。`default` 进行流量整形，`unshaped` 不整形，`unsafe-raw` 不加密，只用于调试。

### `reuse`

可选，布尔值，默认 `true`。

是否重复使用空闲的连接。

### 通用参数

另有 `name`、`server`、`detour`，见[通用参数](common.md)。

<!-- /fields -->

## 版本

`version` 必须与服务端一致。填写 `5` 与填写 `4` 的行为相同，不支持 v5 的 QUIC 代理模式。各版本都不支持 `obfs`，填写时报错。

## 密钥错误时的表现

UDP 显示为认证失败。TCP 通常只表现为连接断开，无法与其他故障区分。
