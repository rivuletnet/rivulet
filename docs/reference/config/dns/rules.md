# DNS 规则

DNS 规则决定一次查询由哪个服务器回答，或者拦截它。与[路由规则](../rules/index.md)一样从上到下匹配，第一条命中的规则生效，没有规则命中时，局域网和 MagicDNS 名字由各自的默认解析器回答，其余查询使用 `dns.final`。

```jsonc
"dns": {
  "servers": [
    { "name": "本机网络", "type": "system" },
    { "name": "公司", "type": "udp", "server": "10.0.0.53" }
  ],
  "rules": [
    { "domain_suffix": "corp.example.org", "server": "公司" }
  ],
  "final": "本机网络"
}
```

这份设置将公司内网的域名交给公司的服务器，其余由当前网络的 DNS 回答。

## 条件

可以使用路由规则的大部分[匹配条件](../rules/conditions.md)。常用的有域名、规则集、当前网络（`network_type`、`wifi_ssid`）、模式，以及查询来自哪台设备或哪个监听（`source_ip_cidr`、`inbound`）。例如公司的服务器只在公司的 Wi-Fi 下可用时：

```jsonc
{ "wifi_ssid": "Office", "domain_suffix": "corp.example.org", "server": "公司" }
```

以下条件的作用与路由规则不同：

- 不支持 `protocol`、`process_name`、`process_path` 和 `package_name`，因为查询不说明它来自哪个应用。
- `ip_cidr`、`ip_is_private` 和规则集中的 IP 条目不成立，因为此时还没有地址，写 `"resolve": true` 也不起作用。需要按得到的地址选择服务器时，使用[服务器组](servers.md#服务器组)的 `accept`。
- 应用的查询没有后续连接的端口，按目标端口编写的规则不会命中。对应用的查询，`network` 指查询本身使用 UDP 还是 TCP。
- `preferred_by` 还可以填写 `tailscale` 类型的服务器，匹配它负责的全部名字，包括拆分 DNS 的后缀。

另外增加以下两个条件：

<!-- fields:dns_condition@query_type,origin -->

### `query_type`

字符串、整数，或它们的数组。

查询的记录类型，填写名称或编号，例如 `A`、`AAAA` 或 `HTTPS`。

### `origin`

取值为 `hijack`、`route`、`outbound`，或它们的数组。

查询的来源。`hijack` 是应用的查询，`route` 是路由规则需要的解析，`outbound` 是连接节点或直连目标时的解析。

<!-- /fields -->

`origin` 的含义如下：

| 值 | 查询来自 |
| --- | --- |
| `hijack` | 应用，经虚拟网卡或 DNS 监听到达 |
| `route` | 路由规则，为判断 IP 条件而进行的解析 |
| `outbound` | 出口，包括直连的目标和节点自身的域名 |

## 拦截查询

`"action": "reject"` 拦截命中的查询。默认返回 REFUSED，`method` 为 `drop` 时不作应答。例如不让应用取得一个域名的 IPv6 地址：

```jsonc
{ "domain_suffix": "example.org", "query_type": "AAAA", "action": "reject" }
```

拦截查询只影响使用 Rivulet 解析的应用。应用直接连接 IP，或者自行使用加密 DNS 时，需要在[路由规则](../rules/index.md)中拦截连接。没有写 `servers` 时，路由规则拦截的域名已经得到空应答，不需要在这里重复。

## 解析节点的域名

节点和 WireGuard 对端自身的域名默认由当前网络的 DNS 解析，不经过代理。经由其他节点连接的节点，由上一跳负责解析。

只有明确写出 `origin` 的规则会影响这类查询，仅按域名匹配的规则、`dns.hosts` 和 `dns.final` 都不适用：

```jsonc
{ "origin": "outbound", "server": "加密" }
```

所用的服务器必须在连接节点之前就能访问，否则会形成循环依赖。`rivulet dns query 节点域名 --origin outbound` 显示结果。

## 局域网名字

`lan`、`local`、`home.arpa` 及其子域名默认由当前网络的 DNS 回答。MagicDNS 名字和端点负责的拆分 DNS 后缀默认由对应的 Tailscale 端点回答。

对这些名字，内核只检查用域名条件、`preferred_by` 或拦截规则集写明该名字的规则。只写记录类型、模式或来源的规则会跳过。例如，只拦截 `nas.lan` 的 AAAA 查询时，A 查询仍交给当前网络的 DNS，不使用 `dns.final`。

公司内网使用其他后缀时，Linux 可以自动识别，见[当前网络的 DNS](servers.md#当前网络的-dns)，其他系统需要像本页开头的例子一样编写规则。

## 参数

除条件以外，每条规则可以使用以下参数。

<!-- fields:dns_rule@name,action,server,method,resolve,disabled -->

### `name`

可选，字符串。

规则的名字，显示在诊断和统计中。用名字修改规则时，名字不能重复。

### `action`

可选，取值为 `route`、`reject`，默认 `route`。

命中后的处理。`route` 交给 `server`，`reject` 拦截查询。

### `server`

视情况必填，字符串。

回答查询的 DNS 服务器的名字，`action` 为 `route` 时必填。

### `method`

可选，取值为 `refused`、`drop`，默认 `refused`。

拦截方式，只能用于 `reject`。`refused` 返回 REFUSED，`drop` 不作应答。

### `resolve`

可选，布尔值，默认 `false`。

DNS 规则不解析正在查询的域名。无论是否启用，目标 IP 条件始终不成立。

### `disabled`

可选，布尔值，默认 `false`。

停用该规则，但保留在配置中。

<!-- /fields -->
