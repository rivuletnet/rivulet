# DNS 服务器

`dns.servers` 声明可以使用的 DNS 服务器。没有特殊需要时不必填写，见[默认的回答方式](index.md#默认的回答方式)。

```jsonc
"servers": [
  { "name": "加密", "type": "doh", "server": "dns.example.org" },
  { "name": "公司", "type": "udp", "server": "10.0.0.53" }
]
```

| `type` | 从哪里得到回答 |
| --- | --- |
| `udp`、`tcp` | 普通 DNS |
| `dot`、`doh` | 加密 DNS，即 DNS over TLS 和 DNS over HTTPS |
| `system` | 当前网络的 DNS |
| `group` | 同时询问多个服务器，选用合格的回答 |
| `fakeip` | 分配虚拟地址 |
| `tailscale` | Tailscale 的 MagicDNS |

每个服务器的缓存相互独立。修改配置时，只清除有改动的服务器的缓存。

## 普通和加密 DNS

`server` 是域名时，默认由当前网络的 DNS 解析。可以用 `bootstrap` 直接给出 IP，或指定另一个服务器来解析它。

查询默认按规则选择去向。设置 `detour` 时，经指定的出口发送，服务器的域名也由该出口解析，因此不能同时设置 `bootstrap`。

<!-- fields:dns_server:udp,tcp,dot,doh -->

### `name`

必填，字符串。

名字，供规则、`detour`、组和命令行等引用。

### `type`

必填，取值为 `udp`、`tcp`、`dot`、`doh`。

### `server`

必填，字符串。

服务器地址，IP 或域名。填写域名时，默认由当前网络的 DNS 解析，经过代理时由代理解析。

### `bootstrap`

可选，字符串或其数组。

服务器域名对应的 IP 列表，或用来解析该域名的另一个 DNS 服务器。`server` 为 IP 或填写了 `detour` 时不能使用。

### `cache`

可选，对象。

该服务器的缓存设置，各服务器的缓存相互独立。

### `client_subnet`

可选，字符串。

随查询发送的客户端地址段（ECS），可以是 IP 或地址段。

### `detour`

可选，字符串。

连接服务器时使用的去向。省略时按规则选择，解析节点域名时直连。

### `port`

- 用于 `udp`、`tcp`：可选，整数，默认 `53`。
- 用于 `dot`：可选，整数，默认 `853`。
- 用于 `doh`：可选，整数，默认 `443`。

服务器端口。

### `timeout`

可选，字符串，默认 `5s`。

单次查询的期限，例如 `500ms` 或 `5s`。

### `tls`

可选，对象。只用于 `dot`、`doh`。

TLS 设置，固定使用 Chrome 的 TLS 指纹。

#### `tls.certificate`

可选，字符串。只用于 `dot`、`doh`。

额外信任的 CA 证书，内容为 PEM，用于自建的服务器。

#### `tls.server_name`

可选，字符串。只用于 `dot`、`doh`。

TLS 的服务器名，默认取 `server`。

### `path`

可选，字符串，默认 `/dns-query`。只用于 `doh`。

请求路径。

<!-- /fields -->

## 当前网络的 DNS

`system` 按顺序询问系统当前使用的服务器。

Linux 使用 systemd-resolved 时，VPN 或公司网络可以为网卡指定域名，这些域名及其子域名只询问该网卡的服务器：

- 多个域名同时符合时，使用最长的一个。
- 这些服务器都没有应答时查询失败，不改用其他服务器。
- 连接或断开 VPN 后自动更新。
- 查询使用普通 DNS，不使用网卡上另外设置的 DNS over TLS。

`resolvectl status` 可以查看每块网卡的域名和服务器。其他系统只使用默认服务器，公司内网的后缀需要另写 [DNS 规则](rules.md)。

<!-- fields:dns_server:system@!name,type -->

### `cache`

可选，对象。

该服务器的缓存设置，各服务器的缓存相互独立。

### `client_subnet`

可选，字符串。

随查询发送的客户端地址段（ECS），可以是 IP 或地址段。

### `detour`

可选，字符串。

发送查询时使用的去向，默认直连。

### `timeout`

可选，字符串，默认 `5s`。

单次查询的期限，例如 `500ms` 或 `5s`。

<!-- /fields -->

## 服务器组

`group` 同时询问 `servers` 中的全部服务器，使用最先通过检查的回答。

`accept` 规定回答需要满足的 IP 条件：`all_ips` 要求全部地址符合，`any_ip` 要求至少一个地址符合。不含地址的回答视为通过。没有回答通过时，改用 `otherwise` 指定的服务器。

超时、SERVFAIL 和 REFUSED 视为失败。局域网设备的域名通常解析为私有地址，`accept` 排除私有地址时，应先用 DNS 规则将这些域名交给局域网的 DNS。

FakeIP 服务器不能作为组的成员，也不能用作 `bootstrap`。

<!-- fields:dns_server:group@!name,type -->

### `servers`

必填，字符串数组。

同时询问的服务器。

### `accept`

可选，对象。

回答需要满足的条件，只能填写 `all_ips` 或 `any_ip` 中的一项。不含地址的回答视为通过。

#### `accept.all_ips`

可选，对象。

全部地址都需要满足的条件。

#### `accept.any_ip`

可选，对象。

至少一个地址需要满足的条件。

### `cache`

可选，对象。

该服务器的缓存设置，各服务器的缓存相互独立。

### `fail_on_nxdomain`

可选，布尔值，默认 `false`。

将域名不存在（NXDOMAIN）视为失败，默认视为有效的回答。

### `otherwise`

可选，字符串。

没有回答通过检查时改用的服务器，也可以是另一个组。

### `speculative`

可选，布尔值，默认 `true`。

提前询问 `otherwise` 指定的服务器，以减少改用时的等待。

<!-- /fields -->

### 回答的条件

`all_ips` 和 `any_ip` 中可以使用以下条件：

<!-- fields:ip_condition -->

### `all`

对象数组。

一组条件，需要全部成立。

### `any`

对象数组。

一组条件，任意一个成立即可。

### `ip_cidr`

字符串或其数组。

地址属于该地址段。

### `ip_is_private`

布尔值。

地址是否为私有地址。

### `not`

对象。

一个条件，不成立时匹配。

### `rule_set`

字符串或其数组。

规则集的名字，只使用其中的 IP 条目。

<!-- /fields -->

## MagicDNS

配置 [Tailscale 端点](../endpoints/tailscale.md)后，tailnet 中的设备名、拆分 DNS 的后缀和 tailnet 地址的反向解析自动可用，不需要声明服务器。只有需要允许短名字，或者将其他名字转发给 tailnet 的默认服务器时，才声明 `tailscale` 类型的服务器。

同一端点声明了多个服务器时，自动处理使用第一个。上游服务器支持普通 DNS 和 DNS over HTTPS。

<!-- fields:dns_server:tailscale@!name,type -->

### `endpoint`

必填，字符串。

Tailscale 端点的名字。

### `accept_default_resolvers`

可选，布尔值，默认 `false`。

将 tailnet 以外的域名转发给 tailnet 的默认 DNS 服务器。关闭时，这些域名回答 NXDOMAIN。

### `accept_search_domain`

可选，布尔值，默认 `false`。

允许使用不带域名后缀的短名字，按控制服务器下发的搜索域补全。

### `detour`

可选，字符串。

上游服务器不在 tailnet 中时，发送查询使用的去向。

<!-- /fields -->

## FakeIP

`fakeip` 为每个域名分配一个虚拟地址，连接到达时换回原域名并交给出口。没有写 `servers` 时，内核自动使用虚拟地址，不需要声明。

- 虚拟地址只用于回答应用的查询。来源为 `route` 或 `outbound` 的查询需要真实地址，会跳过指向 FakeIP 的规则。
- `inet4_range` 或 `inet6_range` 设为 `null` 时，对应类型的查询得到空应答。
- 写明 `fakeip` 服务器时，对应关系保存在本机，重启后继续有效，最多同时保留 65536 个域名，超出后淘汰较早的域名。自动使用虚拟地址时，对应关系只保存在内存中，内核重启后重新分配，应用仍在使用的旧地址可能无法连接。
- 路由器等上级网络也可能以虚拟地址回答查询。没有写 `servers` 时，直连域名得到的地址如果落在本机的虚拟地址段内，应用收到的是本机分配的虚拟地址，连接时再向上级网络解析。
- 应用使用的虚拟地址没有对应的域名时，连接被拒绝，原因是 `route.fakeip_unmapped`。

自动使用的虚拟地址段避开本机已有的网段，IPv4 和 IPv6 分别按以下顺序选择第一个空闲的段：

| 地址族 | 候选顺序 |
| --- | --- |
| IPv4 | `198.18.0.0/15`、`10.252.0.0/15`、`172.28.0.0/15`、`10.248.0.0/15` |
| IPv6 | `2001:2::/48`、`fd31:7269:7601::/48`、`fd5b:8ac3:1401::/48`、`fda7:22c4:9b01::/48` |

候选段全部被占用时，对应类型的查询得到空应答。手动指定的地址段不会自动更换，与本机网段重叠时，`rivulet config check` 给出提示。

在 macOS 和 Linux 上关闭接管后，系统的 DNS 和路由立即恢复。为使仍然记着虚拟地址的应用继续工作，虚拟地址段会保留一分钟，期间的连接解析后直连。如果当前网络的 DNS 也返回过其中某个地址段的地址，关闭接管时就立即交还该段，以免拦住新解析的连接。

<!-- fields:dns_server:fakeip@!name,type -->

### `inet4_range`

可选，字符串或空值，默认 `198.18.0.0/15`。

IPv4 虚拟地址段，至少包含 8 个地址。`null` 表示不使用 IPv4，不能与 `inet6_range` 同时为 `null`。

### `inet6_range`

可选，字符串或空值，默认 `2001:2::/48`。

IPv6 虚拟地址段，至少包含 8 个地址。`null` 表示不使用 IPv6，不能与 `inet4_range` 同时为 `null`。

### `ttl`

可选，整数，默认 `30`。

回答的有效期（TTL），单位为秒，必须大于零。

<!-- /fields -->

## 缓存

`udp`、`tcp`、`dot`、`doh`、`system` 和 `group` 可以用 `cache` 调整缓存：

<!-- fields:dns_cache -->

### `enabled`

可选，布尔值，默认 `true`。

是否缓存回答。

### `max_stale`

可选，字符串，默认 `24h`。

过期超过该时长的结果不再使用。

### `max_ttl`

可选，整数。

最长的缓存时间，单位为秒，不能小于 `min_ttl`。

### `min_ttl`

可选，整数，默认 `0`。

最短的缓存时间，单位为秒。

### `serve_stale`

可选，布尔值，默认 `true`。

缓存过期后，先返回原有结果，同时在后台更新。

<!-- /fields -->
