# Node subscriptions

A subscription periodically refreshes nodes from a provider URL or local file. You maintain your own rules and groups.

```jsonc
"subscriptions": [
  { "name": "Provider", "type": "remote", "url": "https://provider.example.org/nodes" }
],
"final": "Provider"
```

To use the provider's rules as well, see [Managed configuration](managed.md).

## Using subscribed nodes

Each subscription creates a [manual group](groups.md) of the same name containing all nodes by default. Use it as a `to` or `final` destination or add it to another group.

For a subset of nodes, [filter members by name](groups.md#using-subscriptions). Disable the automatic group with `create_group` set to `false`. This prevents using the subscription name as a destination.

Node names include a subscription prefix, such as `Provider/Hong Kong 01`. Duplicates receive numbers and names longer than 64 bytes are truncated.

## Supported formats

Rivulet detects Clash / mihomo YAML, sing-box JSON, SIP008, and one share link per line (optionally base64-encoded as a whole). It ignores embedded rules and policy groups.

- Supported protocols include Shadowsocks (with simple-obfs and v2ray-plugin), Snell, AnyTLS, SOCKS5, HTTP, Naive, VLESS, VMess, Trojan, TUIC v5, Hysteria2, [Tsubasa](nodes/tsubasa.md#share-links), TrustTunnel, and MASQUE. The last two require Clash or sing-box format and lack share link support. Rivulet skips mihomo MASQUE nodes using device keys.
- VMess links support v2rayN v2. `naive+quic://` enables HTTP/3. XHTTP link `extra` recognizes only `headers` and `noGRPCHeader`. Other options there cause the node to be skipped.
- Rivulet skips unusable nodes individually and ignores unmapped options that don't affect connectivity.
- Nodes with certificate verification disabled import with a warning in the node list. Naive requires verification, so such Naive nodes are skipped.

Tsubasa supports share links and corresponding fields in JSON and YAML. JSON uses `server_port` and `relay_password`. Clash YAML uses `port` and `relay-password`. `also` is an array of strings in both. Deduplication accounts for tunnel address, additional entry points, path count, error correction, obfuscation, transport, handshake appearance, domain, post-quantum key exchange, streams, and relay password.

Each subscription is limited to 32 MiB.

## Updates

As with [managed configurations](managed.md#updates), the update interval comes from `update_interval`, then the provider, then the default of one day.

- On startup, Rivulet uses downloaded content first. On first use, it waits up to 30 seconds, then starts with an empty group and [retries](rule-sets.md#downloads-and-updates) in the background.
- A failed update or empty node list leaves existing nodes in place.
- Updates preserve active connections. Nodes with unchanged settings and names reuse their sessions. Manual selections and test results transfer to new nodes by protocol, server, port, and credentials.

`rivulet subscriptions update Provider` refreshes immediately. `rivulet config check` skips downloads and treats remote subscriptions as empty.

## Processing nodes

`process` filters, renames, deduplicates, and sorts nodes. Operations run in array order, one per object.

```jsonc
"process": [
  { "exclude": "Remaining traffic|Expires" },
  { "rename": [{ "pattern": "^HK", "replace": "Hong Kong" }] },
  { "sort": "name" }
]
```

<!-- fields:subscription_process_step -->

### `include`

Choose one, string.

Keep nodes whose original names match this Rust regular expression.

### `exclude`

Choose one, string.

Exclude nodes whose original names match this Rust regular expression.

### `rename`

Choose one, array of objects.

Replacements to run in order.

#### `rename[].pattern`

Required, string.

Rust regular expression matching the current name.

#### `rename[].replace`

Required, string.

Replacement text. Use `$1` and similar references for capture groups.

### `dedupe`

Choose one, `true`.

Remove duplicates, keeping the first occurrence.

### `sort`

Choose one. Allowed values are `name` or `original`.

Sort order. `name` uses the current display name and `original` uses subscription order.

<!-- /fields -->

`rivulet subscriptions list` shows the effect of each step and skipped nodes.

## Parameters

<!-- fields:subscription -->

### `name`

Required, string.

Subscription name used in group membership lists and on the command line.

### `type`

Required. Allowed values are `local` or `remote`.

### `path`

Required, string. Applies only to `local`.

Subscription file path. Relative paths start at the configuration directory.

### `create_group`

Optional, boolean. Default is `true`.

Create a manual group of the same name. When disabled, nodes are available only through other groups.

### `prefix`

Optional, boolean. Default is `true`.

Prefix node names with the subscription name. When disabled, conflicting names receive numbers.

### `process`

Optional, array of objects.

Ordered operations on nodes. Omit to preserve all nodes in their original order.

### `url`

Required, string. Applies only to `remote`.

Subscription URL starting with `http://` or `https://`. URLs often contain credentials. Keep them private.

### `download_detour`

Optional, string. Applies only to `remote`.

Outbound route for downloads. Defaults to routing rules.

### `update_interval`

Optional, string. Default is `1d`. Applies only to `remote`.

Automatic update interval. If omitted, use the provider's interval or the default if none is supplied.

### `user_agent`

Optional, string. Applies only to `remote`.

User-Agent for downloads. Defaults to `rivulet/version (mihomo compatible)`.

<!-- /fields -->
