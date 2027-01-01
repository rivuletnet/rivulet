# Configuration

A configuration is a text file that lists nodes and specifies which connections to send through them. It uses JSONC, which allows comments and trailing commas in JSON. If your provider supplies a complete configuration, you can use it as is.

Here is a sample configuration.

```jsonc
{
  "nodes": [
    { "name": "Tokyo", "type": "trojan", "server": "proxy.example.org:443", "password": "<password>" }
  ],
  "groups": [
    { "name": "Proxy", "members": ["Tokyo", "direct"] }
  ],
  "rules": [
    { "domain_suffix": "example.org", "to": "direct" }
  ],
  "final": "Proxy"
}
```

## Reading the configuration

- `nodes` declares proxy servers. This example has one Trojan node named Tokyo.
- `groups` collects nodes for selection. Switch the Proxy group between Tokyo and Direct in the app without editing the file.
- `rules` matches from top to bottom. Connections to `example.org` and its subdomains go directly.
- `final` handles all remaining connections, here through the Proxy group.

This file omits DNS, LAN, and virtual interface settings. The kernel uses [defaults](#default-behavior) for those.

## Sections

The following top-level fields are available. Only `final` is required. Field order does not matter. The order of entries within `rules` does.

| Field | Contents |
| --- | --- |
| `nodes` | [Nodes](nodes/index.md) representing proxy servers |
| `subscriptions` | [Node subscriptions](subscriptions.md) from URLs or files |
| `groups` | [Groups](groups.md) for selecting among nodes |
| `endpoints` | [Endpoints](endpoints/index.md) for Tailscale and WireGuard networks |
| `rules` | [Rules](rules/index.md) that route connections |
| `rule_sets` | [Rule sets](rule-sets.md) containing domain and address lists for rules |
| `final` | [Final route](rules/index.md#final-route) for unmatched connections |
| `dns` | [DNS](dns/index.md) settings that determine who answers lookups |
| `latency_test` | URL and timeout for [latency tests](latency-test.md) |
| `managed` | [Managed configuration](managed.md) maintained by a provider |
| `follow` | [Follow a configuration on another device](managed.md#following-another-device) |
| `$schema` | JSON Schema path for editor completion. Generate it with `rivulet config schema`. The kernel ignores this field |

Nodes, groups, endpoints, and subscriptions share a namespace and must have unique names. Relative paths start at the configuration directory. Unknown fields cause errors.

For listening ports, capture methods, and local keys, see [Device settings](../device.md).

## Using provider content

There are two ways to use a provider URL, depending on who maintains the rules.

- **[Node subscription](subscriptions.md)** downloads only nodes. You write the rules and groups.
- **[Managed configuration](managed.md)** uses the provider's nodes, groups, rules, and DNS and keeps them updated. Editing provider rules for the first time transfers maintenance to you. Rule updates stop and node updates continue.

When you paste a URL into the app, Rivulet imports content with rules as a managed configuration and node-only content as a subscription. For Clash, sing-box, and Surge, see [Importing from other software](../../guide/import.md).

## Default behavior

The kernel chooses these defaults unless you override them. `rivulet config facts` lists each effective value and its source.

| Item | Default | How to change it |
| --- | --- | --- |
| LAN | Private and link-local addresses and `.lan`, `.local`, and `.home.arpa` names go directly, even in Global mode | Match the address or domain explicitly. You can also restrict the port or other conditions |
| Tailscale | Peer addresses, names, and accepted subnets go to their endpoint | Match the range explicitly or use `preferred_by` |
| App DNS queries | Real addresses for Direct, virtual addresses for proxies, empty answers for blocked domains | Set [`dns.servers`](dns/servers.md) |
| Node hostnames | Current network DNS, or the previous hop for chained nodes | Add a [DNS rule](dns/rules.md) with `origin` set to `outbound` |
| Kernel downloads | Follow rules, retry directly once on failure | Specify `download_detour` |
| Group UDP | Choosing another UDP-capable member never silently switches to Direct. With no eligible member, reject the connection | Select a UDP-capable member or `block` |
| Virtual interface addresses | Pick free IPv4 and IPv6 ranges | Set `tun.address` in device settings |

For LAN and Tailscale, only [rules explicitly covering the destination](rules/index.md#matching-order) apply. With no match, the table above takes precedence over `final` and `dns.final`.

## Check and apply

Open Configuration in the app to edit the file. Rivulet validates the file before saving. The following commands are also available.

| Command | Effect |
| --- | --- |
| `rivulet config check FILE` | Check syntax, references, and dependencies without downloading remote content |
| `rivulet config plan FILE` | List settings that would change and affected connections |
| `rivulet config apply FILE` | Apply the file |
| `rivulet why -v <destination>` | Explain the route rule by rule |

Applying changes requires no restart and leaves unchanged components alone. If any step fails, the original configuration keeps running. Each configuration keeps its last 20 versions for [rollback](../../guide/changes.md#history-and-rollback). Try uncertain edits as [temporary changes](../../guide/changes.md#temporary-changes) that automatically expire.

## Complete examples

[Configuration examples](../../examples/index.md) include files you can adapt for direct access to sites in China, regional groups, and custom DNS. See the [Glossary](../../glossary.md) for definitions.
