# 节点订阅

订阅从提供方的地址或本地文件取得节点，并定期更新。规则和组仍由自己编写。

```jsonc
"subscriptions": [
  { "name": "机场", "type": "remote", "url": "https://provider.example.org/nodes" }
],
"final": "机场"
```

需要连同提供方的规则一起使用时，见[托管配置](managed.md)。

## 使用订阅中的节点

每个订阅默认建立一个同名的[手选组](groups.md)，包含全部节点。它可以直接作为 `to` 和 `final` 的去向，也可以加入其他组。

只需要一部分节点时，在组的成员中[按名字筛选](groups.md#引用订阅)。不需要同名组时，将 `create_group` 设为 `false`，此后订阅名不能再作为去向。

节点名带有订阅名前缀，例如 `机场/香港 01`。重名时添加编号，超过 64 字节时截断。

## 支持的格式

支持 Clash / mihomo YAML、sing-box JSON、SIP008，以及每行一个的分享链接（可以整体使用 base64 编码），格式自动识别。内容中的规则和策略组会忽略。

- 可以读取的协议是 Shadowsocks（含 simple-obfs 和 v2ray-plugin）、Snell、AnyTLS、SOCKS5、HTTP、Naive、VLESS、VMess、Trojan、TUIC v5、Hysteria2、[Tsubasa](nodes/tsubasa.md#分享链接)、TrustTunnel 和 MASQUE。后两种只能从 Clash 或 sing-box 格式读取，不支持分享链接。使用设备密钥的 mihomo MASQUE 节点会跳过。
- VMess 链接支持 v2rayN 第 2 版格式，`naive+quic://` 启用 HTTP/3。XHTTP 链接的 `extra` 只识别 `headers` 和 `noGRPCHeader`，含其他选项的节点会跳过。
- 无法使用的节点逐个跳过，不影响其余节点。不影响连接的选项没有对应设置时忽略。
- 来源关闭了证书校验的节点照常导入，并在节点列表中标出。Naive 不允许关闭校验，这类节点会跳过。

Tsubasa 节点支持分享链接及 JSON、YAML 中对应的节点字段。JSON 使用 `server_port` 和 `relay_password`，Clash YAML 使用 `port` 和 `relay-password`。`also` 在 JSON 和 YAML 中均为字符串数组。去重时也会区分隧道地址、其他入口、路径数、纠错、混淆、传输方式、握手外观、域名、后量子密钥交换设置、Streams 设置和中继密码。

单份订阅不超过 32 MiB。

## 更新

更新的间隔依次取自 `update_interval`、提供方给出的间隔和默认值，与[托管配置](managed.md#更新)相同，默认值为 1 天。

- 启动时优先使用已下载的内容。首次使用时最多等待 30 秒，超时后按空组运行，并在后台[重试](rule-sets.md#下载和更新)。
- 更新失败，或者新内容中没有节点时，继续使用原有节点。
- 更新不会中断已有连接。设置和名字未变的节点继续使用原有会话，手动选择和测速结果按协议、服务器、端口和凭据对应到新的节点。

`rivulet subscriptions update 机场` 立即更新。`rivulet config check` 不下载远程内容，远程订阅按空处理。

## 处理节点

`process` 可以筛选、改名、去重和排序。它是一个数组，按顺序执行，每个对象只写一种操作：

```jsonc
"process": [
  { "exclude": "剩余流量|到期" },
  { "rename": [{ "pattern": "^HK", "replace": "香港" }] },
  { "sort": "name" }
]
```

<!-- fields:subscription_process_step -->

### `include`

任选一项，字符串。

保留原始名字匹配该正则表达式的节点，使用 Rust 的语法。

### `exclude`

任选一项，字符串。

排除原始名字匹配该正则表达式的节点，使用 Rust 的语法。

### `rename`

任选一项，对象数组。

按顺序执行的替换。

#### `rename[].pattern`

必填，字符串。

匹配当前名字的正则表达式，使用 Rust 的语法。

#### `rename[].replace`

必填，字符串。

替换后的文字，可以用 `$1` 等引用捕获组。

### `dedupe`

任选一项，取值为 `true`。

去除重复的节点，保留第一个。

### `sort`

任选一项，取值为 `name`、`original`。

排序方式。`name` 按当前显示的名字，`original` 按订阅中的顺序。

<!-- /fields -->

`rivulet subscriptions list` 显示每一步的效果和跳过的节点。

## 参数

<!-- fields:subscription -->

### `name`

必填，字符串。

名字，供规则、`detour`、组和命令行等引用。

### `type`

必填，取值为 `local`、`remote`。

### `path`

必填，字符串。只用于 `local`。

订阅文件的路径，相对路径以配置文件所在目录为基准。

### `create_group`

可选，布尔值，默认 `true`。

建立同名的手选组。关闭后，节点只能通过其他组使用。

### `prefix`

可选，布尔值，默认 `true`。

在节点名前加上订阅名。关闭后，与其他名字重复的节点添加编号。

### `process`

可选，对象数组。

对节点依次执行的处理，省略时保留全部节点及其顺序。

### `url`

必填，字符串。只用于 `remote`。

订阅地址，以 `http://` 或 `https://` 开头。地址通常包含访问凭据，不应公开。

### `download_detour`

可选，字符串。只用于 `remote`。

下载时使用的去向，省略时按规则选择。

### `update_interval`

可选，字符串，默认 `1d`。只用于 `remote`。

自动更新的间隔。省略时使用提供方给出的间隔，提供方没有给出时使用默认值。

### `user_agent`

可选，字符串。只用于 `remote`。

下载时使用的 User-Agent，默认为 `rivulet/版本 (mihomo compatible)`。

<!-- /fields -->
