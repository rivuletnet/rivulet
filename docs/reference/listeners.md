# 监听

监听接受应用或局域网设备发来的连接，写在[本机设置](device.md)的 `inbounds` 中。

只需要一个本机代理端口时，使用 [`proxy`](device.md#代理端口) 即可。需要允许局域网使用、要求认证，或者打开多个端口时，再使用监听。监听 `127.0.0.1` 的端口不向局域网开放，但 Tailscale 和 WireGuard 端点的对端可以通过[本机的隧道地址](config/endpoints/tailscale.md#其他设备访问本机)使用它，因此同样建议设置用户名和密码：

```jsonc [device.jsonc]
{
  "inbounds": [
    {
      "name": "局域网",
      "type": "mixed",
      "listen": "0.0.0.0",
      "listen_port": 7488,
      "users": [{ "username": "guest", "password": "<密码>" }]
    }
  ]
}
```

| `type` | 接受的连接 |
| --- | --- |
| `mixed` | 在同一端口接受 SOCKS5 和 HTTP |
| `socks` | SOCKS5，包括 UDP |
| `http` | HTTP 代理 |
| `dns` | DNS 查询，按 [DNS](config/dns/index.md) 设置回答 |
| `tun` | 虚拟网卡，参数与[本机设置的 `tun`](device.md#虚拟网卡) 相同，两处只写一处 |

## 允许局域网使用

监听 `0.0.0.0` 或网卡地址后，局域网中的设备都可以连接，应设置 `users`。来源可以在规则中用 `source_ip_cidr` 匹配，认证的用户名用 `auth_user` 匹配。

## 失败时的应答

| 原因 | SOCKS5 | HTTP |
| --- | --- | --- |
| 超时 | `0x04` | 504 |
| 域名解析失败 | `0x04` | 502 |
| 目标拒绝连接 | `0x05` | 502 |
| 规则拦截，或上游代理的认证失败 | `0x02` | 403 / 502 |
| 出口不支持 | `0x07` | 501 |
| 出口正在关闭 | `0x01` | 503 |
| 其他 | `0x01` | 502 |

规则需要[识别应用协议](config/rules/conditions.md)时，监听先回答成功，再读取第一段数据。之后如果连接失败，应用看到的是连接成功后断开。

## 修改监听

热重载时，地址和端口没有改变的监听不会中断。改变或删除监听后，原端口立即关闭，已有连接继续。同一地址和端口不能重复使用。

## 参数

<!-- fields:inbound:socks,http,mixed,dns -->

### `name`

必填，字符串。

名字，供规则、`detour`、组和命令行等引用。

### `type`

必填，取值为 `socks`、`http`、`mixed`、`dns`。

### `listen`

必填，字符串。

监听的 IP 地址。`127.0.0.1` 只允许本机使用，`0.0.0.0` 允许局域网中的设备使用。

### `listen_port`

必填，整数。

监听的端口。`0` 表示由系统分配，实际端口用 `rivulet status` 查看。

### `handshake_timeout`

可选，字符串，默认 `10s`。只用于 `socks`、`http`、`mixed`。

客户端完成认证并发出请求的期限，必须大于零。

### `users`

可选，对象数组。只用于 `socks`、`http`、`mixed`。

允许使用的账号。填写后客户端必须认证，规则可以用 `auth_user` 匹配用户名。

#### `users[].password`

必填，字符串。只用于 `socks`、`http`、`mixed`。

密码，1 到 255 字节。

#### `users[].username`

必填，字符串。只用于 `socks`、`http`、`mixed`。

用户名，1 到 255 字节。用于 HTTP 时不能包含 `:`。

<!-- /fields -->
