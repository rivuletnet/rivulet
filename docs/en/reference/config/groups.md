# Groups

A group gives several nodes a single name. Reference that name in rules so you can switch nodes within the group without editing the rules.

Rules select a group for a class of connections and the group selects a member. Separate groups for video, games, and work let you choose routes independently.

Each item in the `groups` array declares one group.

```jsonc
"groups": [
  { "name": "Proxy", "members": ["Auto", "Tokyo", "Hong Kong", "direct"] },
  { "name": "Auto", "type": "urltest", "members": ["Tokyo", "Hong Kong"] }
]
```

## Group types

| `type` | Member selection |
| --- | --- |
| `selector` | Manual selection. Default when `type` is omitted |
| `urltest` | Automatically choose the available member with the lowest latency |
| `fallback` | Automatically choose the first available member in `members` order |

## Members

Members can be nodes, endpoints, other groups, `direct`, or `block`.

- Nest groups to select in stages. For example, put an automatic group in a manual group so you can normally rely on automatic selection and override it when necessary.
- Include `direct` to switch to Direct at any time or `block` to block this class of connections.
- Include a Tailscale endpoint to switch between a proxy and an exit node.

A node can belong to several groups. Group references cannot form cycles.

### Using subscriptions

An object in `members` selects nodes from a [subscription](subscriptions.md). You can filter them with regular expressions.

```jsonc
"groups": [
  { "name": "Hong Kong", "type": "urltest", "members": [{ "subscription": "Provider", "include": "Hong Kong|HK" }] }
]
```

`include` and `exclude` match original node names. New nodes appear at the same position after a refresh. If none match, `block` occupies that position instead of falling through to later members. Duplicate nodes appear only at their first position.

## Manual selection

On first use, the group selects `default` or the first member if omitted. Later selections persist locally across restarts without changing the configuration file.

If the selected member disappears, a manual group uses the explicit `default`, even if it's Direct. Otherwise it takes the first member that won't connect directly. If there is none, it rejects the connection. When the original member returns, the group restores that selection unless you chose another member in the meantime.

Open Node in the app to switch members, or run `rivulet groups select GROUP MEMBER`.

## Automatic selection

Automatic groups run latency tests only while in use. Each round tests every member and repeats after `interval`. Tests stop after `idle_timeout` without traffic. The first successful member becomes available immediately during the first round. A failed connection through the current member or a network change triggers an early retest.

`urltest` compares [unified latency](latency-test.md). To avoid switching back and forth between similar nodes, a new member must beat the current one by more than `tolerance`.

## Existing connections when switching members

`connection_policy` controls existing connections on the previous member. `disconnect` closes them immediately, `preserve` keeps them, and `drain` waits for them to end naturally.

Manual groups default to disconnecting because a manual switch usually means you want to use the new node immediately. Automatic groups preserve connections by default.

## UDP

Manual groups prefer the selected member. If it lacks UDP support, the group searches for a UDP-capable member in order, skipping Direct. Automatic groups choose TCP and UDP members separately. UDP can go directly only if TCP currently does too. The final node determines whether a route is direct, regardless of renaming or nesting.

Consider a manual group containing an HTTP node, `direct`, and a UDP-capable Shadowsocks node in that order. With HTTP selected, UDP uses Shadowsocks. Remove Shadowsocks and UDP is rejected. Select `direct` and both TCP and UDP go directly. Connection details show the actual route or rejection reason.

If no member supports UDP, the group rejects UDP immediately so the app can switch to TCP quickly. Only protocol support matters here. If every automatic group member fails its latency test, the current member remains selected, or the first if none is current. Selecting `block` always blocks traffic. To pin UDP to a node, add a [rule](rules/index.md#common-tasks) with `network` set to `udp`.

Ping uses the current TCP member. If it cannot forward ping, the group rejects the request without trying another member. See [UDP and ping](rules/index.md#udp-and-ping).

## Parameters

<!-- fields:group -->

### `name`

Required, string.

Group name used by rules, the final route, other groups, and the CLI.

### `type`

Optional. Allowed values are `selector`, `urltest`, or `fallback`. Default is `selector`.

### `members`

Required, array of strings or objects.

Members in declaration order. Each entry can name a node, group, or endpoint, or include nodes from a subscription.

#### `members[].subscription`

Required, string.

Subscription name.

#### `members[].exclude`

Optional, string.

Exclude nodes whose original names match this regular expression.

#### `members[].include`

Optional, string.

Include only nodes whose original names match this regular expression.

#### `members[].sort`

Optional. Allowed values are `original` or `name`. Default is `original`.

Sort order for these nodes.

### `connection_policy`

- For `selector`, optional. Choose `disconnect`, `preserve`, or `drain`. Default is `disconnect`.
- For `urltest` and `fallback`, optional. Choose `disconnect`, `preserve`, or `drain`. Default is `preserve`.

How to handle existing connections on a switch. Disconnect immediately, preserve them, or wait for them to finish.

### `default`

Optional, string. Applies only to `selector`.

Member selected on first use. Defaults to the first member.

### `idle_timeout`

Optional, string. Default is `30m`. Applies only to `urltest`, `fallback`.

Stop periodic latency tests after this much inactivity.

### `interval`

Optional, string. Default is `3m`. Applies only to `urltest`, `fallback`.

Interval between tests while in use. Minimum 30 seconds, with 10% random variation.

### `tolerance`

Optional, string. Default is `50ms`. Applies only to `urltest`.

Latency improvement needed to switch. The new member must be faster by more than this value.

<!-- /fields -->
