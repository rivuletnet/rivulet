# Connections and troubleshooting

Each connection through Rivulet records the initiating app, matched rule, actual outbound, time spent at each step, and how it ended. Start here if a site won't open, an app bypasses the proxy, or speeds seem unusual.

This page focuses on individual connections and current problems. For performance over time, see [Insights](insight.md).

## Connection list

In the app, Insights › Connections lists active, recently closed, and blocked connections. Filter by app, site, outbound, or network. The CLI provides three lists.

```sh
rivulet flows list                 # Active
rivulet flows closed --since 10m   # Closed
rivulet flows rejected             # Rejected
```

Each entry includes the following information.

| Field | Meaning |
| --- | --- |
| Source | Initiating app or LAN device using the proxy port. Kernel downloads and latency tests also appear |
| Destination | Domain and port, or IP if the app connected by address or no name was found |
| Matched rule | Rule that chose the route, or the final route if none matched |
| Outbound | Actual node, endpoint, or Direct. Includes any group used |
| First byte | Time from accepting the connection until the first data arrives, indicating how quickly the site opens |
| Total | Uploaded and downloaded traffic |
| Reason | How the connection ended and which step failed, if any |

Connection details also show rule decisions, stage timings, resolved addresses, and network. See [Connection timing](insight.md#connection-timing) for the breakdown.

Keep the following in mind.

- App identification happens after connection setup. Short connections may lack app names. iPhone provides no app identity.
- App-initiated disconnects don't count as failures. Pages contact many domains. Failed analytics or ad requests usually don't affect the page.
- Some node protocols never report destination connection failures. These connections can appear to close normally without receiving any data.
- Individual records remain available for one hour. Earlier activity survives only as Insights summaries.

Close connections in the app's connection details or with `rivulet flows close`. Specify an ID or close a batch with filters such as `--site` or `--app`. Apps usually reconnect immediately under the current configuration.

## Why this route

`why` explains which destination and rule the current configuration would select. It simulates routing without opening a connection and also shows recent actual results for the target.

```sh
rivulet why example.com
rivulet why -v example.com              # Show every rule decision
rivulet why game.example.org:3478 --transport udp
rivulet why --flow 4211                 # Explain an active connection
```

The default is TCP port 443. A different UDP route appears alongside it. Simulations lack app identity and skip DNS resolution for IP conditions on domains unless you add `--resolve`. Either can cause differences from real traffic. Use a connection ID for a more accurate explanation.

You can also enter a domain on the app's Rules page to inspect its route.

## Make a test connection

`diagnose` makes one real connection from this device, checking capture, DNS, rules, outbound, and TLS certificate in order to identify the failing stage.

```sh
rivulet diagnose example.com
```

This generates traffic and works best while the issue is present. For UDP, it checks only that the outbound supports UDP. It cannot verify a peer response. The app's test action in search results or connection details does the same thing.

## Check the DNS answer

If a site resolves to the wrong address or you suspect the wrong resolver answered, inspect what an app would receive and which rule and server supplied it.

```sh
rivulet dns query example.com --origin hijack
```

Virtual addresses are normal for proxied names. For IP-only nodes, Rivulet [resolves addresses](../reference/config/dns/index.md) through the node at connection time. Connection details show the DNS server and outbound.

## Preview new rules

Before editing rules, test a configuration against recent real connections to see which routes would change.

```sh
rivulet rules preview new.jsonc
```

Overly broad conditions reveal sites you didn't intend to affect. Changing a route in connection details also previews affected connections first. This command only previews rules. To apply a configuration, see [Making and undoing changes](changes.md).

## Logs and events

Connection records explain individual sites. Logs and events show the kernel's own activity.

- **Logs** cover startup, configuration, downloads, and errors. The kernel keeps 1,000 entries in memory at `info` level by default. Use `rivulet logs level debug` for more detail until restart. Logs exclude passwords and keys but may include destinations.
- **Events** record state changes such as network switches, group member switches, and configuration updates. `rivulet insight timeline` lists events from the past hour for comparison with problem times. `rivulet events` streams new events.

```sh
rivulet logs -f --level warn
rivulet insight timeline
```

## When a site won't load

Work through these steps to narrow down the cause.

1. **Check for known problems.** `rivulet status` and the home screen list issues needing attention, such as unreachable nodes or a network requiring sign-in.
2. **Search for the site in Connections.** If nothing appears, traffic never reached Rivulet. Check the [capture method](capture.md).
3. **Read the result.** For a block or unexpected route, run `rivulet why -v <domain>` to find the matching rule and edit it.
4. **Identify the failing step.** If connecting to the node fails, switch nodes. For DNS failures, check `rivulet dns query`. If the node connects but the site fails, it may reject the node's address. Try a node in another region.
5. **For slow connections, find the longest stage.** Compare other outbound routes for the site in Insights to decide whether to switch nodes or wait for the site to recover.
6. **Retest after changes.** Confirm with `rivulet diagnose <domain>`. If unsure, try a [temporary change](changes.md#temporary-changes) first.

Browsers may reuse existing connections. Reload the page after editing rules or switching nodes.

For other common issues, see the [FAQ](faq.md).
