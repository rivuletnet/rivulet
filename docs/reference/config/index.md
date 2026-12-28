# 配置

配置是一个文本文件，写明有哪些节点，以及哪些连接交给它们。文件格式是 JSONC，即允许注释和末尾逗号的 JSON。使用提供方给出的整份配置时，不需要自己编写。

以下是一份可以使用的配置：

```jsonc
{
  "nodes": [
    { "name": "东京", "type": "trojan", "server": "proxy.example.org:443", "password": "<密码>" }
  ],
  "groups": [
    { "name": "代理", "members": ["东京", "direct"] }
  ],
  "rules": [
    { "domain_suffix": "example.org", "to": "direct" }
  ],
  "final": "代理"
}
```

## 怎样读这份配置

- `nodes` 声明代理服务器。这里只有一个，名为「东京」，使用 Trojan 协议。
- `groups` 把节点放在一起供选择。「代理」组可以在「东京」和直连之间切换，切换在 App 中进行，不需要修改文件。
- `rules` 从上到下匹配。`example.org` 和它的子域名直接连接。
- `final` 是其余全部连接的去向，这里交给「代理」组。

配置没有提到 DNS、局域网和虚拟网卡，这些由内核按[默认行为](#默认行为)处理。

## 组成部分

顶层可以使用以下字段。除 `final` 外都可以省略，书写的先后不影响结果，只有 `rules` 内部的顺序有意义。

| 字段 | 内容 |
| --- | --- |
| `nodes` | [节点](nodes/index.md)，即代理服务器 |
| `subscriptions` | [节点订阅](subscriptions.md)，从地址或文件取得节点 |
| `groups` | [组](groups.md)，从多个节点中选择一个 |
| `endpoints` | [端点](endpoints/index.md)，即 Tailscale 和 WireGuard 网络 |
| `rules` | [规则](rules/index.md)，决定连接的去向 |
| `rule_sets` | [规则集](rule-sets.md)，供规则引用的域名和地址列表 |
| `final` | [最终去向](rules/index.md#最终去向)，用于没有规则命中的连接 |
| `dns` | [DNS](dns/index.md)，决定域名查询由谁回答 |
| `latency_test` | [测速](latency-test.md)的地址和期限 |
| `managed` | [托管配置](managed.md)，整份内容由提供方维护 |
| `follow` | [跟随另一台设备](managed.md#跟随另一台设备)的配置 |
| `$schema` | JSON Schema 的路径，供编辑器补全字段，内核不读取。文件由 `rivulet config schema` 输出 |

节点、组、端点和订阅共用一套名字，不能重名。文件中的相对路径以配置文件所在目录为基准。不认识的字段会报错，不会被忽略。

监听端口、接管方式和密钥不写在这里，见[本机设置](../device.md)。

## 使用提供方的内容

提供方给出的地址有两种用法，区别在于规则由谁维护：

- **[节点订阅](subscriptions.md)**：只取得节点，规则和组由自己编写。
- **[托管配置](managed.md)**：节点、组、规则和 DNS 全部使用提供方的内容，并随之更新。第一次修改提供方的规则时，配置转为自行维护，规则不再更新，节点照常更新。

在 App 中粘贴地址时，内容带有规则的按托管配置导入，只有节点的加为订阅。Clash、sing-box 和 Surge 的配置见[从其他软件导入](../../guide/import.md)。

## 默认行为

以下各项没有写明时由内核决定，写明之后以写明的为准。`rivulet config facts` 列出每一项的有效值和来源。

| 项目 | 默认行为 | 如何改变 |
| --- | --- | --- |
| 局域网 | 私有地址、链路本地地址和 `.lan`、`.local`、`.home.arpa` 名字直连，全局模式同样有效 | 用地址或域名条件指定目标，可同时限定端口等条件 |
| Tailscale | 其他设备的地址、名字和已接受的子网交给对应的端点 | 在规则中写明范围，或使用 `preferred_by` |
| 应用的 DNS 查询 | 直连返回真实地址，代理返回虚拟地址，拦截返回空应答 | 写明 [`dns.servers`](dns/servers.md) |
| 节点的域名 | 由当前网络的 DNS 解析，经其他节点连接时交给上一跳 | 写一条 `origin` 为 `outbound` 的 [DNS 规则](dns/rules.md) |
| 内核自身的下载 | 按规则选择去向，失败时直连重试一次 | 写明 `download_detour` |
| 组的 UDP | 另选支持 UDP 的成员时不会自动改为直连。没有可用成员时拒绝连接 | 选择支持 UDP 的成员，或选择 `block` |
| 虚拟网卡的地址 | 为 IPv4 和 IPv6 各选一个空闲的地址段 | 本机设置的 `tun.address` |

局域网和 Tailscale 只检查[写明当前目标的规则](rules/index.md#匹配顺序)。没有命中时仍按上表处理，不使用 `final` 或 `dns.final`。

## 检查和应用

在 App 的「配置」中可以直接编辑，保存前会检查内容。使用命令行时：

| 命令 | 作用 |
| --- | --- |
| `rivulet config check 文件` | 检查语法、引用和依赖，不下载远程内容 |
| `rivulet config plan 文件` | 列出应用之后会改变的设置和受影响的连接 |
| `rivulet config apply 文件` | 应用 |
| `rivulet why -v <目标>` | 逐条说明一个目标为什么这样走 |

应用配置不需要重启，没有改动的部分不受影响，任何一处失败时原配置继续运行。每份配置保留最近 20 个版本，可以[退回](../../guide/changes.md#历史和退回)。没有把握的修改可以作为[临时修改](../../guide/changes.md#临时修改)，到期自动撤销。

## 完整的例子

[配置示例](../../examples/index.md)提供了可以直接改用的文件，包括国内网站直连、按地区建立组和自行指定 DNS。名词的含义见[术语表](../../glossary.md)。
