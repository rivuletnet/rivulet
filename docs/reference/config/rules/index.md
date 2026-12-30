# 规则

规则决定每条连接的去向。`rules` 是一个数组，每一项写明匹配什么连接，以及命中之后怎样处理：

```jsonc
"rules": [
  { "domain": "ads.example.org", "action": "reject" },
  { "domain_suffix": "example.org", "to": "direct" },
  { "network": "udp", "to": "香港" }
],
"final": "东京"
```

规则对每条连接单独判断，TCP、UDP、ping 和其他 IP 协议都是如此。同一个应用的不同连接，或者不同应用访问同一个网站的连接，可以去往不同的地方。一个 UDP 会话访问多个目标时，每个目标也单独判断。

一个多目标 UDP 会话最多保留 4,096 个目标，同时最多为 256 个目标判断路由。等待判断时，每个目标最多暂存 32 个包，整个会话最多暂存 4,096 个包，缓冲区合计不超过 4 MiB。超出限额的新包会被丢弃，已有路由仍可转发。目标数达到上限后，新的目标可以替换最早被拒绝的目标，也可以在已有出站会话空闲关闭后使用腾出的名额。

一条规则由条件和处理方式组成。下面两节分别列出全部的条件和处理方式。

## 可以按什么分流

| 依据 | 能够区分的内容 | 条件 |
| --- | --- | --- |
| 域名 | 一个域名、一个网站的全部子域名、含有某段文字的域名，或者符合通配符、正则表达式的域名 | [`domain`、`domain_suffix`、`domain_keyword`、`domain_wildcard`、`domain_regex`](conditions.md#域名) |
| 目标地址 | 单个 IP、地址段、私有地址 | [`ip_cidr`、`ip_is_private`](conditions.md#ip-地址) |
| 传输协议和端口 | TCP、UDP、ping，GRE、ESP 等其他 IP 协议，单个端口或端口范围 | [`network`、`ip_protocol`、`port`、`port_range`](conditions.md#端口和协议) |
| 应用协议 | TLS、HTTP、QUIC、BitTorrent、DNS、STUN，与端口无关 | [`protocol`](conditions.md#识别应用协议) |
| 应用 | 发起连接的应用或程序，iPhone 和 iPad 除外 | [`package_name`、`process_name`、`process_path`](conditions.md#程序和应用) |
| 当前网络 | Wi-Fi、有线、移动数据，或者某个名称的 Wi-Fi | [`network_type`、`wifi_ssid`](conditions.md#当前网络) |
| 来源 | 局域网中的哪台设备、哪个账号，从哪个监听或端点进入 | [`source_ip_cidr`、`source_ip_is_private`、`source_port`、`source_port_range`、`auth_user`、`inbound`](conditions.md#来源) |
| 规则集 | 单独保存或由他人维护的大量条目，例如某个地区的网站和地址 | [`rule_set`](conditions.md#规则集和端点) |
| 端点的范围 | Tailscale 中的设备和已接受的子网 | [`preferred_by`](conditions.md#规则集和端点) |
| 模式 | 手动切换的状态 | [`mode`](#模式) |

各项信息怎样取得、什么时候无法取得，见[匹配条件](conditions.md)。

### 组合

一个条件填写多个值时，任意一个匹配即可。同一条规则写了多个不同的条件时，需要全部成立。下面的规则匹配公司 Wi-Fi 下发往两个网站之一的 TCP 连接：

```jsonc
{
  "wifi_ssid": "Office",
  "network": "tcp",
  "domain_suffix": ["example.org", "example.net"],
  "to": "direct"
}
```

不同的条件之间没有隐含的「或」。同时写 `domain_suffix` 和 `ip_cidr` 时，两者都符合才算命中。需要「任意一个成立」或「不成立」时，使用 `any` 和 `not`，它们与 `all` 可以互相嵌套，见[组合条件](conditions.md#组合条件)。

### 不能区分的内容

- **网址中的路径和网页内容。** 规则只看到连接，不解密 HTTPS。
- **国家和地区。** 内核没有内置地区数据库，需要引用相应的[规则集](../rule-sets.md)。
- **连接建立之后的变化。** 去向在连接开始时确定，此后不会因为流量大小、速度或持续时间而更换。

另外，规则只对进入 Rivulet 的流量起作用，取决于[接管方式](../../../guide/capture.md)。

## 可以交给谁

| 写法 | 结果 |
| --- | --- |
| `"to": "direct"` | 从本机直接连接 |
| `"to": "节点名"` | 由一个[节点](../nodes/index.md)转发。节点可以再经由[上一跳](../nodes/common.md#上一跳)连接，形成代理链 |
| `"to": "组名"` | 由[组](../groups.md)决定使用哪个成员：手动选择、延迟最低的，或者第一个可用的 |
| `"to": "订阅名"` | 使用[订阅](../subscriptions.md)自动建立的同名组 |
| `"to": "端点名"` | 送入 [Tailscale 或 WireGuard](../endpoints/index.md) 网络，访问其中的设备和子网，或者从它的出口上网 |
| `"action": "reject"` | 拦截，应用立即收到错误。`"to": "block"` 的效果相同，组中也可以放入 `block`，由使用者切换 |
| `"action": "reject"` 和 `"method": "drop"` | 拦截且不作应答，应用要等到超时 |

没有写 DNS 服务器时，按域名拦截从查询开始：经虚拟网卡查询这个域名会得到空应答，应用通常不再发起连接，两种拦截方式此时没有区别。

### UDP 和 ping

规则命中之后，流量能否送达还取决于去向是否支持这种协议：

| 去向 | TCP | UDP | ping | 其他 IP 协议 |
| --- | --- | --- | --- | --- |
| `direct` | 支持 | 支持 | 支持 | 支持，Android 除外 |
| 节点 | 支持 | 由[协议](../nodes/index.md#支持的协议)决定 | 只有 TrustTunnel 和 MASQUE | 不支持 |
| Tailscale、WireGuard | 支持 | 支持 | 支持 | 不支持 |
| 组 | 使用当前成员 | 可以[另选成员](../groups.md#udp)，但不会自动改为直连 | 由当前成员决定 | 由当前成员决定 |

去向不支持时连接被拒绝，不会改为直连，也不会继续检查后面的规则。

各种协议可以分别编写规则。`network` 能够单独指定 TCP、UDP 或 ping，GRE 等其他协议不匹配任何 `network`，需要用 `ip_protocol` 指定。没有写这两个条件的规则对全部协议有效。

## 常见的需求

以下写法可以直接放入 `rules`，其中的名字换成配置中已有的名字。

| 需求 | 规则 |
| --- | --- |
| 一个网站及其子域名直连 | `{ "domain_suffix": "example.org", "to": "direct" }` |
| 某个地区的网站和地址直连 | 两条引用规则集的规则，见[国内网站直连](../../../examples/index.md#国内网站直连) |
| 一个应用固定使用某个节点 | `{ "package_name": ["com.example.app"], "to": "香港" }`，Windows 和 Linux 使用 `process_name` |
| 一个应用除某个网站外都使用代理 | `{ "package_name": ["com.example.app"], "not": { "domain_suffix": "example.org" }, "to": "代理" }` |
| 游戏和语音使用单独的线路 | `{ "network": "udp", "to": "UDP 出口" }`，见[配置示例](../../../examples/index.md#游戏和语音使用单独的节点) |
| 使浏览器放弃 QUIC，改用 TCP | `{ "network": "udp", "protocol": ["quic"], "action": "reject" }` |
| BitTorrent 不经过代理 | `{ "protocol": ["bittorrent"], "to": "direct" }` |
| 在公司的 Wi-Fi 下，内网域名直连 | `{ "wifi_ssid": "Office", "domain_suffix": "corp.example.org", "to": "direct" }` |
| 使用移动数据时，某个网站换一条线路 | `{ "network_type": "cellular", "domain_suffix": "example.org", "to": "香港" }` |
| 局域网中的电视使用另一个节点 | `{ "source_ip_cidr": "192.168.1.20", "to": "香港" }`，先为它打开[监听](../../listeners.md#允许局域网使用) |
| 公司网段经 WireGuard 访问 | `{ "ip_cidr": "10.42.0.0/16", "to": "office" }`，见 [WireGuard](../endpoints/wireguard.md) |
| 一部分网站从 Tailscale 的出口节点上网 | `{ "domain_suffix": "example.org", "to": "家庭网络" }`，见[出口节点](../endpoints/tailscale.md#出口节点) |
| 其他设备以本机为出口节点上网时使用代理 | `{ "inbound": "家庭网络", "to": "香港" }`，见[其他设备访问本机](../endpoints/tailscale.md#其他设备访问本机) |
| 随时切换到全局代理模式 | `{ "mode": "global", "to": "代理" }`，见[模式](#模式) |
| 只在一小时内更换某个网站的线路 | 使用[临时修改](../../../guide/changes.md#临时修改)，到期自动撤销，不写入文件 |

## 匹配顺序

规则从上到下检查，第一条命中的规则决定去向。通常应把范围小的规则写在范围大的前面。`rivulet config check` 会指出能够确定不会命中的规则，判断时包括规则集的内容。

以下两类目标有自己的默认去向，在任何模式下都有效。

- 局域网的私有地址、链路本地地址和 `lan`、`local`、`home.arpa` 及其子域名默认直连。
- [Tailscale 端点](../endpoints/tailscale.md#自动选路)负责的地址和名字默认交给该端点。地址范围重叠时，先按前缀长度和设备所在的网段确定默认去向。

对这两类目标，内核只检查写明当前目标的规则。目标是地址时，按 `ip_cidr`、`preferred_by` 或仅适用于局域网的 `ip_is_private` 判断。目标是名字时，按域名条件或 `preferred_by` 判断。嗅探或反查得到的名字、解析得到的地址都不能代替原始目标。

目标条件本身必须匹配，且不能位于奇数层 `not` 中。`any` 中只有端口或协议匹配时，内核会跳过这条规则。规则集只有在[拦截目标](conditions.md#规则集和端点)时才能单独指定局域网或 Tailscale 目标。

规则的其余条件仍须满足。下面的规则只拦截指定网段的 22 端口。访问同一网段的 80 端口时，连接仍然直连，即使 `final` 是 `block`。

```jsonc
{
  "rules": [{ "ip_cidr": "192.168.1.0/24", "port": 22, "action": "reject" }],
  "final": "block"
}
```

`rivulet config plan --all` 列出默认去向和可能先判断的规则。用 `rivulet why -v 192.168.1.5:22` 可以查看具体目标的匹配结果。

## 最终去向

`final` 指定没有规则命中的连接去往哪里，填写方法与 `to` 相同，可以是节点、组、端点、订阅、`direct` 或 `block`。除了使用[托管配置](../managed.md)或跟随其他设备的情况，它是必填的。

局域网和 Tailscale 的地址及名字没有规则命中时，使用各自的默认去向，不使用 `final`。未指定 DNS 服务器时，应用的 DNS 查询也会按连接去向回答，见[回答查询时的判断](#回答查询时的判断)。

## 规则和 DNS

规则与 DNS 在两处互相影响：规则判断 IP 条件时可能需要解析，内核回答应用的查询时则需要先知道去向。

### 判断规则时的解析

按域名匹配的规则只比较名字，不需要解析。按 IP 匹配的规则需要知道目标的地址：

- 应用直接连接 IP 时，规则立即生效。
- 应用连接域名时，默认不为此解析，IP 条件视为不成立。规则写有 `"resolve": true` 时才先解析，任意一个地址匹配即命中。解析失败时不命中。同一条连接最多解析一次。

解析得到的地址只用来判断规则。连接随后交给节点时，节点收到的仍是域名。

因此域名规则应当写在需要解析的规则之前。已经由域名规则决定去向的连接不需要解析，速度更快，也不会受到解析失败的影响。

### 回答查询时的判断

没有写 `dns.servers` 时，应用查询域名，内核用同一套规则判断去向，直连的回答真实地址，经代理的回答虚拟地址，见[默认的回答方式](../dns/index.md#默认的回答方式)。

查询发生在连接之前，此时只知道域名、查询来自哪里、当前网络和模式，还不知道应用、端口、传输协议和应用协议。依赖后面这些信息的规则在这一步不命中，由其余规则决定怎样回答。连接到达之后，全部规则重新判断，去向以这一次为准。

两次结果可能不同。例如一个域名按其余规则直连，但某个应用的连接按应用规则使用节点。这时应用已经得到真实地址，节点收到的是这个地址，而不是域名。需要由节点解析时，应当为这些域名另写一条域名规则。

## 模式

模式是一个可以随时切换的名字，默认为 `rule`。它本身不改变任何连接，只有写了 `mode` 条件的规则才受它影响。例如把下面的规则放在最前面，切换到 `global` 之后，除局域网和 Tailscale 目标外，其余连接全部交给「代理」：

```jsonc
{ "mode": "global", "to": "代理" }
```

模式的名字可以自定，在 App 中或用 `rivulet mode global` 切换。`mode` 可以与其他条件组合，例如只在 `game` 模式下让 UDP 使用另一条线路。

## 参数

除匹配条件以外，每条规则可以使用以下参数。写上 `name` 便于在连接详情和统计中辨认，`disabled` 用于暂时停用一条规则。

<!-- fields:route_rule@name,action,to,method,resolve,disabled -->

### `name`

可选，字符串。

规则的名字，显示在诊断和统计中。用名字修改规则时，名字不能重复。

### `action`

可选，取值为 `route`、`reject`，默认 `route`。

命中后的处理。`route` 交给 `to`，`reject` 拦截连接。

### `to`

视情况必填，字符串。

连接的去向，`action` 为 `route` 时必填。可以是节点、组、端点或订阅的名字，也可以是 `direct` 或 `block`。

### `method`

可选，取值为 `default`、`drop`，默认 `default`。

拦截方式，只能用于 `reject`。`default` 使应用立即收到错误，`drop` 不作应答。

### `resolve`

可选，布尔值，默认 `false`。

目标是域名时，是否先解析再判断 IP 条件。启用时，任意一个地址匹配即成立。关闭时，IP 条件不成立。

### `disabled`

可选，布尔值，默认 `false`。

停用该规则，但保留在配置中。

<!-- /fields -->

## 查看结果

- 连接详情写明每条连接命中的规则。
- `rivulet why -v <目标>` 逐条说明命中和未命中的原因。它不知道连接来自哪个应用，因此无法判断应用规则，已经发生的连接应[用编号查看](../../../guide/connections.md#为什么走这里)。
- `rivulet rules list` 显示每条规则的命中次数。长期为零的规则可以考虑删除。
- `rivulet rules preview <文件>` 用最近的真实连接试算另一份配置，列出去向会改变的连接。

## 使用限制

- 发往组播和广播地址的数据不经过规则。设备发现（mDNS、SSDP）使用本地网卡。
- macOS、iPhone 和 Android 启用虚拟网卡时，发往当前所在网段的流量由系统直接发出，规则对它不起作用。
- 修改规则之后，新的连接立即使用新规则。已有连接是否断开，见[已有的连接](../../../guide/changes.md#已有的连接)。
