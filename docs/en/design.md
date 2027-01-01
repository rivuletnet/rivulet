# Rivulet's design

This document explains the problems behind Rivulet's design decisions, the options considered, and how the chosen solutions work. For fields and commands, see the [configuration reference](reference/config/index.md) and [CLI reference](reference/cli.md).

## Configuration

### Configure intent

Read through a typical proxy configuration line by line. Often only a dozen lines describe actual needs. Connect directly on the LAN, send company sites through the corporate network, and use a particular node for the rest. Most other lines make those choices work. DNS rules duplicate routing rules, node hostnames require separate resolution settings, and the virtual interface needs address ranges.

Mixing these details with intent has two consequences. Users need to understand how all the parts interact, and one mistake can cause an outage or leak. Moving to another device also means rewriting platform-specific settings.

Two approaches are common. Hiding the details behind a few switches simplifies setup but leaves unusual requirements impossible to express. Exposing every detail provides flexibility at a steep learning cost. Rivulet takes a third approach. You specify what you want and the kernel infers the rest. Every inferred setting comes with an explanation and an individual override. Explicit values always take precedence, so experienced users retain control.

The kernel infers only what follows from the configuration itself. Resolving a node's hostname must precede using that proxy or a cycle results. That decision is independent of preference. Whether sites in a particular country should go directly depends on where you are and what you want. Rivulet leaves that choice to you and ships no regional routing rules.

### Separating shared and local settings

Most requirements carry across devices, while listening ports, capture methods, and device keys differ. Combining everything in one file would require editing it before each transfer and risk sharing private keys by mistake.

Rivulet therefore separates settings into two files. Nodes, rules, and DNS form a shared configuration usable unchanged across devices. Ports, capture methods, and device keys stay local and survive changes of shared configuration. See [Default behavior](reference/config/index.md#default-behavior) for inferred settings.

### One maintainer per configuration

Many people use a provider's complete configuration with a few rules of their own. A common approach reapplies local overrides after every provider update. When the provider renames, removes, or reorders entries, overrides can silently stop working or apply in the wrong place.

Rivulet gives maintenance responsibility to either the provider or the user. The first edit to provider rules transfers ownership to you. Rules stop updating while nodes keep refreshing. You give up future provider improvements to the rules in exchange for a file that reflects what actually runs. For a short-lived change, use the temporary changes described below without taking ownership of the entire configuration.

## Capturing traffic

### Implementing a network stack

The virtual interface delivers IP packets. Forwarding requires reconstructing connections. A simpler approach rewrites packet addresses and passes them to the operating system's stack. It's mature and fast for direct connections. But when the OS establishes the connection, the app sees success before the actual destination is known to be reachable. It may have to wait for a timeout before trying another address.

Rivulet implements its own stack primarily to control when it acknowledges a connection. The kernel connects to the outbound first, acknowledges success only afterward, and rejects failures immediately. Owning connection state also lets a new process identify connections belonging to the old process during an upgrade. Tailscale and WireGuard share the same stack.

Peak direct throughput was a lower priority. Similar tools already approach practical limits there, and further gains would be hard to notice. The focus is overhead on encrypted paths, uninterrupted upgrades, and staying within phone memory limits. This makes Rivulet responsible for retransmission, fragmentation, and congestion control. Tests repeatedly exercise these with virtual interfaces that drop, reorder, and duplicate packets.

### Protecting connectivity

Proxy software changes routes, DNS, and system proxy settings. A crash that leaves them behind can take the entire device offline, cutting off access to troubleshooting advice too. Reliable recovery therefore takes precedence over feature coverage.

The kernel prefers settings that disappear with the process, such as virtual interfaces and their routes, which the OS cleans up on exit. For persistent settings such as the system proxy, it records original values on disk before making changes. The supervisor or next startup can restore them after interruption at any step. Settings already modified by other software stay untouched.

The same priority guides startup. If a rule set download fails and no copy is available, the kernel starts with an empty set. Temporary routing inaccuracies are less disruptive than an outage. Traffic goes directly by default between a crash and restart. If avoiding leaks matters more, the Linux and macOS services can block traffic instead. A kernel that cannot restart then requires manual network recovery.

### Keeping capture separate from configuration

Proxy ports, the system proxy, and virtual interfaces cover different traffic. People often switch according to current needs. Tying capture to the configuration could alter networking across the whole computer just by switching files.

The system proxy and virtual interface have independent local switches. Enable either or both. When both run, the kernel binds its own connections to physical interfaces to avoid loops through the virtual interface. Phones use the system VPN for system-wide capture. See [Device settings](reference/device.md).

## Rules

### Handling exceptions in the kernel

Rivulet keeps the familiar, easy-to-check model of evaluating rules from top to bottom until one matches. The difficulty is placing exceptions correctly. Forget the LAN and printers and routers may become unreachable. Omit overlay addresses and Tailscale may stop working.

LAN devices default to Direct and Tailscale devices to their endpoint. The kernel checks only rules explicitly covering these targets. Even global proxy mode leaves printer traffic alone. This example reaches both local devices and external sites.

```jsonc
{
  "nodes": [{ "name": "Tokyo", "type": "socks", "server": "tokyo.example.org:1080" }],
  "rules": [
    { "domain_suffix": "example.org", "to": "direct" },
    { "domain": "ads.example.net", "action": "reject" }
  ],
  "final": "Tokyo"
}
```

A rule can affect just part of that traffic. Blocking port 22 for a LAN device leaves other ports direct. External rule sets can block listed destinations but cannot change their routes on their own. A LAN address list that includes Tailscale ranges therefore won't break peer routing.

### Avoiding early acknowledgment for domain detection

Most rules match domain names, but virtual interface traffic arrives with only a destination address. Many tools recover names by sniffing the app's initial data. Apps send data only after connecting, so sniffing requires acknowledging the connection first and forfeits the benefit of waiting for outbound success.

The domain already appeared in an earlier DNS query. The kernel first looks up the address in its own previous answers. It inspects traffic only when no useful record exists and routing actually requires the name.

### Routing beyond the destination

A site might need different routes at home and work. A good browsing node may lack UDP support for games. Domains and IP addresses alone cannot express those needs, forcing repeated node or configuration switches. Rivulet therefore allows any combination of originating app, current network, source device, transport, and application protocol.

Different conditions within one rule must all match. Some tools group domains and addresses into categories with implicit alternatives within each. That shortens rules but requires readers to remember the categories. Rivulet makes OR explicit so the rule states its meaning directly.

Acquiring this information has costs. Identifying an app requires asking the OS, detecting a protocol requires waiting for data, and resolving a name may expose the site to the local network. The kernel evaluates cheaper conditions first and obtains extra information only if still necessary. Configurations without those conditions pay no such cost. For the same reason, IP conditions resolve domains only on explicit request.

After you select a proxy, lack of UDP support must never silently send app traffic directly, even if Direct belongs to the group. The group looks for another UDP-capable node and otherwise rejects immediately, giving the app a chance to try TCP. If a manually selected member disappears, only an explicit default member can switch traffic to Direct.

### Handling unknown values under negation

Some information may be unavailable. The OS might withhold the originating app, or the user may have denied access to Wi-Fi names. The condition then fails. Negation introduces a problem. Simply reversing that result would match “outside the office Wi-Fi” whenever the name was unreadable and could send traffic down the wrong route.

The kernel distinguishes unavailable information from a known mismatch. Indeterminate app, network, and ambiguous domain identities fail even under negation. Evaluation continues through later rules to the user-selected `final` if needed. `rivulet why` and connection details identify missing information.

### Choosing regional data

“Connect directly to domestic sites and proxy the rest” is a common policy. What counts as domestic depends on the user's location, and sources classify sites differently. Embedding one classification in the kernel would make that decision for everyone.

The kernel ships no regional database or preset regional routes. Instead, you choose sources and reference rule sets. Sets download and update independently, with direct support for sing-box, mihomo, and Surge files. Direct LAN access follows from the network itself, independent of region, so the kernel handles it.

### Making rule mistakes visible

In a long list, earlier rules can completely cover later ones, leaving people unaware that a rule never runs. Configuration checks flag only provably unreachable rules to avoid false alarms that obscure real issues. Each rule also tracks hits. A long-standing zero may indicate one worth removing. See [Rules](reference/config/rules/index.md) and [Groups](reference/config/groups.md).

## DNS

### DNS answers based on routes

Apps look up names before connecting, so the kernel must choose an address to return. Always returning real addresses would require local resolution for proxied sites, exposing names to the local network and potentially receiving manipulated answers. Always returning virtual addresses would preserve remote resolution but deprive direct connections of real addresses and leave apps using stale addresses after the proxy stops.

The appropriate answer depends on the connection's route. Existing routing rules already describe it, so DNS needs no duplicate rules.

| Route | Answer |
| --- | --- |
| Direct | Real address |
| Proxy or decision requiring an IP | Virtual address. Pass the name to the node for resolution at connection time whenever possible |
| Block | Empty answer |

Virtual addresses have a one-second lifetime. We also considered returning a virtual address first and replacing it once the real one became available. That would provide real addresses more often at the expense of memory and more complex state. A one-second lifetime already solved the main connectivity problem after stopping the proxy.

By default, IP rules skip address lookups for domains. Setting `resolve` requests a local lookup before comparison. Put domain rules earlier to reduce local queries.

### Keeping virtual addresses tied to the right site

Apps may hold stale addresses for a long time. Reassigning one to another site risks silent misdelivery, harder to detect than a failed connection. Each domain keeps the same address while the kernel runs. Only after exhausting the pool does the kernel reclaim addresses unused for at least five minutes. Automatic mappings live in memory and reset on restart, so a one-second lifetime encourages apps to query again quickly.

With an explicit `fakeip` server, the kernel records an allocation high-water mark on disk before allocating a batch of addresses. It saves name mappings in batches. Sudden power loss can erase recent mappings. After restart the kernel skips previously reserved addresses and rejects connections with no corresponding name.

For large mapping tables the kernel keeps a full snapshot and normally writes only subsequent changes. A clean exit merges those changes into the snapshot. Before process handover it also saves a full file. If the reservation file or a required snapshot is missing at handover, the new process suspends allocation until the files return. After an abnormal exit, downgrading directly to a version without snapshot support still skips reserved addresses but loses mappings stored only in the snapshot.

Virtual addresses can also conceal nonexistent domains because the kernel hasn't yet resolved the name when it answers. After a failed proxy connection the kernel checks with the domain's authoritative servers. It reports nonexistence only after an explicit answer. A timeout is inconclusive.

### Respecting explicit DNS choices

Browsers and operating systems may bypass this handling with encrypted DNS. Firefox and iCloud Private Relay provide public mechanisms for networks to signal that those features are unsuitable. Rivulet uses those conventions to direct them to system DNS. It leaves manually selected encrypted DNS accessible.

When the configuration specifies DNS servers, those settings govern queries. See [DNS strategy](reference/config/dns/index.md).

## Proxies and overlay networks

### Sharing one kernel

Phones allow only one VPN at a time, forcing a choice between a proxy and Tailscale. Computers can run both, but competing changes to routes and DNS often overwrite one another.

Both services need control of the same system settings, so tuning individual settings cannot fully solve the conflict. Rivulet implements Tailscale and WireGuard as kernel endpoints sharing the proxy's virtual interface. Rules decide where each connection goes.

### Implementing a Tailscale client

Embedding the official Go library would have been faster to develop. But the library sends sign-in, relay, and direct connectivity probes itself, preventing rule-based proxy routing on networks that cannot reach Tailscale servers directly. A second runtime also strains iOS memory limits. Rivulet implements the client in Rust and must track new upstream features individually.

The design minimizes configuration. After sign-in, peer addresses, names, and accepted subnets go to the endpoint automatically. Changes in membership update routing. Multiple tailnets can coexist. If the control server becomes unreachable, the client continues with the last saved information.

When you bring your phone home, a home subnet advertised over Tailscale becomes the current LAN. The kernel reaches it directly and automatically resumes Tailscale routing after you leave. Another network with the same range points those addresses at its own devices. On untrusted networks, use Tailscale addresses or device names. See [Endpoints](reference/config/endpoints/index.md).

## Network changes

### Visible and reversible adjustments

Networks can fail partially. IPv6 may have an address but no connectivity, or a firewall may drop QUIC. Apps wait for timeouts before trying alternatives, making pages slow. Proxy switches can help, but users must infer the cause from a slow page and remember to reverse changes on other networks.

The kernel can compare all connections, but hidden adjustments would be hard to correct. Each adjustment must meet three conditions. Users can inspect the finding and evidence, clear it manually, and rely on automatic reversal when evidence contradicts it. Explicit policies take precedence.

### Ruling out other explanations

A mistaken finding can disable a working feature and cause more harm than doing nothing. Failure counts alone are insufficient. One failing site may be at fault itself. Several failing together may simply reflect a brief outage.

For IPv6, the kernel looks for a failed IPv6 destination, then an IPv4 success, then another failed IPv6 destination. The intervening success demonstrates network availability. Two distinct targets help exclude a single-site problem. Detecting blocked QUIC and dropped large packets follows the same reasoning with different evidence.

Networks requiring sign-in are especially easy to misidentify. Hotel Wi-Fi intercepting all connections before login resembles simultaneous failure of every node. Before sending a login page directly, the kernel requires evidence beyond node failures, such as multiple sites redirecting to the same host.

### Rechecking findings

After a switch, the original path no longer carries traffic, making recovery invisible. Scheduled tests would wake phones periodically and contact sites the user never opened. Rivulet reuses real traffic instead. The app uses the alternative while the kernel tries the original method alongside it. Success clears the finding. Without traffic, rechecks pause and no apps are affected.

Findings persist per network so returning to the same Wi-Fi can reuse them. Network information becomes an irreversible local identifier without requiring location permission. Cellular conditions vary by location, so cellular findings stay off disk.

### Abandoning dead connections promptly

A network change, sleep, or router restart can invalidate connections silently, leaving apps waiting. Closing too early risks interrupting usable connections, especially during frequent short sleeps on phones.

The kernel closes only with evidence. The original interface or address may have disappeared, or all other connections through a node may receive data while one stays silent. Sessions survive short sleeps. Longer sleep counts as a network change. See [Automatic network adjustments](guide/runtime-adaptation.md) to inspect and clear findings.

## Configuration hot reload

### Keeping connections alive through edits

Most connections on a device may pass through the proxy. Restarting on every rule edit would interrupt calls, downloads, and remote sessions, discouraging people from tuning settings. Agents can make edits more frequent, amplifying the problem.

Rivulet treats configuration as a description of desired state. The kernel compares it with current state and rebuilds only changed components. Listening ports, the virtual interface, Tailscale sign-in, and unchanged nodes stay in use. Retired components stop accepting new connections and remain until their last connection ends.

### All changes take effect together

Partially applied configurations are especially hard to diagnose. The kernel prepares the entire new state before committing. Any failure discards the change and leaves the original configuration running. The file write and switch are coupled. If writing fails, the switch never happens, keeping the file and running state consistent.

The app, CLI, web panel, and agents use the same process. A request can name the revision it started from. The kernel rejects stale revisions so two agents working concurrently can avoid overwriting each other.

### Treating existing connections according to intent

No single policy fits every change. People often switch nodes manually because one is failing and want immediate effect, so the default closes connections on the original node. Automatic groups switch on the kernel's initiative and preserve connections. App rule edits close only connections whose routes change. CLI edits preserve connections by default and let the user request disconnection.

Preview affected settings before applying or test new rules against recent real connections. Some changes still interrupt connections. See [Hot reload](reference/cli.md#hot-reload).

## Seamless updates

### Running the old and new processes together

Updating the kernel requires replacing the entire process. A conventional restart interrupts connectivity on each update. People tend to postpone disruptive updates, delaying fixes.

One way to avoid interruption would be to migrate active connections to the new process. But keys, counters, and unacknowledged data are scattered across protocol implementations. A single inconsistency could corrupt traffic. Every implementation change would also require compatibility between old and new formats. Rivulet briefly runs both processes. The new one takes over listening ports and the virtual interface for new connections. The old one finishes existing connections before exiting. This makes correctness easier to ensure at the cost of roughly twice the usual memory during overlap.

### Keeping rollback possible until confirmation

A failed update should leave the network as usable as it was before. The old process retains every resource until the new process finishes preparing and receives confirmation. A crash, timeout, or invalid configuration in the new process leaves the old one operating normally.

Some interruptions remain. The old process stays for up to ten minutes by default. Two processes cannot share one Tailscale identity simultaneously, so Tailscale connections close during handover. Incompatible handover versions require a restart. Windows supports handover only for installed system services. On phones, the system reconnects the VPN during app updates. See [Upgrades](reference/cli.md#upgrades) for commands and requirements.

## Reversing changes

### Making experiments reversible

Troubleshooting often requires trying a change. Editing the file directly makes it easy to forget to undo it. Keeping edits only in memory loses them on restart and leaves the file out of sync.

Changes therefore take one of two forms. Either write to the file or apply a temporary overlay. An optional expiration automatically removes the overlay, and its timer survives restarts. Unrelated file changes still take effect. A conflict invalidates the temporary change to prevent it silently overriding the file. Once a change works, you can save it permanently.

### Offline rollback

A configuration mistake can immediately cut off internet access, making online recovery useless. Each configuration keeps local revisions recording time, operator, and content. Rollback restores comments too. The app and CLI edit only relevant lines, preserving handwritten comments and formatting so history shows the actual changes. See [Configuration edits and temporary changes](reference/cli.md#configuration-edits-and-temporary-changes).

## Insights

### Learning from real traffic

An app may report only a timeout, leaving the user unable to distinguish a node failure from a site or local network problem. Conventional latency tests use a fixed destination. A good result says little about the site in use and cannot reproduce last night's problem.

For traffic passing through it, the kernel already sees the time spent on name resolution, reaching the node, connecting from the node to the site, and waiting for a response. Insights uses these real observations to answer questions like “Why was it slow at nine last night?” without periodic site visits. The trade-off is that no traffic means no assessment, and confirming recovery requires a successful new connection.

A few features do generate traffic. They include manual tests and diagnostics, tests by active automatic groups, router latency measurements, site icon downloads for the app, and the rechecks described above.

### Comparing with a baseline

Three hundred milliseconds can be normal for a distant node but slow for a nearby site. A fixed threshold would constantly raise false alarms on some networks and miss problems on others.

The kernel compares with normal performance on the same network, site, and outbound. Data from a problem period stays out of the baseline to avoid treating a persistent fault as normal too quickly. New sites and nodes lack a baseline, so initially only reachability can be assessed.

### Ruling out coincidence before finding a cause

Even healthy networks have occasional slow connections. Alerting on each one would soon train people to ignore all alerts. The kernel estimates the likelihood of chance anomalies and reports a problem only when that likelihood is low enough. Even dozens of simultaneous failures from a single page load may be insufficient evidence.

The kernel then compares other connections at the same time. A problem limited to one site suggests that site. Failures through one node alongside healthy direct traffic point to the node. If even direct traffic fails, the local network is implicated. With all traffic on one node there is no comparison. The kernel reports that ambiguity without guessing.

### Alerts for actionable issues

When a node fails, dozens of sites can fail with it. Listing each site would obscure the cause. The kernel merges related anomalies into one problem and, once it identifies a node failure, stops listing each site separately.

Alerts focus on issues people can act on, such as an unreachable selected node, an expired subscription, or a network requiring sign-in. They clear after recovery. Issues the kernel can handle itself stay available for inspection without prompting.

### Keeping records on the device

Records include visited sites, so they stay local. Rivulet collects no usage data. Individual connection records last only one hour. Longer periods retain summaries.

Users can export a diagnostic report when seeking help. Lists of sensitive patterns inevitably miss cases, so Rivulet includes only data it can classify and removes unknown text. Addresses and domains become codes by default. This also omits some error information. A paired device with viewing permission can see these records too. See [Insights](reference/cli.md#insights) for metrics.

## Multiple devices

### Independent devices

Computers and phones run the same kernel. Routing, DNS, Tailscale, and Insights run locally. The phone connects independently and keeps working when the computer shuts down.

Their operating environments differ. Writing rules on a small screen is inconvenient. Mobile systems lack an accessible CLI for agents and manage the VPN themselves, preventing other programs from toggling it. Some problems happen only on the phone, such as a slowdown limited to cellular data or a mini app that won't open. Reproducing them on a computer may be impossible.

Multi-device support therefore focuses on maintaining a phone's configuration on a computer and inspecting what actually happened on the phone from that computer.

### Following a single source of edits

Two-way sync sounds convenient, but rule order affects results. Automatically merging simultaneous edits can create a configuration neither side wrote. Rivulet uses one-way following. Choose a configuration on a source computer. A phone or another computer keeps a copy and refreshes it automatically when the source changes, without repeated imports.

Only configuration content transfers. Followers store their own copies and keep the latest received version when the source is off or unreachable. They also retain the previous version if an update cannot run locally. Ports, capture methods, device keys, and temporary changes stay local. Each device chooses its own node.

Edit rules on the source device. If you have a node just for the phone, you can add it there and keep it across source updates.

### How devices connect

Devices connect directly. Rivulet provides no account system or relay server. On the same LAN, no account or public address is needed, provided the firewall and router allow peer communication. Away from home, both devices need the same Tailscale network to continue syncing and viewing each other. Without Tailscale, followers still get online normally and refresh when they return to the same LAN.

At first connection, scan a QR code or enter a pairing code. Both devices store each other's public keys. Future connections are encrypted and accept only paired peers.

### Separate permissions for paired devices

Recognizing a device shouldn't grant it control. A work computer might need to accept management without being able to manage other devices. Each device therefore grants separate, one-way permissions, all off by default. The exception is choosing to follow during pairing. The computer showing the code grants permission to follow immediately, saving a separate step. Share that code only with someone trusted to receive the full configuration.

| Permission | Peer capabilities | Device granting access |
| --- | --- | --- |
| Allow access | View status, connections, and visited sites without passwords | Computer or phone |
| Manage | Also switch nodes, edit rules, and switch configurations | Computer only |
| Allow following | Retrieve the entire configuration including node passwords | Computer only |

A device being viewed shows the viewer's name and allows immediate revocation.

A remote rule edit can cut contact and make remote undo impossible. After applying a change, the initiator must confirm over a fresh connection. Missing the deadline triggers automatic rollback even if the kernel restarts in the meantime. If another operation subsequently changes the same content or the file becomes unwritable, the change remains and the managed computer shows a warning.

### Sharing with other people

Following suits your own devices, which should receive ongoing updates. Sharing gives someone else an independent copy. Configurations contain node passwords and chat services can retain files indefinitely, so shared content is encrypted with a passphrase. Communicate it through a separate channel. On the same LAN, devices can transfer directly after comparing four digits on both screens to check for impersonation. See [Pairing and sharing](reference/cli.md#pairing-and-sharing).

## Control interface and agents

### Keeping decisions in the kernel

Independent interpretations by the app, CLI, and web panel could give different answers to the same question. Rivulet centralizes rule evaluation, problem attribution, and configuration validation in the kernel. Interfaces present the results consistently. Headless servers retain full functionality.

### Agents use the same CLI

More people are asking agents such as Claude Code and Codex to edit configurations and troubleshoot networks. With only a file, an agent can guess from experience but cannot verify the outcome. A separate plugin or service would require changes to the user's agent environment and ongoing synchronization with the CLI.

Agents use the same CLI as people. Help describes what each command solves. Errors include causes and suggested next commands. Agents can read these and proceed without additional installations. Query commands mask passwords, keys, and subscription URLs by default to keep them out of agent conversations.

### From diagnosis to verification

The features above work together. For a site that won't open, an agent can follow these steps.

1. **Diagnose.** Insights has already recorded where connections slowed or failed. Rule evaluation explains the route. The agent can use actual connections without asking you to recount symptoms or waiting for a recurrence.
2. **Preview.** Inspect which file lines and connection routes would change. Overly broad conditions become apparent at this stage.
3. **Try the change.** Use a temporary overlay with automatic expiration when unsure. Save to the file once confident.
4. **Apply and verify.** Hot reload keeps unrelated connections running. The agent can immediately check new connections and adjust the change if needed.
5. **Record.** History identifies the agent and the edits it made. You can roll back later.

You can follow the same process in the app. Both interfaces see the same data and findings.

### Agents troubleshooting phones

The agent runs on a computer and accesses a paired phone. Once the phone allows viewing and keeps its VPN running, the agent adds the device name to the same commands to inspect connections, matched rules, and Insights. The phone identifies the computer viewing it.

Peer access to a phone is read-only. If the phone follows this computer's configuration, the agent edits the source on the computer, waits for the phone to update, and checks its connection records for recovery. Otherwise the agent can explain the cause and you make the change on the phone. Tests and diagnostics initiate connections and cannot run remotely.

### Undoing changes without repeated approval

Approving every agent edit may look reassuring, but frequent confirmations can become habitual clicks. Rivulet provides a safeguard after the change. The macOS and Windows apps immediately identify the agent and summarize its edits, with one-step undo available for an hour. Undoing a source edit also restores following phones. Later file edits prevent undo from overwriting new content.

Agent names come from their runtime environment for attribution only. They provide no security guarantee. Programs running local commands have the user's privileges. See [Control interface](reference/control.md) for the protocol and [Working with agents](guide/agent.md) for usage.

## Resource usage

An always-running proxy consumes battery and memory in the background. Phones have tighter limits. On iOS the system can terminate a network extension above 50 MB, causing a sudden loss of connectivity.

Each feature must account for idle costs from the start. The kernel minimizes fixed background polling. Automatic groups test only while active, traffic accounting runs only when data flows, and the OS reports network and file changes. Buffers and records have fixed limits. At capacity, older records are discarded or idle connections closed. Statistics aggregate in memory before batched disk writes. A crash may lose the last few minutes of statistics without compromising configuration or system settings recovery.

### Advertising free space early with small windows

Consider Naive over HTTP/2 on iOS. Each stream can receive up to 2 MiB and the entire connection shares 4 MiB. Waiting until half a stream's window has been read before notifying the sender can exhaust the remaining 1 MiB before the update arrives. Faster links and longer round trips make stalls more likely.

The kernel updates stream windows every 256 KiB read and the connection window every 512 KiB. When several streams exhaust their shared window, even a small read immediately returns that space to the sender. A paused video is then less likely to stall a page on the same connection. Unread data still occupies its original space.
