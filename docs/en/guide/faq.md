# Frequently asked questions

## Connections

### Why won't a site open with Rivulet running?

Three common causes are a blocking rule, a node that cannot reach the site, or failed name resolution. This command tries a real connection and identifies the failing step.

```sh
rivulet diagnose example.org
```

In Insights › Connections, search for the domain, select the site, and run a test. If no connections appear, test the search domain directly. Edit the rule if it blocks the site. Switch nodes if the node can't reach it. If other sites on that node fail too, the node is usually responsible. See [When a site won't load](connections.md#when-a-site-won-t-load) for the full procedure.

### Should I enable the system proxy or TUN?

Usually TUN alone is enough. It captures all traffic, including apps without proxy support, UDP, and DNS queries. It requires administrator privileges.

The system proxy affects only apps honoring system settings. It usually suffices for browsers. You can enable both without handling any connection twice. Phones always use the system VPN. See [Three methods](capture.md#three-methods).

### Why is an app bypassing the proxy?

First search for the app or domain in Insights › Connections.

- No record means the traffic never reached Rivulet. Apps ignoring system settings bypass the system proxy. Enable TUN. On Android also check VPN app selection.
- A record means capture worked. Rules chose the route. Check the matching rule with `rivulet why -v <domain>`.

### Why is browsing slow despite good latency tests?

A latency test transfers very little data to one fixed URL. It reflects round-trip latency through the node and tells you little about bandwidth or performance to other sites.

Select the site in Insights › Connections to see whether time went into resolution, the node, the site, or data transfer, and compare other outbounds. See [Connection timing](insight.md#connection-timing).

### Why do I need to reload a page after switching nodes?

By default, manually switching nodes closes that group's connections on its previous node to move apps immediately. Pages still loading need a retry.

To keep connections, set the group's [`connection_policy`](../reference/config/groups.md) to `preserve` or choose to preserve them when switching. Automatic groups preserve connections by default.

### Why won't games or voice calls connect?

These apps use UDP and some nodes support only TCP. If only Direct supports UDP, a group rejects UDP rather than switching to Direct automatically. Check with the following command.

```sh
rivulet why game.example.org --transport udp
```

Add a UDP-capable node to the group or [create a separate UDP group](../examples/index.md#a-separate-node-for-games-and-voice). HTTP nodes lack UDP support. Naive requires separate setup.

### Why do pages pause for several seconds before opening?

IPv6 or QUIC may be unreachable on this network. Apps wait for a timeout before trying another method. Once Rivulet detects this from real traffic, it uses the working method directly for subsequent visits.

`rivulet networks conclusions` lists current findings. If you suspect a mistake, clear them with `rivulet networks clear current`. See [Automatic network adjustments](runtime-adaptation.md).

### How do I open a hotel or airport Wi-Fi login page?

Once Rivulet detects a sign-in requirement, the login page goes directly. If parts still fail to load, send all traffic directly for ten minutes with this command.

```sh
rivulet networks bypass-portal
```

The app's alert offers the same action. Normal routing resumes automatically after sign-in.

### Why can't I reach LAN devices?

LAN traffic goes directly unless a rule explicitly matches a device address or name. Check with `rivulet why -v 192.168.1.10`.

Only `.lan`, `.local`, and `.home.arpa` default to local network resolution. Other suffixes need [DNS rules](../reference/config/dns/rules.md). Android 17 and later also require Nearby devices permission.

On Android the current Wi-Fi subnet bypasses the VPN. Casting, printing, and NAS access work as usual outside routing rules.

### Why can't I reach a Tailscale device?

Run `rivulet tailscale status` to confirm local sign-in and peer availability, then test with `rivulet tailscale ping <device>`.

- Wake an offline peer.
- For an online but unreachable peer, check its firewall and Tailscale access controls.
- To reach its subnet, approve subnet routes in the admin console and enable [`accept_routes`](../reference/config/endpoints/tailscale.md) locally.

### How can I check for DNS leaks?

Proxied domains normally resolve at the node. For IP-only nodes, Rivulet sends [encrypted queries](../reference/config/dns/index.md) through the node. Inspect the answer an app would receive and the reasoning behind it with this command.

```sh
rivulet dns query example.org --origin hijack
```

Local lookups can expose names to the current network's DNS in these situations.

- Domains routed directly.
- Domains that rules with `resolve` must look up before checking IP addresses. Put domain rules first to reduce these queries.
- TCP and UDP through MASQUE or Tsubasa and UDP through TrustTunnel require IP addresses, so address resolution takes place on this device.

To route these lookups through a proxy explicitly, [specify DNS servers](../reference/config/dns/index.md#choosing-servers). Queries then follow your settings.

### Why does Insights show failures when the page works?

One page may contact many domains. Failures on analytics and advertising domains rarely affect usability. Isolated failures appear gray. Only failures related to an active problem appear red.

## System and permissions

### Are network settings restored after a crash?

Yes. The service supervisor or next startup restores them. You can also run `sudo rivulet cleanup`. See [After exit or a crash](capture.md#after-exit-or-a-crash). Traffic goes directly in the meantime by default. Linux and macOS services can [block it after a crash](capture.md#blocking-traffic-after-a-crash).

### Why does TUN require administrator privileges?

Creating virtual interfaces and changing routes are system operations. Approve service installation once to toggle capture without further prompts. A proxy port alone needs no administrator privileges. The macOS system proxy still requires them.

### Can I run another VPN at the same time?

Phones allow one VPN. Starting another disconnects Rivulet. Computers can run several, though competing full-tunnel routes may conflict. See [Using another VPN](capture.md#using-another-vpn). Configure Tailscale and WireGuard as [endpoints](../reference/config/endpoints/index.md) to share one VPN with proxies.

### Does Rivulet upload browsing history?

No. Records stay local. Individual connections last one hour, problems and summaries up to 35 days. Remote panel users and authorized paired devices can view those records. Reports are generated only on export, with addresses and domains replaced by codes by default. See [Data retention](insight.md#data-retention).

## Subscriptions and configuration

### What happens when a subscription update fails?

Existing nodes remain active and the kernel retries automatically. Check the reason with `rivulet subscriptions list`.

For HTTP 401, 403, 404, or 410, the URL may have expired. Request a new one from the provider. Some URLs work only briefly after website sign-in. Run `rivulet subscriptions update <subscription>` during that window.

### Why did my provider's rules stop updating?

The first edit to provider rules, groups, or DNS transfers maintenance to you. Only nodes keep updating. To discard local edits and return to provider updates, run `rivulet managed hand-back` or restore provider management in Configuration.

### Why didn't a rule take effect?

Enter a domain on the Rules page to inspect its route. Typing alone triggers no DNS query. If resolution is pending, press Return or choose Resolve to continue.

An earlier rule may already have matched. `rivulet why -v <destination>` explains each rule's result and `rivulet config check` identifies unreachable rules.

Other common causes include missing `resolve` on IP rules for domain destinations, incomplete rule set downloads, or existing connections retaining their routes after CLI edits.

### How can I undo a configuration mistake?

`rivulet config history` lists revisions. `rivulet config rollback <generation>` restores a revision including file comments. In the app use version history in Configuration. For temporary changes and agent edits see [Making and undoing changes](changes.md).

## Platforms

### Which features vary by platform?

Rules, nodes, DNS, and Insights work alike across platforms. Capture methods, app and Wi-Fi name routing, CLI availability, and preserving connections during updates vary. See [Platform differences](platforms.md).

### Why does Android disconnect after screen lock?

Battery saving can stop the VPN. Complete the checklist in Settings for staying connected while locked. See [Android background limits](platforms.md#android-background-limits).

### Do iPhone push notifications use the proxy?

By default they enter the VPN on Wi-Fi and go directly on cellular. The Apple Push setting controls this. Restore the system default if notifications slow down or disappear. See [Apple push notifications](platforms.md#apple-push-notifications).

### Why can't my phone connect to a paired computer?

The devices need to share a network or reach each other over Tailscale. Check the following as well.

- The computer's firewall allows incoming connections. Block all incoming connections on macOS prevents phone access.
- On iPhone or Android 17 and later, Rivulet has local network access.
- If following a configuration, the computer allows this phone to follow.
