# 组

组把多个节点放在一起，对外使用一个名字。规则引用组，更换节点时只需在组内切换，不必修改规则。

规则决定一类连接交给哪个组，组再决定使用哪个成员。为视频、游戏和工作分别建立组，就可以各自选择线路，互不影响。

`groups` 是一个数组，每一项声明一个组：

```jsonc
"groups": [
  { "name": "代理", "members": ["自动", "东京", "香港", "direct"] },
  { "name": "自动", "type": "urltest", "members": ["东京", "香港"] }
]
```

## 组的类型

| `type` | 怎样选择成员 |
| --- | --- |
| `selector` | 由使用者选择，省略 `type` 时使用这种类型 |
| `urltest` | 自动选择延迟最低的可用成员 |
| `fallback` | 自动选择第一个可用的成员，顺序由 `members` 决定 |

## 成员

成员可以是节点、端点、其他组，也可以是 `direct` 和 `block`：

- 放入另一个组，可以分层选择。例如把自动组放进手选组，平时使用自动选择，需要时手动指定。
- 放入 `direct`，可以随时改为直连。放入 `block`，可以随时拦截这一类连接。
- 放入 Tailscale 端点，可以在代理节点和出口节点之间切换。

同一个节点可以属于多个组。组之间不能循环引用。

### 引用订阅

`members` 中写一个对象，表示从[订阅](subscriptions.md)中取得节点，可以用正则表达式筛选：

```jsonc
"groups": [
  { "name": "香港", "type": "urltest", "members": [{ "subscription": "机场", "include": "香港|HK" }] }
]
```

`include` 和 `exclude` 匹配节点的原始名字。订阅更新后，新节点出现在同一位置。没有节点符合条件时，该位置以 `block` 代替，不会改用后面的成员。同一节点在组内只出现一次，取最靠前的位置。

## 手动选择

首次使用时选择 `default`，没有填写时选择第一个成员。之后的选择保存在本机，重启后继续有效，不会写入配置文件。

选中的成员不在组里时，手选组先用写明的 `default`，包括直连。没有写明时，按顺序使用第一个不会直连的成员。如果没有这样的成员，组会拒绝连接。原成员回到组里后，组会恢复原来的选择，除非期间另选了成员。

在 App 的「节点」中切换，或使用 `rivulet groups select 组 成员`。

## 自动选择

自动组只在有连接经过时测速，每轮测试全部成员，之后每隔 `interval` 测试一次。超过 `idle_timeout` 没有连接使用时停止。首轮尚未结束时，先测通的成员立即开始使用。经当前成员的连接失败，或者更换了网络时，会提前重新测试，不等到下一次间隔。

`urltest` 比较的是[统一延迟](latency-test.md)。新成员的延迟必须比当前成员低出 `tolerance` 以上才会更换，避免延迟相近的节点来回切换。

## 更换成员时的已有连接

`connection_policy` 决定怎样处理原成员上的连接：`disconnect` 立即断开，`preserve` 保留，`drain` 等待其自然结束。

手选组默认断开，因为手动切换通常是希望立即改用新节点。自动组默认保留。

## UDP

手选组优先使用选中的成员。该成员不支持 UDP 时，组按顺序寻找能转发 UDP 的成员，跳过直连。自动组分别为 TCP 和 UDP 选择成员，只有 TCP 当前也使用直连时，UDP 才能直连。直连按最终使用的节点判断，改名或放进另一层组都一样。

例如，手选组按顺序包含 HTTP 节点、`direct` 和支持 UDP 的 Shadowsocks 节点。选中 HTTP 节点时，UDP 使用 Shadowsocks 节点。去掉 Shadowsocks 节点后，UDP 会被拒绝。选中 `direct` 时，TCP 和 UDP 都直连。连接详情会写明实际去向或拒绝原因。

没有成员能转发 UDP 时，组立即拒绝 UDP 连接，应用可以尽快改用 TCP。这里只看成员是否支持 UDP，与测速结果无关：自动组的成员全部测速失败时，仍使用当前的成员，没有当前成员时使用第一个。选中 `block` 时始终拦截。需要让 UDP 固定使用某个节点时，应另写一条 `network` 为 `udp` 的[规则](rules/index.md#常见的需求)。

ping 使用 TCP 当前的成员，该成员不能转发 ping 时直接拒绝，不会改用其他成员。支持的情况见 [UDP 和 ping](rules/index.md#udp-和-ping)。

## 参数

<!-- fields:group -->

### `name`

必填，字符串。

组的名字，供规则、最终去向、其他组和命令行引用。

### `type`

可选，取值为 `selector`、`urltest`、`fallback`，默认 `selector`。

### `members`

必填，数组，元素为字符串或对象。

组的成员，按声明的顺序排列。可以是节点、组或端点的名字，也可以是一个订阅中的节点。

#### `members[].subscription`

必填，字符串。

订阅名。

#### `members[].exclude`

可选，字符串。

排除原始名字匹配该正则表达式的节点。

#### `members[].include`

可选，字符串。

只包含原始名字匹配该正则表达式的节点。

#### `members[].sort`

可选，取值为 `original`、`name`，默认 `original`。

这些节点的排列顺序。

### `connection_policy`

- 用于 `selector`：可选，取值为 `disconnect`、`preserve`、`drain`，默认 `disconnect`。
- 用于 `urltest`、`fallback`：可选，取值为 `disconnect`、`preserve`、`drain`，默认 `preserve`。

更换成员时如何处理已有连接：立即断开、保留，或等待其自然结束。

### `default`

可选，字符串。只用于 `selector`。

首次使用时选择的成员，省略时为第一个成员。

### `idle_timeout`

可选，字符串，默认 `30m`。只用于 `urltest`、`fallback`。

没有连接使用超过该时长后，停止定期测速。

### `interval`

可选，字符串，默认 `3m`。只用于 `urltest`、`fallback`。

使用期间的测速间隔，最短 30 秒，实际间隔随机浮动 10%。

### `tolerance`

可选，字符串，默认 `50ms`。只用于 `urltest`。

更换成员所需的延迟差，新成员的延迟低于当前成员超过该值时才更换。

<!-- /fields -->
