# TUIC

[TUIC v5](https://github.com/tuic-protocol/tuic/blob/master/SPEC.md) 基于 QUIC，以 UUID 和密码认证，支持 TCP 和 UDP。需要当前网络允许访问服务器的 UDP 端口。

```jsonc
"nodes": [
  {
    "name": "东京",
    "type": "tuic",
    "server": "proxy.example.org:443",
    "uuid": "550e8400-e29b-41d4-a716-446655440000",
    "password": "<密码>"
  }
]
```

## 参数

<!-- fields:node:tuic -->

### `password`

必填，字符串。

密码。

### `uuid`

必填，字符串。

用户 UUID。

### `congestion_control`

可选，取值为 `cubic`、`new_reno`、`bbr`，默认 `cubic`。

QUIC 的拥塞控制算法。

### `heartbeat`

可选，字符串，默认 `10s`。

发送心跳的间隔。

### `udp_relay_mode`

可选，取值为 `native`、`quic`，默认 `native`。

UDP 的传送方式。`native` 使用 QUIC 数据报，丢失的数据不重传；`quic` 可靠传送每个数据报，开销较高。

### 通用参数

另有 `name`、`server`、`tls.server_name`、`tls.certificate`、`tls.certificate_path`、`tls.insecure`，见[通用参数](common.md)。始终使用 TLS，不需要填写 `tls.enabled`。不支持 `detour`。

<!-- /fields -->

## 使用限制

- 协议没有认证结果，UUID 或密码错误时，可能到首次收发数据时才报错。
- 不支持 TUIC v4、0-RTT 和 sing-box 的 `udp_over_stream`。
