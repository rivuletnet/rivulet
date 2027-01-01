# Rule sets

A rule set stores conditions in a separate file for rules to reference with `rule_set`. Most sets list domains or addresses, but they can also include ports, transports, and apps. They're useful for large or externally maintained lists, such as sites in a region, ad domains, or addresses used by a service.

```jsonc
"rule_sets": [
  { "name": "China domains", "type": "remote", "format": "binary", "url": "https://rules.example.org/cn.srs" }
],
"rules": [
  { "rule_set": "China domains", "to": "direct" }
]
```

## Formats

Use sing-box, mihomo, and Surge files directly. Set `format` to match the file.

| `format` | File |
| --- | --- |
| `binary` | sing-box `.srs` |
| `source` | sing-box JSON source, versions 1–5 |
| `mihomo-mrs` | mihomo `.mrs` |
| `mihomo-yaml`, `mihomo-text` | mihomo YAML or text. Requires `behavior` |
| `surge-domain` | Surge domain list |

## Supported conditions

Rule sets contain only conditions. The referencing rule supplies the route. Available conditions depend on the format.

| `format` | Supported entries |
| --- | --- |
| `source`, `binary` | Domains, suffixes, keywords, regexes, destination and source address ranges, destination and source ports and ranges, `network`, and DNS query types. Supports logical combinations and `invert` |
| `mihomo-yaml`, `mihomo-text` | Depends on `behavior`. `domain` accepts only domains, `ipcidr` only address ranges. See below for `classical` |
| `mihomo-mrs` | Either domains or address ranges |
| `surge-domain` | Domains. A leading `.` includes the domain and all its subdomains |

`classical` recognizes the following types.

- Domain matching supports `DOMAIN`, `DOMAIN-SUFFIX`, `DOMAIN-KEYWORD`, `DOMAIN-WILDCARD`, and `DOMAIN-REGEX`.
- Address matching supports `IP-CIDR`, `IP-CIDR6`, and `SRC-IP-CIDR`.
- Ports and transport use `DST-PORT`, `SRC-PORT`, and `NETWORK`.
- Apps and accounts use `PROCESS-NAME`, `PROCESS-PATH`, and `IN-USER`.
- Combine conditions with `AND`, `OR`, and `NOT`.

For mihomo and Surge, Rivulet skips unsupported entries and uses the rest. `rivulet config check` lists skipped types and counts. A set with no usable entries is invalid. For sing-box, unsupported fields such as `process_name`, `package_name`, or `network_type` invalidate the entire file.

## Using sets in rules

Combine a rule set with other conditions in one rule, including within `any` and `not`. When you list several sets, membership in any one suffices. This rule sends sites in one region directly except on cellular networks.

```jsonc
{ "rule_set": "China domains", "not": { "network_type": "cellular" }, "to": "direct" }
```

A set can serve multiple rules, including [DNS rules](dns/rules.md) and validation conditions for [DNS server groups](dns/servers.md#server-groups).

IP entries behave like `ip_cidr`. For domain destinations, set `"resolve": true` on the referencing rule. Only that rule controls resolution. The mihomo entry flag `no-resolve` has no effect. Put domain-only sets before sets containing IP addresses. See [Rules and DNS](rules/index.md#rules-and-dns).

LAN addresses in a rule set leave [direct LAN routing](rules/index.md#matching-order) intact. To override it, specify the address range directly in the rule.

`rivulet rule-sets match example.com` lists sets containing a domain or address.

## Local files

With `type` set to `local`, Rivulet reads `path` and automatically reloads changes. Invalid changes leave the previous content active.

## Downloads and updates

With `type` set to `remote`, Rivulet downloads `url` and checks for changes at `update_interval`. Unchanged content isn't downloaded again. New content replaces the old only after validation, leaving existing connections unaffected.

Startup uses downloaded content first. On first use, remote subscriptions and rule sets share a 30-second wait. After timeout, the set stays empty until a successful download takes effect automatically.

After a failed download, existing content stays active. Retry timing depends on the failure.

- Connection errors, timeouts, HTTP 429, or 5xx trigger a retry after 30 seconds. The delay doubles each time up to one hour.
- HTTP 401, 403, 404, or 410 defers the next check to the normal interval.

Run `rivulet rule-sets list` for status, failure reasons, and the next retry time. Use `rivulet rule-sets update` to refresh immediately.

## Size limits

Remote files are limited to 32 MiB and five redirects.

On iPhone and iPad, all sets together may use up to 12.5 MiB of memory, roughly 600,000 typical domains. If a remote set would exceed the limit, Rivulet keeps its previous content or treats it as empty if none exists. A local set over the limit prevents the configuration from applying.

## Parameters

<!-- fields:rule_set -->

### `name`

Required, string.

Name referenced by `rule_set`.

### `type`

Optional. Allowed values are `local` or `remote`. Default is `local`.

### `format`

Required. Allowed values are `source`, `binary`, `json`, `srs`, `mihomo-yaml`, `mihomo-text`, `mihomo-mrs`, or `surge-domain`.

File format. Must match the file. `source` means sing-box JSON source (versions 1–5), `binary` means sing-box `.srs`. `json` and `srs` are their older spellings. `mihomo-yaml`, `mihomo-text`, and `mihomo-mrs` denote mihomo sets. `surge-domain` denotes a Surge domain list.

### `path`

Required, string. Applies only to `local`.

File path. Relative paths start at the configuration directory.

### `behavior`

Conditionally required. Allowed values are `domain`, `ipcidr`, or `classical`.

Content type for mihomo sets. Required for `mihomo-yaml` and `mihomo-text`. Optional for `mihomo-mrs`, where it must match the file and cannot be `classical`. Invalid for other formats.

### `url`

Required, string. Applies only to `remote`.

Download URL beginning with `http://` or `https://`. Cannot contain a username or password.

### `download_detour`

Optional, string. Applies only to `remote`.

Outbound route for downloads. Defaults to routing rules.

### `update_interval`

Optional, string. Default is `1d`. Applies only to `remote`.

Update check interval, such as `12h` or `1d`.

<!-- /fields -->
