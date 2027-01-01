# 从其他软件导入

Rivulet 可以读取 Clash / mihomo、sing-box 和 Surge 的完整配置，也可以读取节点订阅和分享链接。格式自动识别。

```sh
rivulet config import clash.yaml > 日常.jsonc
rivulet profiles add 日常 --file 日常.jsonc --select
```

第一条命令转换配置，并把逐项报告写到标准错误。第二条命令将结果保存为一份新配置并切换过去。提供方给出的地址可以直接用 `rivulet profiles add <地址>` 导入，在 App 中从「配置」的「导入…」读取地址、文件或粘贴的内容。

## 支持范围

| 来源 | 可以导入 | 会跳过 |
| --- | --- | --- |
| Clash / mihomo | 节点、`proxy-providers`、策略组、规则、`rule-providers`、hosts 和 DNS | 内联提供者、按入站类型匹配的规则、DNS 的 `fallback` |
| sing-box | 节点、`selector`、`urltest`、规则、本地和远程规则集、DNS、FakeIP | 内联规则集、对监听的引用、按 DNS 应答匹配、QUIC DNS |
| Surge | 节点、`policy-path`、常用策略组、规则、`RULE-SET`、`DOMAIN-SET`、DNS 和 `[Host]` | WireGuard 节点、进程通配、HTTP 请求属性、`SUBNET` 的通配符及 `BSSID`、`ROUTER`、脚本和模块 |

Surge 支持的节点类型是 HTTP、SOCKS5、Shadowsocks、Snell、Trojan、VMess、TUIC、AnyTLS 和 Hysteria2。

## 转换规则

- 规则和组成员的顺序、名字尽量保留。名字与内置去向或已有端点冲突时改名，引用随之更新。
- 从文件或粘贴的配置导入时，指定了上一跳的直连节点会转换成只包含该上一跳的手选组。无法转换时会在报告中说明。订阅、托管配置和跟随其他设备的配置会跳过这种节点。
- 没有对应写法的内容逐项跳过，并在报告中列出名字和原因，其余部分照常可用。能够识别条件但去向不可用的规则改为拦截，避免流量走错出口。
- 端口、日志和虚拟网卡等由本机设置决定，不从来源导入。
- `load-balance` 改为自动选择延迟较低的成员，`relay` 改为带 `detour` 的节点，Surge 的 `smart` 改为 `urltest`。
- `GEOIP` 和 `GEOSITE` 改为引用 [MetaCubeX/meta-rules-dat](https://github.com/MetaCubeX/meta-rules-dat) 的在线规则集。来源指定的数据库文件不会读取。按来源地区匹配的规则跳过。
- 浏览器指纹设置不影响导入，使用 TLS 的节点统一采用 Chrome 指纹。来源关闭了证书校验的节点保持关闭，并在节点列表中标出。
- Clash 配置没有 `MATCH` 时，未命中的连接直连，与 mihomo 一致。其他格式找不到可用的最终去向时，未命中的连接被拦截。
- 来源没有写 DNS 时，使用 Rivulet 的[默认方式](../reference/config/dns/index.md)。

导入只转换规则集和订阅的地址，内容在运行时下载。应用之前应核对报告。

## 只有节点的内容

订阅或链接只含节点时，内核另建两个组：「节点选择」包含全部节点，默认使用「自动选择」，即延迟最低的节点。只有一个固定的节点时不建「自动选择」。已有配置时，可以把节点加入已有组或新建的组。

从分享链接导入时，新组名称从「导入的节点」开始，重名时加编号。切换界面语言不影响写入的名称。已有规则或 `final` 指向 `direct` 以外的去向时，导入会保留原有路由。

「自动选择」仅在有连接经过时测速，每轮测试全部节点，最多同时测试 10 个，之后每 10 分钟一轮，30 分钟没有连接时停止。节点数量很多时，可以调大该组的 [`interval`](../reference/config/groups.md)。

## 下载

下载使用的 User-Agent 是 `rivulet/版本 (mihomo compatible)`，提供方通常据此返回带规则的 Clash 配置。需要其他内容时，用 `--user-agent` 指定。

`rivulet config convert` 转换 Rivulet 早期版本的配置，内核启动时也会自动转换。
