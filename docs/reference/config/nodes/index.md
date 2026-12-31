# 节点

节点描述怎样连接一台代理服务器。规则、组和 `final` 用名字引用节点，连接交给它之后，由它转发到目标。

`nodes` 是一个数组，每一项声明一个节点：

```jsonc
"nodes": [
  { "name": "东京", "type": "trojan", "server": "tokyo.example.org:443", "password": "<密码>" },
  { "name": "香港", "type": "snell", "server": "hk.example.org:443", "version": 6, "psk": "<至少 12 位的密钥>" }
]
```

`name` 由使用者自定，`type` 决定使用哪种协议，`server` 是服务器的地址和端口。其余参数随协议而不同，必须与服务端的设置一致。

## 节点的来源

- **自行填写。** 使用自己的服务器时，在 `nodes` 中逐个声明。
- **订阅。** 提供方给出地址时，写成[节点订阅](../subscriptions.md)，节点从地址取得并定期更新，不出现在 `nodes` 中。
- **分享链接。** 在 App 中粘贴链接，或使用 `rivulet config import`，转换后写入 `nodes`。见[从其他软件导入](../../../guide/import.md)。

## 引用节点

节点的名字可以用在以下位置：

- 规则的 `to`，以及 `final`。
- 组的 `members`。
- 其他节点的 `detour`，使那个节点经由本节点连接，形成[代理链](common.md#上一跳)。
- 订阅、规则集和 DNS 服务器的下载或查询出口。

直接在规则中写节点，更换节点时就要修改规则。通常的做法是让规则引用[组](../groups.md)，再在组里选择节点。

## 支持的协议

| `type` | 协议 | UDP | 说明 |
| --- | --- | --- | --- |
| `shadowsocks` | [Shadowsocks](shadowsocks.md) | 支持 | 2022 版和 AEAD 加密 |
| `snell` | [Snell](snell.md) | 支持 | v4、v5 和 v6 |
| `anytls` | [AnyTLS](anytls.md) | 支持 | |
| `naive` | [Naive](naive.md) | 仅限 sing-box 服务端 | HTTP/2 或 HTTP/3 |
| `trojan` | [Trojan](trojan.md) | 支持 | |
| `vless` | [VLESS](vless.md) | 支持 | REALITY、Vision 和 VLESS Encryption |
| `vmess` | [VMess](vmess.md) | 支持 | 只支持 AEAD 认证 |
| `hysteria2` | [Hysteria2](hysteria2.md) | 支持 | 基于 QUIC |
| `tuic` | [TUIC](tuic.md) | 支持 | v5，基于 QUIC |
| `tsubasa` | [Tsubasa](tsubasa.md) | 支持 | v2，IP 包模式或 TCP 可靠流，隧道内支持 IPv4 和双栈 |
| `trusttunnel` | [TrustTunnel](trusttunnel.md) | 支持 | HTTP/2 或 HTTP/3，可以转发 ping |
| `masque` | [MASQUE](masque.md) | 支持 | HTTP/2 或 HTTP/3，可以转发 ping |
| `http` | [HTTP](http.md) | 不支持 | 可以启用 TLS |
| `socks` | [SOCKS](socks.md) | 支持 | SOCKS5 |

名字、地址、上一跳和 TLS 的写法对各协议相同，见[通用参数](common.md)。VLESS、VMess 和 Trojan 还可以更换传输方式，见[传输](transport.md)。

## 可以设置的连接方式

节点的参数除了地址和凭据，还决定怎样到达服务器。以下各项都是可选的，除上一跳和信任的证书外，都需要服务端作相应的设置：

| 需求 | 写法 | 适用的协议 |
| --- | --- | --- |
| 经由另一个节点连接，形成代理链 | [`detour`](common.md#上一跳) | 除 Hysteria2、TUIC、Tsubasa 和 HTTP/3 之外的代理协议 |
| 信任自签证书或自建 CA | [`tls.certificate`](common.md#tls) | 使用 TLS 的协议 |
| 借用其他网站的 TLS 握手 | [REALITY](vless.md#reality) | VLESS |
| 经 WebSocket、gRPC、HTTP/2 或 XHTTP 传输 | [`transport`](transport.md#传输方式) | VLESS、VMess、Trojan |
| 多条连接共用一个会话 | [`multiplex`](transport.md#多路复用) | Shadowsocks、VLESS、VMess、Trojan，需要 sing-box 服务端 |
| 在 TCP 中传送 UDP | [`udp_over_tcp`](transport.md#udp-over-tcp) | Shadowsocks、Naive、SOCKS，需要 sing-box 服务端 |
| 在多个端口之间切换，或混淆 UDP | [`server_ports`、`obfs`](hysteria2.md) | Hysteria2 |
| 伪装为普通的 HTTP、TLS 或 WebSocket | [插件](shadowsocks.md#插件) | Shadowsocks |
| 当前网络不允许 UDP 时改用 HTTP/2 | `http_version` | Naive、TrustTunnel、MASQUE |

## 内置的去向

`direct` 直接连接目标，`block` 拦截连接。两者不需要声明，可以在任何填写去向的位置使用。

这两个名字只供同类型的节点使用。例如，名为 `direct` 的节点只能是 `type: direct`。也可以给直连或拦截节点起别的名字。组、端点和自动建组的订阅需要另取名字。

直连和拦截都不接受 `detour`。需要通过某个节点或组连接时，直接把它写成去向。

## 会话和网络变化

多条连接可以共用同一节点上的一个会话，从而省去重复的握手，是否共用由协议决定。更换网络或系统唤醒之后，新的连接使用新建的会话，不再使用原网络上的会话。
