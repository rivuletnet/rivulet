# 规则集

规则集把一组条件保存在单独的文件中，由规则用 `rule_set` 条件引用。最常见的内容是域名和地址的列表，也可以包含端口、传输协议和应用。它适合条目很多，或者由他人维护的内容，例如某个地区的网站、广告域名或某项服务使用的地址。

```jsonc
"rule_sets": [
  { "name": "国内域名", "type": "remote", "format": "binary", "url": "https://rules.example.org/cn.srs" }
],
"rules": [
  { "rule_set": "国内域名", "to": "direct" }
]
```

## 格式

可以直接使用 sing-box、mihomo 和 Surge 的规则集文件，`format` 必须与文件一致：

| `format` | 文件 |
| --- | --- |
| `binary` | sing-box 的 `.srs` |
| `source` | sing-box 的 JSON 源文件，第 1 至 5 版 |
| `mihomo-mrs` | mihomo 的 `.mrs` |
| `mihomo-yaml`、`mihomo-text` | mihomo 的 YAML 或文本文件，需要另外填写 `behavior` |
| `surge-domain` | Surge 的域名列表 |

## 可以包含的条件

规则集只包含条件，不包含去向。能够使用的条件由格式决定：

| `format` | 可以包含 |
| --- | --- |
| `source`、`binary` | 域名、后缀、关键词、正则表达式，目标和来源的地址段，目标和来源的端口及范围，`network`，以及 DNS 查询类型。可以用逻辑规则和 `invert` 组合 |
| `mihomo-yaml`、`mihomo-text` | 由 `behavior` 决定。`domain` 只有域名，`ipcidr` 只有地址段，`classical` 见下 |
| `mihomo-mrs` | 域名或地址段中的一种 |
| `surge-domain` | 域名，以 `.` 开头的条目包括自身和全部子域名 |

`classical` 可以识别以下类型：

- 域名：`DOMAIN`、`DOMAIN-SUFFIX`、`DOMAIN-KEYWORD`、`DOMAIN-WILDCARD`、`DOMAIN-REGEX`。
- 地址：`IP-CIDR`、`IP-CIDR6`、`SRC-IP-CIDR`。
- 端口和传输协议：`DST-PORT`、`SRC-PORT`、`NETWORK`。
- 应用和账号：`PROCESS-NAME`、`PROCESS-PATH`、`IN-USER`。
- 组合：`AND`、`OR`、`NOT`。

遇到不支持的内容时，两类格式的处理不同。mihomo 和 Surge 的规则集逐条跳过，其余条目照常使用，跳过的种类和数量由 `rivulet config check` 列出，没有任何可用的条目时视为无效。sing-box 的规则集含有不支持的字段时，例如 `process_name`、`package_name` 或 `network_type`，整个文件视为无效。

## 在规则中使用

规则集作为一个条件，可以与其他条件写在同一条规则中，也可以放入 `any` 和 `not`。填写多个名字时，属于其中任意一个即可。下面的规则让一个地区的网站直连，但移动数据下除外：

```jsonc
{ "rule_set": "国内域名", "not": { "network_type": "cellular" }, "to": "direct" }
```

同一个规则集可以被多条规则引用，也可以用于 [DNS 规则](dns/rules.md)和 [DNS 服务器组](dns/servers.md#服务器组)的检查条件。

IP 条目遵守与 `ip_cidr` 相同的规定，目标是域名时需要在规则中写 `"resolve": true`。mihomo 条目中的 `no-resolve` 不起作用，是否解析只由引用它的规则决定。应当把只含域名的规则集写在含有 IP 的规则集之前，见[规则和 DNS](rules/index.md#规则和-dns)。

规则集中的局域网地址不会改变[局域网直连](rules/index.md#匹配顺序)，需要改变时，应当在规则中直接写明地址段。

`rivulet rule-sets match example.com` 列出哪些规则集包含一个域名或地址。

## 本地文件

`type` 为 `local` 时从 `path` 读取。文件改动后自动重新加载，新内容有错误时继续使用原来的内容。

## 下载和更新

`type` 为 `remote` 时从 `url` 下载，之后按 `update_interval` 检查更新。没有变化时不重复下载，新内容检查无误后才替换，已有连接不受影响。

启动时优先使用已下载的内容。首次使用时，与远程订阅共用最多 30 秒的等待时间，超时后按空规则集运行，下载成功后自动生效。

下载失败时继续使用原有内容，并按原因决定何时重试：

- 连接失败、超时、HTTP 429 或 5xx：30 秒后重试，之后间隔逐次加倍，最长 1 小时。
- HTTP 401、403、404 或 410：按正常间隔再检查。

`rivulet rule-sets list` 查看状态、失败原因和下次重试的时间，`rivulet rule-sets update` 立即更新。

## 大小限制

远程文件不超过 32 MiB，最多跟随 5 次重定向。

iPhone 和 iPad 上，全部规则集合计占用的内存不超过 12.5 MiB，约为六十万条常见长度的域名。远程规则集超过上限时继续使用原来的内容，没有原内容时按空处理。引用过大的本地规则集时，配置无法应用。

## 参数

<!-- fields:rule_set -->

### `name`

必填，字符串。

名字，供规则的 `rule_set` 引用。

### `type`

可选，取值为 `local`、`remote`，默认 `local`。

### `format`

必填，取值为 `source`、`binary`、`json`、`srs`、`mihomo-yaml`、`mihomo-text`、`mihomo-mrs`、`surge-domain`。

文件格式，必须与文件一致。`source` 是 sing-box 的 JSON 源文件（第 1 至 5 版），`binary` 是 sing-box 的 `.srs`，`json` 和 `srs` 是两者的旧写法。`mihomo-yaml`、`mihomo-text` 和 `mihomo-mrs` 是 mihomo 的规则集，`surge-domain` 是 Surge 的域名列表。

### `path`

必填，字符串。只用于 `local`。

文件路径，相对路径以配置文件所在目录为基准。

### `behavior`

视情况必填，取值为 `domain`、`ipcidr`、`classical`。

mihomo 规则集的内容类型。`mihomo-yaml` 和 `mihomo-text` 必填。`mihomo-mrs` 可以省略，填写时必须与文件一致，且不能是 `classical`。其他格式不能填写。

### `url`

必填，字符串。只用于 `remote`。

下载地址，以 `http://` 或 `https://` 开头，不能包含用户名和密码。

### `download_detour`

可选，字符串。只用于 `remote`。

下载时使用的去向，省略时按规则选择。

### `update_interval`

可选，字符串，默认 `1d`。只用于 `remote`。

检查更新的间隔，例如 `12h` 或 `1d`。

<!-- /fields -->
