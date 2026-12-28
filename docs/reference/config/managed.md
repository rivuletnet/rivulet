# 托管配置

托管配置使用提供方维护的整份内容，并定期更新。文件中只需要写明地址：

```jsonc
{
  "managed": { "url": "https://provider.example.org/profile" }
}
```

## 由谁负责

提供方负责 `nodes`、`groups`、`subscriptions`、`rules`、`rule_sets`、`final` 和 `dns`。使用托管配置时，本文件中不能出现这些字段，留空也不允许。端点和测速设置可以写在本文件中，[本机设置](../device.md)不受影响。

地址必须返回完整的配置，可以是 Rivulet、Clash / mihomo、sing-box 或 Surge 格式，转换方式见[从其他软件导入](../../guide/import.md)。只包含节点的地址应写为[订阅](subscriptions.md)。

## 更新

更新的间隔依次取自：

1. `update_interval`。
2. 提供方给出的 `profile-update-interval`，写在响应头或正文开头的注释中，单位为小时，限制在 1 小时到 30 天之间。
3. 默认值。

启动时使用已下载的内容，在后台检查更新。首次下载成功之前，经过规则的连接被拒绝。

下载、转换或应用失败时，继续使用上次有效的内容，并[自动重试](rule-sets.md#下载和更新)。提供方返回 401、403、404 或 410 时，按正常间隔再检查。单份内容不超过 32 MiB。

`rivulet managed update` 立即更新，`rivulet managed status` 查看状态和失败的原因。

## 改为自行维护

一份配置只有一个维护者。第一次修改提供方的规则、组或 DNS 时，内容写入本文件，`managed` 被移除，规则不再更新。节点改由指向同一地址的订阅提供，照常更新，当前的选择和连接不受影响。

- 包含全部节点的组会继续加入新节点，只列出部分节点的组保持原有成员。
- 规则、`final` 或 DNS 直接指向某个节点时，改为指向只包含该节点的组，例如 `示例机场/香港 01`。
- 修改或删除过的节点不会被更新覆盖或恢复。
- 按节点名编写的临时修改会失效。
- Surge 和 Rivulet 格式的节点，以及无法按订阅原样读取的节点，会固定写入文件，不再更新。

也可以用 `rivulet managed takeover` 主动改为自行维护，用 `rivulet managed hand-back` 恢复使用提供方的内容。

## 参数

<!-- fields:managed -->

### `url`

必填，字符串。

提供方的配置地址，以 `http://` 或 `https://` 开头。

### `download_detour`

可选，字符串。

下载时使用的去向，省略时按规则选择。

### `update_interval`

可选，字符串，默认 `12h`。

自动更新的间隔。省略时使用提供方给出的间隔，提供方没有给出时使用默认值。

### `user_agent`

可选，字符串。

下载时使用的 User-Agent，默认为 `rivulet/版本 (mihomo compatible)`。

<!-- /fields -->

## 跟随另一台设备

`follow` 使用已配对设备上的一份配置，来源设备修改之后，本机随之更新，见[跟随配置](../../guide/devices.md#跟随配置)。它由 `rivulet follow start` 写入，不需要手动填写。

除 `follow` 外，文件中只能有 `nodes`、`endpoints`、`subscriptions` 和 `groups`，用于添加只属于本机的内容。`groups` 的每一项把本机的成员加入来源配置的同名组：

```jsonc
{
  "follow": { "device": "…", "profile": "日常" },
  "nodes": [
    { "name": "临时", "type": "trojan", "server": "proxy.example.org:443", "password": "<密码>" }
  ],
  "groups": [{ "name": "代理", "members": ["临时"] }]
}
```

名字与来源配置重复时使用来源的内容，本机的同名内容暂不生效。

<!-- fields:follow -->

### `device`

必填，字符串。

来源设备的标识。

### `profile`

必填，字符串。

来源设备上的配置的名字。

<!-- /fields -->
