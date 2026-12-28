# 端点

端点使本机作为一台设备加入 Tailscale 或 WireGuard 网络。

节点和端点都可以作为规则的去向，区别在于：节点是一台代为转发的服务器，端点则让本机成为网络中的一员，本机可以访问网络中的其他设备，它们也可以访问本机。端点与代理共用一个虚拟网卡，因此手机上可以同时使用两者。

```jsonc
"endpoints": [
  { "name": "家庭网络", "type": "tailscale" }
]
```

## 两种类型

| `type` | 网络 | 哪些连接会进入 |
| --- | --- | --- |
| `tailscale` | [Tailscale](tailscale.md) 或 Headscale | 其他设备的地址和名字自动进入，不需要编写规则 |
| `wireguard` | [WireGuard](wireguard.md) | 由规则或 `final` 指定 |

可以声明多个端点，也可以同时加入多个 Tailscale 网络。

## 可以用来做什么

| 用途 | Tailscale | WireGuard |
| --- | --- | --- |
| 访问网络中的设备 | 自动，可以使用设备名 | 用规则指定对端的地址段 |
| 访问对方所在的子网 | 打开 [`accept_routes`](tailscale.md#访问发布的子网) 后自动 | 在 `allowed_ips` 中写明子网，并用规则指定 |
| 从对方的网络上网 | 选择[出口节点](tailscale.md#出口节点) | 对端的 `allowed_ips` 包含 `0.0.0.0/0`，见[从对端上网](wireguard.md#从对端上网) |
| 让其他设备访问本机的服务 | 支持 | 支持 |
| 让其他设备经本机访问子网或上网 | [发布子网或作为出口节点](tailscale.md#其他设备访问本机)，连接按规则处理 | 支持，连接按规则处理 |
| 设备名解析 | [MagicDNS](../dns/servers.md#magicdns) | 没有 |
| 收发文件 | [Taildrop](tailscale.md#收发文件) | 没有 |

端点支持 TCP、UDP 和 ping，可以放入[组](../groups.md)，由使用者在代理节点和出口节点之间切换。

## 写在哪里

配置中的 `endpoints` 描述网络本身，可以用在每台设备上。本机的身份、密钥和地址写在[本机设置](../../device.md#端点的本机身份)的 `endpoints` 中，以端点的名字对应。

Tailscale 需要登录后使用，在 App 中或用 `rivulet tailscale login` 登录。WireGuard 需要在本机设置中填写私钥和隧道地址。
