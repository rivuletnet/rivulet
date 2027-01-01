# Managed configuration

A managed configuration periodically updates the entire configuration maintained by your provider. You only need to specify the URL.

```jsonc
{
  "managed": { "url": "https://provider.example.org/profile" }
}
```

## Who maintains what

The provider controls `nodes`, `groups`, `subscriptions`, `rules`, `rule_sets`, `final`, and `dns`. Omit these fields entirely from the local file, even if empty. You can still specify endpoints and latency test settings locally. [Device settings](../device.md) are unaffected.

The URL must return a complete Rivulet, Clash / mihomo, sing-box, or Surge configuration. See [Importing from other software](../../guide/import.md) for conversion details. Use a [subscription](subscriptions.md) for node-only URLs.

## Updates

Rivulet determines the update interval in this order.

1. `update_interval`.
2. The provider's `profile-update-interval` in a response header or a leading comment in the body, measured in hours and limited to one hour through 30 days.
3. The default.

On startup, Rivulet uses downloaded content and checks for updates in the background. Until the first successful download, connections subject to rules are rejected.

If downloading, converting, or applying fails, Rivulet keeps the last valid version and [retries automatically](rule-sets.md#downloads-and-updates). HTTP 401, 403, 404, and 410 responses defer the next check until the regular interval. Each download is limited to 32 MiB.

Run `rivulet managed update` to refresh immediately and `rivulet managed status` for status and failure reasons.

## Taking over maintenance

Each configuration has one maintainer. The first edit to provider rules, groups, or DNS writes the content to the local file, removes `managed`, and stops rule updates. Nodes keep updating from a subscription to the same URL. Current selections and connections stay intact.

- Groups containing all nodes keep receiving new ones. Groups listing only a subset retain their members.
- Rules, `final`, or DNS entries targeting individual nodes now reference single-node groups such as `Example provider/Hong Kong 01`.
- Updates never overwrite edited nodes or restore deleted ones.
- Temporary changes targeting nodes by name expire.
- Surge and Rivulet nodes, and nodes a subscription cannot reproduce unchanged, become fixed entries in the file and stop updating.

You can also run `rivulet managed takeover` to take control explicitly or `rivulet managed hand-back` to return to provider content.

## Parameters

<!-- fields:managed -->

### `url`

Required, string.

Provider configuration URL beginning with `http://` or `https://`.

### `download_detour`

Optional, string.

Outbound route for downloads. Defaults to routing rules.

### `update_interval`

Optional, string. Default is `12h`.

Automatic update interval. If omitted, use the provider's interval or the default if none is supplied.

### `user_agent`

Optional, string.

User-Agent for downloads. Defaults to `rivulet/version (mihomo compatible)`.

<!-- /fields -->

## Following another device

`follow` uses a configuration from a paired device and updates it when the source changes. See [Following a configuration](../../guide/devices.md#following-a-configuration). `rivulet follow start` writes this field for you.

Alongside `follow`, only `nodes`, `endpoints`, `subscriptions`, and `groups` are allowed for local additions. Each `groups` entry adds local members to the source group of the same name.

```jsonc
{
  "follow": { "device": "…", "profile": "Daily" },
  "nodes": [
    { "name": "Temporary", "type": "trojan", "server": "proxy.example.org:443", "password": "<password>" }
  ],
  "groups": [{ "name": "Proxy", "members": ["Temporary"] }]
}
```

If names conflict, source content takes precedence and local entries with the same names remain inactive.

<!-- fields:follow -->

### `device`

Required, string.

Source device identifier.

### `profile`

Required, string.

Name of the configuration on the source device.

<!-- /fields -->
