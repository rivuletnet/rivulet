# WireGuard

WireGuard 端点使本机成为 WireGuard 网络的一端。发往对端的数据按 `allowed_ips` 选择交给哪一个。

```jsonc
"endpoints": [
  {
    "name": "office",
    "type": "wireguard",
    "peers": [
      {
        "address": "wg.example.org",
        "port": 51820,
        "public_key": "<对端的公钥>",
        "allowed_ips": ["10.42.0.0/16"]
      }
    ]
  }
],
"rules": [{ "ip_cidr": "10.42.0.0/16", "to": "office" }]
```

本机的 `private_key`、`address` 和 `listen_port` 写在[本机设置](../../device.md#端点的本机身份)的 `endpoints.<端点名>` 中，预共享密钥写在其中的 `peers.<对端公钥>.pre_shared_key`。

## 哪些连接会进入

端点不会自动接收流量，需要用规则或 `final` 指定。除地址段以外，也可以使用域名、应用或当前网络等任何[条件](../rules/conditions.md)。目标是域名时先按 DNS 设置解析，只使用本机在隧道中拥有的地址族。

局域网目标默认直连。要让办公网段的 SSH 连接进入隧道，可以把上例中的规则改为 `{ "ip_cidr": "10.42.0.0/16", "port": 22, "to": "office" }`。其他端口仍然直连，除非另有写明该目标的规则命中。

交给端点的连接再按 `allowed_ips` 选择对端，目标不属于任何对端时无法送达。规则写明的范围与 `allowed_ips` 应当一致。

### 只在需要时使用

已经身处办公网络时不需要隧道，可以按当前网络区分：

```jsonc
"rules": [
  { "wifi_ssid": "Office", "ip_cidr": "10.42.0.0/16", "to": "direct" },
  { "ip_cidr": "10.42.0.0/16", "to": "office" }
]
```

### 从对端上网

对端允许转发时，将它的 `allowed_ips` 设为 `["0.0.0.0/0", "::/0"]`，再把需要的连接或 `final` 交给端点，用法与代理节点相同。域名由本机解析，不由对端解析。

## 其他设备访问本机

连接本机隧道地址的请求交给本机回环地址的同一端口，不经过规则。经本机访问其他地址的连接按规则处理，可以用 `inbound` 条件填写端点名来匹配。

## 连接状态

最近 180 秒内完成过握手的对端显示为在线。更换网络或系统唤醒后，自动重新解析对端的域名并握手。

## 修改设置

只修改对端时，未改动的对端保持连接。修改私钥、地址、MTU、监听端口或 `udp_timeout`，以及端点使用 `detour` 时，端点重新启动，经过它的连接断开。

## 使用限制

不使用系统的 WireGuard 网卡。sing-box 的 `system`、`name` 和 `on_demand` 填写非默认值时报错，`workers` 不起作用。

## 参数

<!-- fields:endpoint:wireguard -->

### `name`

必填，字符串。

名字，供规则、`detour`、组和命令行等引用。

### `peers`

必填，对象数组。

对端列表，至少填写一个。

#### `peers[].allowed_ips`

必填，字符串数组。

允许经过该对端的地址段。发往这些地址的数据交给该对端，也只接受它以这些地址发来的数据。

#### `peers[].public_key`

必填，字符串。

对端的公钥，使用 base64 编码。

#### `peers[].address`

可选，字符串。

对端的地址，IP 或域名。省略时等待对端主动连接。

#### `peers[].persistent_keepalive_interval`

可选，字符串，默认 `0s`。

发送保活数据的间隔，必须是整秒，常用 `25s`。`0s` 表示关闭。

#### `peers[].port`

可选，整数。

对端的 UDP 端口，必须与 `address` 同时填写。

#### `peers[].reserved`

可选，整数数组或字符串。

消息头中三个保留字节的值，用于 Cloudflare WARP。可以是三个 0 到 255 的整数，或对应的 base64 编码。

### `detour`

可选，字符串。

连接对端时使用的上一跳，必须支持 UDP。省略时直接连接。

### `mtu`

可选，整数，默认 `1408`。

隧道的 MTU。

### `udp_timeout`

可选，字符串，默认 `5m`。

经过端点的 UDP 会话没有数据超过该时长后结束。

<!-- /fields -->
