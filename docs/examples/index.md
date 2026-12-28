# 配置示例

本页提供可以直接改用的内容。前三节是加入现有配置的片段，其余是完整的文件。各个字段的含义见[配置](../reference/config/index.md)。

## 国内网站直连

其余连接交给 `final`。域名表写在前面，可以减少解析次数。`resolve` 使域名先解析，再与地址表比较，省略时地址表只匹配以 IP 访问的目标。

```jsonc
"rule_sets": [
  { "name": "国内域名", "type": "remote", "format": "binary", "url": "https://rules.example.org/cn-domains.srs" },
  { "name": "国内地址", "type": "remote", "format": "binary", "url": "https://rules.example.org/cn-ips.srs" }
],
"rules": [
  { "rule_set": "国内域名", "to": "direct" },
  { "rule_set": "国内地址", "resolve": true, "to": "direct" }
]
```

## 按地区建立组

从订阅中按名字取出一个地区的节点，自动选择其中延迟最低的一个。

```jsonc
"groups": [
  {
    "name": "香港",
    "type": "urltest",
    "members": [{ "subscription": "机场", "include": "香港|HK", "exclude": "测试" }]
  }
]
```

## 游戏和语音使用单独的节点

游戏和语音使用 UDP。日常节点不支持 UDP 或效果不好时，让 UDP 使用另一个节点，并保留改为直连的选择。

```jsonc
"groups": [{ "name": "UDP 出口", "members": ["香港", "direct"] }],
"rules": [{ "network": "udp", "to": "UDP 出口" }]
```

## 完整的文件

以下每个示例包含一份配置和一份配套的[本机设置](../reference/device.md)。使用前将服务器地址、账号、密钥和规则集地址替换为实际值。文件位于源码和 Linux 压缩包的 `examples` 目录，可以用以下命令检查：

```sh
state=$(mktemp -d)
install -m 600 examples/daily.device.json "$state/device.jsonc"
rivulet --state-dir "$state" config check examples/daily.jsonc
```

内核运行时，用 `rivulet profiles add <名字> --file <配置>` 添加配置，用 `rivulet device set <本机设置>` 更新本机设置。

### 本机直连

所有连接直连，用于验证代理端口。

文件：[`minimal.jsonc`](https://github.com/rivuletnet/rivulet/blob/main/examples/minimal.jsonc)、[`minimal.device.json`](https://github.com/rivuletnet/rivulet/blob/main/examples/minimal.device.json)。

<<< ../../examples/minimal.jsonc
<<< ../../examples/minimal.device.json

### 托管配置

节点、组、规则和 DNS 都由提供方维护。首次下载成功之前，连接会被拒绝。

文件：[`managed.jsonc`](https://github.com/rivuletnet/rivulet/blob/main/examples/managed.jsonc)、[`managed.device.json`](https://github.com/rivuletnet/rivulet/blob/main/examples/managed.device.json)。

<<< ../../examples/managed.jsonc
<<< ../../examples/managed.device.json

### 自建节点

`.cn` 域名直连，其余 UDP 经香港节点，其余 TCP 经东京节点。切换到 `global` 模式后，除局域网和 Tailscale 设备外都经「日常线路」。其中的东京节点不支持 UDP，因此 UDP 改由同组的香港节点转发。本机设置打开了 TUN 和网页面板，面板密码的哈希用 `rivulet passwd` 生成。

文件：[`daily.jsonc`](https://github.com/rivuletnet/rivulet/blob/main/examples/daily.jsonc)、[`daily.device.json`](https://github.com/rivuletnet/rivulet/blob/main/examples/daily.device.json)。

<<< ../../examples/daily.jsonc
<<< ../../examples/daily.device.json

### 订阅、自建节点和规则集

国内域名和地址直连，QUIC 被拦截以使应用改用 TCP，其余 UDP 经香港节点。规则先处理 `direct` 模式，再拦截 QUIC，然后处理 `global` 模式，因此 QUIC 在 `global` 模式下同样被拦截。这些模式和协议规则没有指定局域网或 Tailscale 目标，因此局域网设备仍然直连，Tailscale 设备仍走对应的端点。

文件：[`split-routing.jsonc`](https://github.com/rivuletnet/rivulet/blob/main/examples/split-routing.jsonc)、[`split-routing.device.json`](https://github.com/rivuletnet/rivulet/blob/main/examples/split-routing.device.json)。

<<< ../../examples/split-routing.jsonc
<<< ../../examples/split-routing.device.json

### 手选组和本地规则集

先按本地和在线规则集拦截广告，指定网站经「日常线路」，其余直连。`rules/blocked.json` 的路径相对于配置文件，需要一同保存。手机无法附带文件，应改用在线规则集。

文件：[`selector.jsonc`](https://github.com/rivuletnet/rivulet/blob/main/examples/selector.jsonc)、[`selector.device.json`](https://github.com/rivuletnet/rivulet/blob/main/examples/selector.device.json)、[`rules/blocked.json`](https://github.com/rivuletnet/rivulet/blob/main/examples/rules/blocked.json)。

<<< ../../examples/selector.jsonc
<<< ../../examples/selector.device.json
<<< ../../examples/rules/blocked.json

### 自行指定 DNS

节点域名和国内域名使用国内 DoH，Tailscale 设备使用 MagicDNS，局域网名字使用当前网络的 DNS，其余查询经节点使用境外 DoT。国内 DoH 的 IP 与证书名称需要对应。

文件：[`own-dns.jsonc`](https://github.com/rivuletnet/rivulet/blob/main/examples/own-dns.jsonc)、[`own-dns.device.json`](https://github.com/rivuletnet/rivulet/blob/main/examples/own-dns.device.json)。

<<< ../../examples/own-dns.jsonc
<<< ../../examples/own-dns.device.json

### WireGuard 办公网络

仅将 `10.42.0.0/16` 送入隧道，其余直连。对端公钥写在配置中，本机私钥和隧道地址写在本机设置中。

文件：[`wireguard.jsonc`](https://github.com/rivuletnet/rivulet/blob/main/examples/wireguard.jsonc)、[`wireguard.device.json`](https://github.com/rivuletnet/rivulet/blob/main/examples/wireguard.device.json)。

<<< ../../examples/wireguard.jsonc
<<< ../../examples/wireguard.device.json

### 局域网代理网关

在网关的局域网地址上提供带认证的 HTTP 和 SOCKS5 代理，流量经上游 HTTPS 代理转发。未提供有效账号的客户端被拒绝。

文件：[`lan-gateway.jsonc`](https://github.com/rivuletnet/rivulet/blob/main/examples/lan-gateway.jsonc)、[`lan-gateway.device.json`](https://github.com/rivuletnet/rivulet/blob/main/examples/lan-gateway.device.json)。

<<< ../../examples/lan-gateway.jsonc
<<< ../../examples/lan-gateway.device.json
