# 匹配条件

条件描述连接的目标、来源、应用和当前所在的网络。同一条规则中的不同条件需要全部成立，一个条件填写多个值时任意一个匹配即可。

```jsonc
{ "domain_suffix": ["example.org", "example.net"], "port": 443, "to": "direct" }
```

本页按类别说明每个条件的含义，以及所需的信息从哪里来。全部类别的概览见[可以按什么分流](index.md#可以按什么分流)。[DNS 规则](../dns/rules.md#条件)可以使用其中的大部分条件。

## 域名

按目标的域名匹配，不区分大小写，不需要解析。这是最常用的条件，应当写在 IP 条件之前。

<!-- fields:route_condition@domain,domain_suffix,domain_keyword,domain_wildcard,domain_regex -->

### `domain`

字符串或其数组。

与该域名完全相同。

### `domain_suffix`

字符串或其数组。

该域名及其子域名。`example.com` 匹配自身和 `a.example.com`，不匹配 `badexample.com`。写成 `.example.com` 时含义相同。

### `domain_keyword`

字符串或其数组。

域名中包含该文字。

### `domain_wildcard`

字符串或其数组。

域名匹配该通配符。`*` 匹配任意数量的字符，包括点，`?` 匹配一个字符。

### `domain_regex`

字符串或其数组。

域名匹配该正则表达式，只接受 Go 和 Rust 共同支持的写法。

<!-- /fields -->

### 域名从哪里来

经虚拟网卡进入的连接只有目标地址，内核按以下顺序取得域名：

1. **连接自带的域名。** 使用代理端口或系统代理的应用通常直接给出域名。
2. **虚拟地址。** 应用查询域名时得到的虚拟地址只对应一个域名，连接到达时换回原域名。
3. **回答过的查询。** 应用得到的是真实地址时，由地址找回此前查询的域名。
4. **第一段数据。** 前面都没有结果，而规则确实需要域名时，读取应用发送的第一段数据，从 TLS 的服务器名、HTTP 的 `Host` 或 QUIC 握手中识别。只用于经虚拟网卡进入的连接：TCP 不限端口，最多等待 300 毫秒；QUIC 只识别 443 端口。

多个网站可能使用同一个地址，此时第 3 步会得到几个候选的域名。它们对规则的结论相同时，直接采用这一结论；结论不同时，才继续读取第一段数据。

读取第一段数据之前，内核必须先应答应用，因此应用会先看到连接成功，之后才可能发现目标不通。使用虚拟网卡时保持 [DNS 由 Rivulet 回答](../../device.md#虚拟网卡)，可以减少这种情况。浏览器自行使用加密 DNS 时，内核没有查询记录，只能依靠第一段数据。

始终没有取得域名时，全部域名条件不成立。

## IP 地址

按目标的地址匹配。目标是域名时默认不解析，条件不成立。需要解析时，在规则中写 `"resolve": true`，见[规则和 DNS](index.md#规则和-dns)。规则集中的 IP 条目同样如此。

<!-- fields:route_condition@ip_cidr,ip_is_private -->

### `ip_cidr`

字符串或其数组。

目标 IP 属于该地址段，也可以填写单个 IP。目标是域名时，结果取决于规则的 `resolve`。

### `ip_is_private`

布尔值。

目标是否为私有地址。

<!-- /fields -->

`ip_is_private` 可以指定局域网目标。要改变 Tailscale 子网的去向，请明确写出 `ip_cidr` 或 `preferred_by`。

私有地址指 `10.0.0.0/8`、`172.16.0.0/12`、`192.168.0.0/16` 和 `fc00::/7`，不包括回环地址、链路本地地址和 Tailscale 使用的 `100.64.0.0/10`。

## 端口和协议

`network` 是传输协议，`protocol` 是应用使用的协议，两者可以一起使用。

<!-- fields:route_condition@network,port,port_range,protocol,ip_protocol -->

### `network`

取值为 `tcp`、`udp`、`icmp`，或它们的数组。

传输协议。

### `port`

整数或其数组。

目标端口。

### `port_range`

字符串或其数组。

目标端口的范围，包含两端，格式为 `"起:止"`。可以省略其中一端，例如 `":1024"` 或 `"8000:"`。

### `protocol`

数组，元素为 `tls`、`http`、`quic`、`bittorrent`、`dns`、`stun`。

从连接的第一段数据中识别的应用协议。

### `ip_protocol`

字符串、整数，或它们的数组。

IP 协议，填写名称或协议号，例如 `tcp`、`udp`、`icmp`、`icmpv6`、`gre`、`esp` 或 `sctp`。IPv6 的 ping 属于 `icmpv6`。

<!-- /fields -->

`network` 为 `icmp` 时匹配 IPv4 和 IPv6 的 ping。GRE、ESP 等协议不匹配任何 `network`，只能用 `ip_protocol` 指定，代理端口不接受它们，也不接受 ping。

### 识别应用协议

`protocol` 根据应用发送的第一段数据判断，不限端口。例如拦截 QUIC，使应用改用 TCP：

```jsonc
{ "network": "udp", "protocol": ["quic"], "action": "reject" }
```

| 值 | TCP | UDP |
| --- | --- | --- |
| `tls` | TLS 握手，包括 HTTPS | 不识别 |
| `http` | HTTP/1.x 的明文请求 | 不识别 |
| `quic` | 不识别 | QUIC 第 1 版和第 2 版，包括 HTTP/3 |
| `bittorrent` | 对等连接的握手 | uTP 和 DHT |
| `dns` | DNS 查询 | DNS 查询 |
| `stun` | STUN 消息 | STUN 消息，常见于语音和视频通话 |

内核先判断规则的其他条件，仍然需要应用协议才能得出结论时才读取数据，TCP 最多等待 300 毫秒，UDP 只看发往该目标的第一个数据包。由服务器先发送数据的协议（如 SSH、SMTP）会等满这段时间，因此应当同时写明端口等条件。经代理端口进入的连接需要识别时，内核会先回答连接成功。

数据不足以判断，或者不属于上面任何一种时，条件不成立。

## 程序和应用

按发起连接的应用匹配。各平台能够识别的内容不同：

| 平台 | 可用的条件 |
| --- | --- |
| macOS | `package_name`（应用的标识，如 `com.apple.Safari`）、`process_name`、`process_path` |
| Windows | `process_name`（含 `.exe`）、`process_path`，不区分大小写 |
| Linux | `process_name`、`process_path` |
| Android | `package_name` |
| iOS | 不支持，条件始终不成立 |

<!-- fields:route_condition@package_name,process_name,process_path -->

### `package_name`

字符串数组。

发起连接的应用的标识，区分大小写。Android 上是包名，macOS 上是 Bundle ID，其他系统不支持。

### `process_name`

字符串数组。

发起连接的程序的文件名，区分大小写，Windows 除外。只对电脑有效。

### `process_path`

字符串数组。

发起连接的程序的完整路径，区分大小写，Windows 除外。只对电脑有效。

<!-- /fields -->

macOS 上应优先使用 `package_name`，它包含应用的辅助进程，以及系统代为加载网页的进程。`process_name` 只匹配实际联网的进程，因此 `com.apple.WebKit.Networking` 会命中所有使用系统网页组件的应用。

同一份配置用在多个平台时，可以在 `any` 中分别写出各平台的标识。

### 怎样识别应用

内核根据连接使用的端口，向系统查询它属于哪个进程。只有规则需要时才查询，同一条连接只查一次，最多等待 250 毫秒。以下情况无法识别：

- 连接来自局域网或 Tailscale 中的其他设备。只能识别本机经虚拟网卡或回环代理端口进入的连接。
- 权限不足，查不到其他用户或系统的进程。
- 连接已经结束，或者查询超时。
- Android 上多个应用共用一个身份。
- ping 和其他 IP 协议。

无法识别时条件不成立，写在 `not` 中也不成立。

Android 还可以指定哪些应用进入 VPN。没有进入的应用完全不经过 Rivulet，与这里的条件不同，见[选择进入 VPN 的应用](../../../guide/capture.md#选择进入-vpn-的应用)。

## 当前网络

按设备此刻所在的网络匹配，与表示传输协议的 `network` 无关。更换网络后，新的连接按新网络匹配，已有连接不受影响。

```jsonc
{ "wifi_ssid": "Office", "domain_suffix": "corp.example.org", "to": "direct" }
```

<!-- fields:route_condition@network_type,wifi_ssid -->

### `network_type`

取值为 `wifi`、`wired`、`cellular`、`other`，或它们的数组。

设备当前所在网络的类型：Wi-Fi、有线、移动数据或其他。

### `wifi_ssid`

字符串或其数组。

设备当前所在 Wi-Fi 的名称，需要完全相同，区分大小写。

<!-- /fields -->

macOS 和 Android 需要允许 App 使用定位才能读取 Wi-Fi 名称，Linux 和 iOS 不需要。Windows 客户端读取的 Wi-Fi 名称仅用于显示，内核不支持按此名称分流。`network_type` 不需要定位权限。

使用有线或移动数据时，`wifi_ssid` 不成立，写在 `not` 中则成立。读不到名称，或者无法确定当前网络时，两种写法都不成立。

## 来源

按连接来自哪里匹配，主要用于向局域网提供代理，或者其他设备经 Tailscale、WireGuard 使用本机的情况。

<!-- fields:route_condition@inbound,auth_user,source_ip_cidr,source_ip_is_private,source_port,source_port_range -->

### `inbound`

字符串或其数组。

连接进入的监听或端点的名字。

### `auth_user`

字符串或其数组。

客户端在监听端口认证时使用的用户名。

### `source_ip_cidr`

字符串或其数组。

来源 IP 属于该地址段。

### `source_ip_is_private`

布尔值。

来源是否为私有地址。

### `source_port`

整数或其数组。

来源端口。

### `source_port_range`

字符串或其数组。

来源端口的范围，写法与 `port_range` 相同。

<!-- /fields -->

### 区分局域网中的设备

其他设备通过[监听](../../listeners.md#允许局域网使用)使用本机的代理时，有三种区分方法：

- **来源地址。** `source_ip_cidr` 填写设备在局域网中的地址，应先在路由器中为它固定地址。
- **账号。** 为每台设备或每个人设置不同的用户名，用 `auth_user` 匹配。设备的地址改变时不受影响。
- **监听。** 打开多个端口，用 `inbound` 匹配监听的名字。

经端点进入的连接，`inbound` 是端点的名字，来源是对方在 tailnet 或隧道中的地址。其他设备直接访问本机的服务时不经过规则，见 [Tailscale](../endpoints/tailscale.md#其他设备访问本机) 和 [WireGuard](../endpoints/wireguard.md#其他设备访问本机)。

本机应用的来源是虚拟网卡的地址或回环地址。没有账号的连接，`auth_user` 不成立。

## 规则集和端点

<!-- fields:route_condition@rule_set,preferred_by -->

### `rule_set`

字符串或其数组。

规则集的名字，匹配其中的内容即成立。

### `preferred_by`

字符串或其数组。

端点的名字，目标属于其负责的范围时成立。Tailscale 端点负责其他设备的地址和 MagicDNS 名字，以及已接受的子网。

<!-- /fields -->

规则集不限于域名和地址，还可以包含端口、传输协议和应用等条件，各种格式支持的内容见[规则集](../rule-sets.md#可以包含的条件)。

对于局域网和 Tailscale 目标，只有拦截规则（`"action": "reject"`，包括 `drop`，或 `"to": "block"`）能用规则集写明目标。集合中必须有条目按原始地址或名字命中，只有端口、进程等条件命中的条目不算。把包含 `100.64.0.0/10` 的规则集指向 `direct`，不会改变 Tailscale 设备的去向。

`preferred_by` 只对 Tailscale 端点有意义，范围随设备和子网的增减自动更新。WireGuard 端点没有自动的范围，应直接写明 `ip_cidr`。可以同时限定端口、应用等条件，未命中的连接仍按默认去向处理，见[限制自动选路](../endpoints/tailscale.md#限制自动选路)。

## 模式

<!-- fields:route_condition@mode -->

### `mode`

字符串或其数组。

当前的模式，默认为 `rule`，用 `rivulet mode <模式>` 切换。

<!-- /fields -->

## 组合条件

默认的「全部成立」不能满足需要时，用以下条件组合。它们可以互相嵌套，其中只能写条件，不能写 `to` 等处理方式。

```jsonc
{
  "all": [
    { "rule_set": "国内域名" },
    { "not": { "domain_suffix": "example.org" } }
  ],
  "to": "direct"
}
```

<!-- fields:route_condition@all,any,not -->

### `all`

对象数组。

一组条件，需要全部成立。

### `any`

对象数组。

一组条件，任意一个成立即可。

### `not`

对象。

一个条件，不成立时匹配。

<!-- /fields -->

`any` 和 `not` 也可以与普通条件写在同一条规则中，彼此仍是「全部成立」的关系。下面的规则匹配一个应用发往指定网站或指定网段的连接：

```jsonc
{
  "package_name": ["com.example.app"],
  "any": [{ "domain_suffix": "example.org" }, { "ip_cidr": "203.0.113.0/24" }],
  "to": "香港"
}
```

## 无法判断时

缺少信息时，条件一律不成立，规则继续向下检查。放在 `not` 中的结果分两种：

| 情况 | 条件 | 放在 `not` 中 |
| --- | --- | --- |
| 无法识别应用 | 不成立 | 不成立 |
| 读不到 Wi-Fi 名称，或者不知道当前网络 | 不成立 | 不成立 |
| 一个地址对应多个域名，结论不同，又无法进一步识别 | 不成立 | 不成立 |
| 没有取得域名 | 不成立 | 成立 |
| 目标是域名，没有解析或解析失败，IP 条件 | 不成立 | 成立 |
| 认不出应用协议 | 不成立 | 成立 |
| 没有账号 | 不成立 | 成立 |

前三种情况下，内核知道答案存在，只是无法得到，按「不是」处理可能造成错误的分流。后四种视为目标没有相应的特征。

使用 `not` 时应特别注意 IP 条件。`{ "not": { "rule_set": "国内地址" }, "to": "代理" }` 没有写 `resolve`，会命中全部以域名访问的目标，包括国内的网站。

无法判断的条件放在 `any` 中时，其他条件成立即可命中。
