# 传输

本页的参数决定连接以什么形式到达服务器。它们都需要服务端作相应的设置，服务端没有启用时不要填写。

## 传输方式

适用于 VLESS、VMess 和 Trojan。省略 `transport` 时直接使用 TCP。使用其他方式时，类型和路径必须与服务端一致。

```jsonc
"transport": { "type": "ws", "path": "/example" }
```

| `type` | 传输方式 |
| --- | --- |
| `ws` | WebSocket |
| `httpupgrade` | HTTP Upgrade，握手之后直接传输数据，没有 WebSocket 的分帧 |
| `grpc` | gRPC |
| `http` | HTTP/2，需要启用 TLS |
| `xhttp` | XHTTP，使用 HTTP/2 |

`ws` 和 `httpupgrade` 没有填写主机名时，依次使用 `headers` 中的 `Host`、`tls.server_name` 和 `server`。

`xhttp` 的 `mode` 为 `auto` 时，使用 REALITY 选择 `stream-one`，使用普通 TLS 选择 `stream-up`，明文选择 `packet-up`。不支持 HTTP/1.1、HTTP/3、独立的下载服务器和自定义 XMUX。

使用 `ws` 或 `xhttp` 的分包上传时，一端停止发送后整条连接结束，先结束发送、再等待应答的程序可能收不到应答。

<!-- fields:transport -->

### `type`

必填，取值为 `ws`、`httpupgrade`、`xhttp`、`grpc`、`http`。

### `early_data_header_name`

可选，字符串。只用于 `ws`。

携带 early data 的请求头，省略时附加在路径之后。连接 Xray 服务端时填写 `Sec-WebSocket-Protocol`。

### `headers`

可选，对象。只用于 `ws`、`httpupgrade`、`xhttp`、`http`。

额外的请求头，值是字符串或字符串数组，与默认请求头同名时替换默认值。`ws` 和 `httpupgrade` 忽略 `Connection`、`Upgrade`、`Sec-WebSocket-Key`、`Sec-WebSocket-Version` 和 `Sec-WebSocket-Extensions`，`xhttp` 和 `http` 的主机名应填写在 `host` 中。

### `max_early_data`

可选，整数，默认 `0`。只用于 `ws`。

随握手请求发送的数据上限（early data），单位为字节。`0` 表示不使用。

### `path`

可选，字符串。只用于 `ws`、`httpupgrade`、`xhttp`、`http`。

请求路径，默认为 `/`。不以 `/` 开头时自动补上。

### `host`

- 用于 `httpupgrade`：可选，字符串。请求的主机名，默认依次取 `headers` 中的 `Host`、TLS 的 `server_name` 和 `server`。
- 用于 `xhttp`：可选，字符串。请求的主机名，默认使用 TLS 服务器名或节点地址。
- 用于 `http`：可选，字符串或其数组。请求的主机名，每次随机选择一个，默认使用节点地址。

### `websocket_key`

可选，布尔值，默认 `false`。只用于 `httpupgrade`。

在请求中加入 `Sec-WebSocket-Key` 和 `Sec-WebSocket-Version`。Xray 服务端支持，sing-box 服务端会拒绝。

### `mode`

可选，取值为 `auto`、`stream-one`、`stream-up`、`packet-up`，默认 `auto`。只用于 `xhttp`。

传送方式：自动选择、单个双向流、上下行分开，或分包上传。

### `no_grpc_header`

可选，布尔值，默认 `false`。只用于 `xhttp`。

流式上传时不发送 gRPC 的内容类型。

### `idle_timeout`

可选，字符串。只用于 `grpc`、`http`。

空闲超过该时长后发送 PING，省略时不发送。

### `multi_mode`

可选，布尔值，默认 `false`。只用于 `grpc`。

使用 Xray 的多路模式（TunMulti），只有 Xray 服务端支持。

### `permit_without_stream`

可选，布尔值，默认 `false`。只用于 `grpc`。

没有连接使用时也发送 PING。

### `ping_timeout`

可选，字符串，默认 `15s`。只用于 `grpc`、`http`。

等待 PING 响应的期限。

### `service_name`

可选，字符串。只用于 `grpc`。

服务名称，需要与服务端一致。以 `/` 开头时作为完整的请求路径。

### `user_agent`

可选，字符串。只用于 `grpc`。

请求的 User-Agent，默认与 Chrome 一致。

### `method`

可选，字符串，默认 `PUT`。只用于 `http`。

请求方法。

<!-- /fields -->

## 多路复用

适用于 Shadowsocks、VLESS、VMess 和 Trojan。多条连接共用一个会话，可以减少握手次数。它是 sing-box 的扩展，需要服务端同样启用。会话空闲 20 秒后关闭。

```jsonc
"multiplex": { "enabled": true }
```

三种协议的区别在于连接之间是否互相影响。`h2mux` 和 `yamux` 的每条连接有独立的流量控制。`smux` 中一条连接的数据没有及时读取时，会阻塞同一会话中的其他连接，一端停止发送后整条连接也会结束。

不支持 TCP Brutal，填写 `brutal` 时报错。

<!-- fields:multiplex -->

### `enabled`

可选，布尔值，默认 `false`。

是否启用。

### `max_connections`

可选，整数。

会话数量的上限，`0` 表示不限制。填写后 `max_streams` 不起作用。

### `max_streams`

可选，整数。

每个会话承载的连接数上限，达到后新建会话。填写 `max_connections` 时不起作用，填写后 `min_streams` 不起作用。

### `min_streams`

可选，整数。

每个会话至少承载的连接数，全部会话达到后才新建会话。只填写 `max_connections` 时，在达到上限前每条连接都新建会话。两个上限都省略时为 8。

### `padding`

可选，布尔值，默认 `false`。

在会话开头加入随机填充，必须与服务端一致。

### `protocol`

可选，取值为 `h2mux`、`smux`、`yamux`，默认 `h2mux`。

多路复用协议，必须与服务端一致。

<!-- /fields -->

## UDP over TCP

适用于 Shadowsocks、SOCKS 和 Naive。UDP 数据通过节点的 TCP 隧道传送，用于服务端的 UDP 无法访问，或者协议本身不支持 UDP 的情况。只有 sing-box 服务端支持，使用其他服务端时，启用后 UDP 无法使用。

```jsonc
"udp_over_tcp": true
```

填写 `true` 即使用默认设置，也可以写成对象：

<!-- fields:udp_over_tcp -->

### `enabled`

可选，布尔值，默认 `false`。

是否启用。

### `version`

可选，取值为 `2`、`1`，默认 `2`。

协议版本。

<!-- /fields -->
