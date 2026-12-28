# 完整配置示例

[配置示例](../docs/examples/index.md)列出各份配置的内容和应用方法。

每个示例包含共享配置（`.jsonc`）和配套的本机设置（`.device.json`）。表中「本机」指与该共享配置配对的文件。远程节点、订阅、规则集和解析器使用示例地址，运行前须替换为实际地址和凭据。

| 示例与本机设置 | 适用场景 | 功能及参考 |
| --- | --- | --- |
| [split-routing](split-routing.jsonc) · [本机](split-routing.device.json) | 同时使用节点订阅、自建节点和 Tailscale 的桌面设备 | 国内域名和地址规则集直连，QUIC 拦截，Snell 承载其余代理 UDP；支持全局和直连模式。TUN 劫持的 DNS 随去向回答。[组](../docs/reference/config/groups.md) · [规则集](../docs/reference/config/rule-sets.md) |
| [managed](managed.jsonc) · [本机](managed.device.json) | 提供方维护整份配置，使用者只管理本机代理端口 | 共享文件只指定托管地址，本机监听回环端口 7488。[托管](../docs/reference/config/managed.md) |
| [own-dns](own-dns.jsonc) · [本机](own-dns.device.json) | 需要自行指定解析器及其出口的设备 | 国内域名和节点拨号使用直连 DoH，局域网使用当前网络 DNS，tailnet 使用 MagicDNS，其他查询经代理使用 DoT。国内 DoH 的 IP 和 TLS 名称须配套替换。[DNS 规则](../docs/reference/config/dns/rules.md) · [MagicDNS](../docs/reference/config/dns/servers.md) |
| [wireguard](wireguard.jsonc) · [本机](wireguard.device.json) | 通过回环代理端口访问办公室网段 | 只把指定网段送往 WireGuard 对端。对端公钥、两端地址和本机私钥均为占位值，应替换为隧道运营方分配的参数。[WireGuard 端点](../docs/reference/config/endpoints/wireguard.md) |
| [lan-gateway](lan-gateway.jsonc) · [本机](lan-gateway.device.json) | 向局域网客户端提供带认证的 HTTP 和 SOCKS5 代理 | mixed 入站绑定指定的局域网地址，流量经 HTTPS 上游转发。将监听地址换成本机局域网地址，分别设置局域网密码和上游凭据。[入站](../docs/reference/listeners.md) |
| [minimal](minimal.jsonc) · [本机](minimal.device.json) | 验证本机代理端口 | 回环 mixed 入站与直连出站。[本机设置](../docs/reference/device.md) |
| [selector](selector.jsonc) · [本机](selector.device.json) | 练习手选成员和规则匹配 | 手选组、带认证的入站、远程规则集和随附的[本地规则集](rules/blocked.json)。[组](../docs/reference/config/groups.md) |
| [daily](daily.jsonc) · [本机](daily.device.json) | 仅有自建节点，无需订阅或下载规则集 | 用 `.cn` 后缀直连，Naive 与 Snell 分担 TCP 和 UDP，同时启用 TUN 和本机面板。面板密码哈希用 `rivulet passwd` 生成。[本机设置](../docs/reference/device.md) |

## 检查与使用

在仓库根目录，以 `managed` 为例，将本机设置复制到一个新的状态目录，再对两份文件做离线检查。其他示例将两条命令中的示例名一并替换。`selector` 的本地规则集按共享配置所在目录查找。

```sh
state_dir=$(mktemp -d)
install -m 600 examples/managed.device.json "$state_dir/device.jsonc"
rivulet --state-dir "$state_dir" config check examples/managed.jsonc
```

检查通过后，用同一状态目录和配置路径执行 `rivulet run`。对已运行的实例，可用 `rivulet device set <本机设置文件>` 更新本机设置。桌面 TUN 接管需要系统网络权限；示例中的 Tailscale 端点首次使用时执行 `rivulet tailscale login` 并完成设备登录。[命令行](../docs/reference/cli.md)
