# Insights

Insights records each connection's outcome and stage timings to explain network performance over time. Find out why a site is slow, whether a node has been stable lately, or what caused last night's stalls. For individual records, see [Connections and troubleshooting](connections.md).

All measurements come from real app connections. Insights never visits a site solely to measure it. Without traffic there are no samples, and confirming recovery requires a successful new connection.

The kernel records continuously without setup. View results in Insights in the app or run `rivulet insight`.

## Connection timing

Time from accepting a connection to receiving the first data from a site breaks down into these stages.

| Stage | Includes |
| --- | --- |
| Rule matching | Routing decisions excluding DNS queries |
| Name resolution | Address lookups for rules, direct connections, or the node itself |
| To node | Node connection, encryption handshake, and round trips, including retries. Absent for Direct |
| To site | Time for the node, or this device for Direct, to reach the site |
| Site processing | Time from the site receiving the request until it starts replying |
| Waiting for app | Connection established, app has yet to send data |

These stages add up to the total. If most time goes into reaching a node, try another node. If site processing dominates, switching nodes won't help. Some protocols don't report when the node reaches the site. In that case, reaching the site and site processing appear together.

If the first data takes over a second and a single stage accounts for at least half, connection details identify that stage.

## Long-term performance

Individual connections vary. Insights groups them by network, site, and outbound, then aggregates results over time. Explore them from these angles.

| View | Question | Command |
| --- | --- | --- |
| Site | Which outbound is faster or fails often for this site? | `rivulet insight sites example.com` |
| Outbound | What are the round-trip times and failure rates for each node and Direct? | `rivulet insight outbounds` |
| Network | How do the same nodes perform at home and work? | `rivulet insight networks` |
| App | Which apps, system processes, or other devices connected and how much data did they use? | `rivulet insight origins` |
| Target | Which sites, LAN devices, Tailscale peers, and addresses received traffic? | `rivulet insight targets` |
| Traffic | How much was uploaded and downloaded each hour? | `rivulet insight traffic --since 24h` |
| Individual node | Does performance drop at the same time every evening? Compare by date and time of day | `rivulet nodes show Tokyo` |

- Site totals use the main domain. `www.example.com` and `img.example.com` both count toward `example.com`. One page can contact many sites, so the site list differs from browsing history.
- The outbound is the actual node or Direct. When a group switches members, each node gets its own connections in the statistics.
- Networks are identified by router. Wi-Fi and Ethernet count separately at one location. All cellular connections share a network. Name the current one with `rivulet networks rename current Home`.
- iPhone does not provide the originating program, so app information is unavailable.

Insights › Discover uses this data to show traffic, problems, outbound routes, and top sites by volume. The home screen also shows first-byte times for frequent sites and latency to nodes.

For recent issues, `rivulet insight review` compares failed connections in the last 15 minutes with others at the same time. `rivulet insight timeline` lists network changes, configuration edits, and node switches in the last hour to help correlate them with an issue.

## Detecting slowdowns and rising failures

A 300 ms delay can be normal for a distant node but slow for a nearby site. Insights compares against usual performance for the same network, site, and outbound.

- **Slower.** The connection falls outside its normal range, takes at least 1.5 times the usual median, and adds at least 100 ms.
- **More failures.** The failure rate reaches 10% and at least three times its usual value.

Isolated slow or failed connections are common. Only repeated anomalies unlikely to be coincidental count as problems. They become visible after 30 seconds. Shorter events are only recorded. Evaluation excludes the first 30 seconds after a network change or wake. Problem periods stay out of the baseline until a full day establishes a new normal.

A baseline takes roughly 20 connections or more. For new nodes and first visits, Insights can assess reachability but lacks a speed baseline. It shows counts until enough samples accumulate during normal use.

## Locating the problem

Once a problem is established, the kernel compares simultaneous connections to find a cause that explains all anomalies.

| Observations at the same time | Likely cause |
| --- | --- |
| One site affected, others through the same node healthy | Site |
| All traffic through one node affected, Direct or other nodes healthy | Node |
| Name resolution affected, already resolved connections healthy | Current network DNS |
| All traffic including Direct affected | Local network |

Anomalies with one cause become one problem. If a node fails, Insights lists the node once instead of every affected site.

When all traffic uses a single node with no comparison, Insights cannot distinguish a node problem from a local network problem. It reports either as possible. Direct traffic or another node provides the comparison needed to separate them.

A problem ends at the last observed anomaly. If it ended because connections stopped, recurrence within ten minutes counts as the same problem.

## Alerts

The home screen and `rivulet status` group Insights findings and other kernel notices by the action required.

| Level | Examples | Notifications |
| --- | --- | --- |
| Needs you | Selected node unreachable, group out of usable nodes, network sign-in required, capture changed externally, subscription close to expiration or out of data, empty rule set, Tailscale sign-in required, configuration update failed | On by default |
| Slower or failing more | Degraded node, site, DNS, or local network performance, low subscription data allowance, sustained connection limit | Off by default |
| Handled | The kernel switched approaches after failures such as unreachable IPv6 or QUIC | No notification. Use `rivulet status --all` |

Items disappear automatically after recovery. Configure each notification type in Settings. For network sign-in, the system opens a login page without an additional notification.

Reporting an unreachable node requires stronger evidence. At least two connections and three failed attempts must occur within 60 seconds while the network itself works. See [Automatic network adjustments](runtime-adaptation.md) for handled issues.

## Data retention

Records stay in the local state directory and are never uploaded.

| Data | Retention |
| --- | --- |
| Individual connections and events | 1 hour |
| Five-minute summaries | 48 hours |
| Hourly summaries | 8 days |
| Daily summaries and problems | 35 days |

For an issue several days ago you can see the time, cause, and affected sites, but individual connections have expired. Queries round to whole hours, or whole days for data older than eight days.

Records include visited sites. Anyone with access to this device, an account on the [web panel](panel.md), or a [paired device with viewing access](devices.md#three-permissions) can see them.

## Diagnostic reports

When seeking help, export a report for a selected period and decide who to share it with.

```sh
rivulet insight report --since 24h
```

The text report includes summaries, issues, and recent connections, events, and logs. Sensitive data receives the following treatment.

- Codes replace addresses, domains, and network names. The same domain uses the same code throughout a report so related events remain identifiable.
- Reports exclude passwords, keys, subscription URLs, accounts, device names, URLs, and file paths.
- Text that cannot be classified is removed, leaving some error messages incomplete.
- Node and app names remain visible. Add `--drop nodes` for node names containing personal information.

Individual connections and events cover only the last hour. Export promptly after a problem. Diagnostic Reports in the app provide the same content. See the [CLI reference](../reference/cli.md#diagnostic-reports) for options.
