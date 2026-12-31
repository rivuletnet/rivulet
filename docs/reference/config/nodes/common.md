# 通用参数

以下参数对各协议含义相同。每个协议页面的末尾列出它支持其中的哪些。

## 名字和地址

<!-- fields:node:vmess@name,server -->

### `name`

必填，字符串。

名字，供规则、`detour`、组和命令行等引用。

### `server`

必填，字符串。

服务器地址，格式为 `主机:端口` 或 `[IPv6]:端口`。有默认端口的协议可以省略端口。

<!-- /fields -->

省略端口时使用协议的默认端口：

| 协议 | 默认端口 |
| --- | --- |
| SOCKS | 1080 |
| HTTP | 80，启用 TLS 时为 443 |
| Naive、AnyTLS、Hysteria2、Trojan、TUIC、MASQUE、TrustTunnel | 443 |
| VLESS、VMess | 启用 TLS 时为 443，否则必须填写 |
| Snell、Shadowsocks、Tsubasa | 必须填写 |

`server` 是域名时，由当前网络的 DNS 解析，这次查询不经过代理。需要改用其他 DNS 服务器时，见[解析节点的域名](../dns/rules.md#解析节点的域名)。

## 上一跳

<!-- fields:node:vmess@detour -->

### `detour`

可选，字符串。

连接节点时使用的上一跳。

<!-- /fields -->

填写另一个节点的名字之后，Rivulet 先连接上一跳，再经由它连接本节点。本节点的域名也由上一跳解析。`detour` 只能填写节点或 `direct`，不能填写组，也不能形成循环。

```jsonc
"nodes": [
  { "name": "中转", "type": "snell", "server": "relay.example.org:443", "version": 6, "psk": "<至少 12 位的密钥>" },
  { "name": "东京", "type": "trojan", "server": "tokyo.example.org:443", "password": "<密码>", "detour": "中转" }
]
```

直连、拦截、Hysteria2、TUIC 和 Tsubasa 不支持上一跳。Naive、TrustTunnel 和 MASQUE 只在使用 HTTP/2 时支持。

## TLS

`tls` 设置怎样与服务器建立加密连接。Trojan、Naive、AnyTLS、Hysteria2、TUIC、TrustTunnel 和 MASQUE 始终使用 TLS，通常不需要填写。VLESS、VMess 和 HTTP 默认不使用，需要将 `tls.enabled` 设为 `true`。

默认校验服务器的证书。服务器使用自签证书或自建 CA 时，应当用 `tls.certificate` 或 `tls.certificate_path` 添加信任，不必关闭校验。`server` 填写 IP 时，通常需要将 `tls.server_name` 设为证书中的域名。

<!-- fields:node:vmess@tls. -->

### `tls.certificate`

可选，字符串或其数组。

额外信任的 CA 证书，内容为 PEM，可以是一个字符串或按行拆分的数组。用于自签证书或自建 CA。

### `tls.certificate_path`

可选，字符串。

额外信任的 CA 证书文件，格式为 PEM。相对路径以配置文件所在目录为基准。文件改动后自动重新加载。

### `tls.enabled`

可选，布尔值，默认 `false`。

是否启用 TLS。

### `tls.insecure`

可选，布尔值，默认 `false`。

不校验服务器证书。启用后无法识别冒充的服务器。

### `tls.server_name`

可选，字符串。

TLS 的服务器名，用于 SNI 和校验证书，默认取 `server` 的主机名。

<!-- /fields -->
