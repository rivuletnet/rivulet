# Command-line reference

`rivulet run` starts the kernel. Most other commands inspect or control a running kernel. CLI help and output are in English. This page lists all commands and explains behavior and limits beyond `--help`. Follow the links to feature guides for background and usage. Run `rivulet <command> --help` for options. For scripts and clients, see [Control interface](control.md).

By default, the system service requires privileges for both queries and changes. Prefix `rivulet` with `sudo` on Linux and macOS, or use an administrator terminal on Windows. Administrators can grant specific users full control through `control.unix_users` in [Device settings](device.md#control-interface).

## Command overview

| Command | Purpose | Example |
| --- | --- | --- |
| `rivulet status` | Kernel, network, and items needing attention | `rivulet status` |
| `rivulet why` | Route and reason for a destination | `rivulet why example.com` |
| `rivulet diagnose` | Test a connection and identify the failing step | `rivulet diagnose example.com` |
| `rivulet flows` | Inspect and close connections | `rivulet flows closed --since 30m` |
| `rivulet networks` | Remembered networks and findings | `rivulet networks conclusions` |
| `rivulet insight` | Long-term site, node, and network performance | `rivulet insight problems --since 24h` |
| `rivulet dns` | Resolve names through the kernel | `rivulet dns query example.com` |
| `rivulet nodes` | Node performance and latency tests | `rivulet nodes test` |
| `rivulet groups` | Outbound groups and manual selection | `rivulet groups select Proxy Tokyo` |
| `rivulet mode` | Inspect or change routing mode | `rivulet mode rule` |
| `rivulet capture` | Toggle the system proxy and virtual interface | `rivulet capture set tun on` |
| `rivulet standby` | Pause or resume proxying | `rivulet standby on` |
| `rivulet config` | Check, preview, apply, and roll back configurations | `rivulet config plan` |
| `rivulet overlays` | Temporary changes | `rivulet overlays add --for 10m patch.json` |
| `rivulet changes` | Undo an agent or paired device change | `rivulet changes undo` |
| `rivulet profiles` | Manage multiple configurations | `rivulet profiles select Work` |
| `rivulet managed` | Provider-maintained configurations | `rivulet managed update` |
| `rivulet device` | Device settings | `rivulet device show` |
| `rivulet rules` | Rule hit counts and previews | `rivulet rules list` |
| `rivulet rule-sets` | Rule set status, updates, and lookups | `rivulet rule-sets match example.com` |
| `rivulet subscriptions` | Node subscriptions | `rivulet subscriptions update Provider` |
| `rivulet devices` | Paired devices and permissions | `rivulet devices pair` |
| `rivulet follow` | Follow another device's configuration | `rivulet follow start Study Daily` |
| `rivulet share` | Share an encrypted configuration | `rivulet share seal work.jsonc > work.rivulet` |
| `rivulet tailscale` | Tailscale sign-in, status, and files | `rivulet tailscale status` |
| `rivulet logs` | Kernel logs | `rivulet logs -f --level warn` |
| `rivulet events` | Stream events | `rivulet events --kind network_changed` |
| `rivulet run` | Start the kernel in the foreground | `rivulet run -c config.jsonc` |
| `rivulet supervise` | Start the kernel and restart it on failure | `rivulet supervise -c config.jsonc` |
| `rivulet service` | Install and manage the system service | `sudo rivulet service install` |
| `rivulet cleanup` | Restore leftover system network changes | `sudo rivulet cleanup` |
| `rivulet update` | Check for and install updates | `rivulet update` |
| `rivulet upgrade` | Replace the running kernel with another binary | `rivulet upgrade` |
| `rivulet version` | Build number and handover version | `rivulet version` |
| `rivulet paths` | Files and directories in use | `rivulet paths` |
| `rivulet passwd` | Generate a password hash for a control account | `rivulet passwd` |
| `rivulet licenses` | Licenses and third-party notices | `rivulet licenses` |

You can omit `list` or `status` in command groups that provide them. For example, `rivulet nodes` means `rivulet nodes list`.

## Conventions

- **Exit status.** Success returns 0, execution failure 1, and usage errors 2. A successful command can report an unreachable destination or failed download. `diagnose`, `nodes test`, `rule-sets update`, and `managed update` still return 0. Scripts should inspect the output.
- **`--json`.** Standard output contains a single JSON value, or one per line for `events` and `logs -f`. Failures write `{"error":{…}}` to standard error. See [Errors](control.md#errors).
- **Credentials.** Passwords, keys, and subscription URLs appear as `(redacted)`. Add `--show-secrets` to reveal them. You cannot write content containing `(redacted)` back to the configuration through the CLI. Some commands intentionally return unmasked secrets. `config import`, `config convert`, and `share open` return complete configurations. `share seal` returns the passphrase, alongside the ciphertext in the same result with `--json`. `devices pair` prints a pairing code.
- **Numbering.** Human-readable output numbers rules from 1. Positions in `--json` and patches start at 0.
- **Time.** Output uses local time, or Unix milliseconds in `--json`. `--since` and `--until` accept durations (`30m`, `7d`) or local times (`21:00`, `2026-12-23T21:00`).
- **Destinations.** Specify a host, `host:port`, or URL. The port defaults to 443. Enclose IPv6 addresses in brackets when including a port, as in `'[2001:db8::1]:8443'`.
- **Table width.** Terminals truncate long names. Use `--wide` for all columns and full names. Pipes and files receive untruncated output.
- **Attribution.** Each change records its operator. Specify a name with `--actor`. Otherwise the command itself is recorded, or the agent's name when run by Claude Code, Codex, or a similar agent.

## Starting and stopping

```sh
rivulet config check        # Validate without starting
rivulet run                 # Use config.jsonc in the configuration directory
rivulet run -c path/to.jsonc
```

Enabling the virtual interface requires root or an administrator terminal on Windows. Invalid configuration, busy ports, or another kernel using the same directory cause `run` to explain the failure and exit with 1.

`config check` performs startup validation without downloading remote content. Notices and warnings, such as a rule completely covered by an earlier rule, leave exit status unchanged.

| Signal | Effect |
| --- | --- |
| `SIGHUP` | Reload and apply the configuration, keeping existing connections |
| `SIGINT`, `SIGTERM` | Restore system network settings and exit. Wait up to one second for existing connections, adjustable with `--shutdown-timeout` |

### Directories

| Purpose | Standard user (Linux, macOS) | root (Linux / macOS) |
| --- | --- | --- |
| Configuration | `~/.config/rivulet` | `/etc/rivulet` / `/usr/local/etc/rivulet` |
| State | `~/.local/state/rivulet` | `/var/lib/rivulet` / `/usr/local/var/lib/rivulet` |
| Cache | `~/.cache/rivulet` | `/var/cache/rivulet` / `/usr/local/var/cache/rivulet` |
| Runtime | `$XDG_RUNTIME_DIR/rivulet` on Linux, `$TMPDIR/rivulet` on macOS | `/run/rivulet` / `/var/run/rivulet` |

Standard user directories respect variables such as `XDG_CONFIG_HOME`. On Windows, standard user configuration lives in `%APPDATA%\Rivulet` and other data in `%LOCALAPPDATA%\Rivulet`. The system service and administrator-run kernels use `%ProgramData%\Rivulet`.

Override locations with `--config-dir`, `--state-dir`, `--cache-dir`, and `--runtime-dir`, or the corresponding `RIVULET_CONFIG_DIR`, `RIVULET_STATE_DIR`, `RIVULET_CACHE_DIR`, and `RIVULET_RUNTIME_DIR` variables. `rivulet paths` shows the running kernel's actual paths. Without permission to connect to the service, it reports insufficient access and lists default service directories.

Configuration files contain node passwords. Restrict access to the owner (`chmod 600`). An older build refuses to start with a state directory written by a newer one. Update the binary and keep the files intact.

If an individual state file is corrupt, the kernel renames it in place to `<original>.unreadable-<time>`, logs the path, and starts with defaults. It keeps the last two copies per file.

### Traffic capture

```sh
rivulet capture set system-proxy on
rivulet capture set tun on
rivulet capture status
```

See [Capturing traffic](../guide/capture.md) for both switches. The system proxy automatically uses the sole available `mixed` or `http` listener. If several exist, select one with `--inbound`. Disabled local proxies are excluded.

A failed change restores both switches to their previous states. Repeating a setting reapplies it and can restore settings changed by another program.

### Standby

`rivulet standby on` pauses work without exiting the kernel. `rivulet standby off` resumes. `rivulet standby status` shows the current state. See [Standby](../guide/running.md#standby) for what stops.

### Cleaning up leftover changes

Normal shutdown restores all system network settings. After a forced exit, the next startup restores remaining changes. You can also run cleanup manually.

```sh
sudo rivulet cleanup
```

Cleanup refuses to run while the kernel is active. Repeat any `--state-dir` used at startup. Incomplete cleanup exits with 1 and can be retried. Cleanup also releases [traffic blocking after a crash](../guide/capture.md#blocking-traffic-after-a-crash).

## System service

```sh
sudo rivulet service install                        # Use config.jsonc in the system configuration directory
sudo rivulet service install --config /path/to.jsonc
rivulet service status
sudo rivulet service uninstall                      # Keep configuration, state, and cache
sudo rivulet service uninstall --purge              # Also remove state and cache
```

`service install` waits up to 30 seconds for the new kernel to respond after startup or handover. When updating a running service, the handover request has a separate 65-second timeout. If startup fails or times out, follow the instructions to inspect service logs.

See [Run modes](../guide/running.md#run-modes) for differences from other ways of running. On Windows, run the same commands without `sudo` in an administrator terminal.

- **Configuration location.** The directory containing the configuration and all parent directories must belong to root and be unwritable by other users. Otherwise installation fails.
- **Binary copy.** Installation copies the executable to a system directory. Moving or rebuilding the original leaves the service unchanged.
- **Uninstalling.** On Linux, service removal deletes the service's copy. The manually installed `/usr/local/bin/rivulet` from the quick start remains even with `--purge`. Remove it with `sudo rm /usr/local/bin/rivulet` if no longer needed.
- **Reinstallation.** With unchanged service arguments, running `install` again [upgrades](#upgrades) to the new binary while preserving connections. Changed arguments or `--restart` restart the service.
- **Control permissions.** By default only root controls the service. `--allow-console-user` also permits the current desktop user on macOS and Windows. List permanent users in `control.unix_users` in device settings.
- **App integration.** On macOS, the app-registered service and CLI-installed service cannot run together. `install` refuses if the former already exists.
- **Status.** Without an installed service, `service status` exits with 1. With `--json` it returns 0 and reports `service.not_installed` in `reason.code`.

On macOS, logs are in `/usr/local/var/log/rivulet/rivulet.log`. On Linux, run `journalctl -u rivulet`. Windows uses `%ProgramData%\Rivulet\log\rivulet.log`.

### Restart policy

The service runs `rivulet supervise`, which can also run independently in a container, for example. After ten seconds without a response, it terminates the kernel, restores system network settings, and restarts it. Recovery from a hang normally takes up to about 30 seconds. Traffic goes directly during recovery unless you [block it](../guide/capture.md#blocking-traffic-after-a-crash).

If the kernel fails within a minute of startup five times in succession, restarts stop, network settings remain restored, and `rivulet service status` shows why. After correcting the problem, restart the service or send the reload signal.

```sh
sudo launchctl kill SIGHUP system/dev.rivulet.service               # macOS
sudo systemctl kill --kill-whom=main -s HUP rivulet                 # Linux
sc.exe control rivulet paramchange                                  # Windows
```

When the kernel is healthy, this signal reloads its configuration.

## Checking status

```sh
rivulet status          # Kernel, configuration, network, active nodes, traffic, and items needing attention
rivulet status --all    # Also show memory breakdown and automatically handled items
```

If no action is needed, the command shows `nothing needs you`. Otherwise it lists items in priority order, with suggested commands where available. `needs you`, `slower or failing more`, and `handled` correspond to the app's three [alert levels](../guide/insight.md#alerts).

## Configuration edits and temporary changes

```sh
rivulet config plan                       # Preview components, affected connections, and inferred settings
rivulet config apply                      # Apply the configuration file
rivulet config edit patch.json --dry-run  # Preview a patch before editing the file
rivulet config edit patch.json
rivulet overlays add --for 10m patch.json # Temporary change, expires in ten minutes
rivulet overlays list
rivulet overlays rm 2                     # Undo early
rivulet config facts                      # Effective values and their sources
```

`config edit` preserves comments and formatting. If you edited the file after the kernel read it, the command refuses to write. Run `rivulet config apply` first.

See [Making and undoing changes](../guide/changes.md) for previews, temporary changes, and history.

`overlays add` first checks whether the patch could be written to the current file. If so, run `rivulet config edit patch.json --replace-overlay 1` as prompted, substituting the temporary change ID for `1`. A single revision writes the patch and ends the temporary change. A failed write leaves it active until the original expiration.

Provider-managed rules can still use temporary changes. To take over rule maintenance, run `rivulet managed takeover` and confirm before saving the patch. Rule updates from the provider then stop, while subscribed nodes continue updating.

### Patches

Patch operations run in order. If any step fails, none take effect.

```json
[
  {"op": "upsert", "section": "nodes", "name": "Tokyo",
   "value": {"name": "Tokyo", "type": "socks", "server": "tokyo.example.org:1080"}},
  {"op": "insert_rule", "section": "rules", "before": 0,
   "value": {"name": "Temporary", "domain_suffix": "example.com", "to": "Tokyo"}},
  {"op": "remove_rule", "section": "rules", "rule": "Old rule"}
]
```

| Operation | Fields | Effect |
| --- | --- | --- |
| `upsert` | `section`, `name`, `value` | Replace or append a component |
| `remove` | `section`, `name` | Delete a component |
| `rename` | `section`, `name`, `to` | Rename and update references |
| `insert_rule` | `section`, `before` or `after`, `value` | Insert a rule, appending if no position is given |
| `replace_rule` | `section`, `rule`, `value` | Replace a rule |
| `remove_rule` | `section`, `rule` | Delete a rule |
| `set_rule_block` | `section`, `first`, `last`, `above`, `below` | Edit comments above and below a rule block. Unavailable for temporary changes |
| `set` | `section`, `value` | Replace a top-level section |
| `remove_section` | `section` | Delete a top-level section |
| `set_managed`, `remove_managed` | `value` | Set or remove a [provider URL](config/managed.md) |

Component operations accept `nodes`, `groups`, `subscriptions`, `endpoints`, `rule_sets`, or `dns.servers` for `section`. Rule operations use `rules` or `dns.rules`. Identify a rule by zero-based position or unique `name`. `insert_rule` and `replace_rule` accept `comment`. Supply a patch directly with `--inline` or read from standard input using `-`.

### Hot reload

On failure, the original configuration stays active and the command exits with 1. See [How changes take effect](../guide/changes.md#how-changes-take-effect).

Replaced nodes continue serving existing connections until they finish. `--policy` handles affected connections, including those using replaced components or whose route changes under the new rules.

| Value | Effect |
| --- | --- |
| `preserve` | Keep connections (default) |
| `disconnect` | Disconnect immediately |
| `drain` | Wait for connections to end naturally |

The following exceptions apply.

- Changing endpoint identity, address, or similar Tailscale or WireGuard settings restarts the endpoint and closes its connections. See the individual endpoint pages for exact fields.
- With `tun.interface_name` specified in device settings, changing the virtual interface address or MTU requires a kernel restart. Hot reload rejects it.

### History and rollback

```sh
rivulet config history
rivulet config show 42       # Contents of revision 42
rivulet config rollback 42
```

Rivulet keeps the latest 20 revisions per configuration. See [History and rollback](../guide/changes.md#history-and-rollback) for scope and limits. Rolling back to a revision from another configuration switches to it.

`rivulet changes undo` reverses one change made by an agent or paired device within the past hour. See [Undoing agent and device changes](../guide/changes.md#undoing-agent-and-device-changes). If the configuration file changed again after their edit, the command refuses to overwrite the newer content.

### Multiple configurations

```sh
rivulet profiles add https://provider.example.org/profile --select
rivulet profiles add Trial                 # Copy the current configuration
rivulet profiles add Work --file work.jsonc
rivulet profiles select Work
```

When adding a URL, content with rules becomes a provider-managed configuration. Node-only content becomes a subscription. Failed downloads create no configuration. Adding the same URL again updates its existing configuration. Switching configurations preserves device settings and clears temporary changes.

The startup file specified by `--config` is called Default (`默认`) unless named. Other configurations live in `profiles/<name>.jsonc` under the same directory.

- Relative paths start at the startup file's directory, so references keep working after copying a configuration.
- If the selected file is missing or the selection record is unreadable, the kernel uses the startup file and logs why. If the selected file exists but is invalid, startup fails with an error.
- Inactive configurations refresh on their own schedules. Failures leave the active configuration unaffected.
- Configurations created from URLs inherit current Tailscale and WireGuard endpoints and latency settings. If provider names conflict with endpoints, rename the endpoints first.
- Names can contain up to 100 bytes. They cannot start with a dot or contain path separators or colons.

### Inactive configurations

`config show`, `config edit`, `config history`, `config rollback`, `managed`, and `subscriptions` accept `--profile <name>` to inspect and edit inactive configurations without affecting current connections. Their subscriptions still refresh while the kernel runs.

### Managed configuration

Use `rivulet managed` for full configurations updated by a provider.

```sh
rivulet managed update
rivulet managed takeover     # Maintain your own rules and keep node updates
rivulet managed hand-back    # Discard local changes and follow the provider again
```

The last two commands require confirmation. Add `--yes` in scripts. Both can be reversed with `config rollback`. Failed updates leave the previous revision active. See [Managed configuration](config/managed.md).

### Importing other formats

```sh
rivulet config import source.yaml > config.jsonc
rivulet config import source.yaml --write config.jsonc
rivulet config convert old.jsonc --output new.jsonc
```

`import` converts configurations from [other software](../guide/import.md). `convert` migrates older Rivulet formats, which the kernel also handles automatically at startup. `--write` writes to an existing configuration file, preserving comments in other sections. Both commands send conversion reports to standard error. Output contains unmasked credentials.

### Device settings

`rivulet device show` displays [device settings](device.md) and the current revision. `rivulet device set patch.jsonc --base 42` replaces the top-level entries listed in the file. A `null` value clears an entry. If settings have changed since that revision, the command refuses and you need to read them again.

To disable the local proxy or web panel temporarily, copy the entire `proxy` or `control` entry from `device show`, set `proxy.enabled` or `control.http.enabled` to `false`, and submit with `device set`. Change it back to `true` to reenable.

## Nodes and latency tests

```sh
rivulet nodes list                 # Recent performance by node
rivulet nodes test                 # Test members of all groups
rivulet nodes test Tokyo --url http://192.0.2.1/ --timeout 2s
rivulet groups list                # Groups, selections, and member counts
rivulet groups list Proxy          # Members, selection, and latest latency
rivulet groups select Proxy 'Japan 01'
```

`LATENCY` measures one request on an established connection, roughly one round trip through the node to the test URL. `NEW CONNECTION` includes setup. See [Latency tests](config/latency-test.md) for details and the default URL. Custom `--url` results apply only to this display and leave automatic groups unchanged.

Keep quotes around names containing spaces. `IN USE` identifies the protocols currently using each member. Untested latency appears as `-`. Manual switching disconnects the group's connections on the old node by default. Use `--policy preserve` to keep them. Automatic groups reject manual selection.

`rivulet mode` shows the current and available modes. The default is `rule`. Switching affects only rules with a `mode` condition. Without matching rules, routes stay unchanged. See [Mode](config/rules/index.md#mode).

## Troubleshooting

See [Connections and troubleshooting](../guide/connections.md) for the investigation order. These commands cover common questions.

| Question | Command |
| --- | --- |
| How is this site routed and why? | `rivulet why -v example.com` |
| Which connection step fails? | `rivulet diagnose example.com` |
| What address did DNS return and who answered? | `rivulet dns query example.com` |
| Which connections failed recently? | `rivulet flows closed --since 10m` |
| Which connections were rejected? | `rivulet flows rejected` |
| Why was it slow last night? | `rivulet insight problems --since 24h` |
| Which connections would new rules affect? | `rivulet rules preview new.jsonc` |

### Routes and diagnostics

`why` simulates routing without opening a connection. Add `-v` for each rule's decision. Use `--resolve` to permit DNS lookups. Otherwise rules requiring an IP show as undecided. The simulation lacks the originating app, so app rules may differ from reality. For an actual connection use `rivulet why --flow <id>`, or `rivulet flows show <id>` for a closed one.

### Diagnosing a destination

`diagnose` checks capture, DNS, rules, and the outbound in order, then attempts a real connection and lists relevant events from the last ten minutes. Port 443 also gets a TLS certificate check. For UDP it checks outbound support only, without testing whether the destination responds.

### Connections

`flows closed` and `flows rejected` default to the last 500 in-memory connections, counting kernel connections separately. `flows closed --since` covers the last hour, including before restarts. `flows close` accepts IDs or the same filters as `flows list`, for example `rivulet flows close --site example.com`.

Common filters include `--site`, `--via`, `--app`, and `--network`. Add `--timing` for stage durations and `--transfer` for speeds and stalls.

| `--timing` column | Meaning |
| --- | --- |
| `CONNECT` | Time to connect to the node or, for Direct, the destination. Shows `reused` for existing connections |
| `TO NODE` | One round trip to the node |
| `NODE REACHING SITE` | Time for the node to reach the destination. A leading `~` indicates an estimate |
| `FIRST BYTE` | Time from accepting the connection to receiving the first destination data |
| `FAILED IN` | Stage that failed |

Some node protocols never report destination connection failures. These connections can appear to end normally. App-initiated closes don't count as failures.

### Site domains

Connections and statistics group by site domain. Both `www.example.com` and `img.example.com` belong to `example.com`. `--site` requires that main domain and suggests the correct name if you supply a subdomain. `why` and `flows --site` also accept IPv4 or IPv6 addresses. They match the original destination IP exactly, ignoring ports and addresses resolved from names.

### Originating app

iOS provides no app identity. Other platforms identify the app after connection setup. Short-lived connections may show `unknown`. macOS groups helpers under the main app. See [Processes and apps](config/rules/conditions.md#processes-and-apps) for app rules.

### Current network

```sh
rivulet networks list
rivulet networks rename current Home
rivulet networks conclusions             # Findings by network and node
rivulet networks clear current           # Clear findings and retry the original route
```

The kernel identifies networks by router without location permission. IDs are local to the device. Wi-Fi and Ethernet on the same network count separately, while all cellular networks count as one. Unnamed networks disappear after 90 days without use. See [Automatic network adjustments](../guide/runtime-adaptation.md).

On macOS and Android, grant location permission in the app to read Wi-Fi names. Rules using `wifi_ssid` require this permission.

### Insights

```sh
rivulet insight status                       # Last 24 hours
rivulet insight problems                     # Slowdowns and failures, 35 days by default
rivulet insight sites example.com --since 7d # Site performance by outbound
rivulet insight review                       # Failures and comparisons over the last 15 minutes
rivulet insight timeline                     # Network, configuration, and node changes in the last hour
rivulet insight traffic --since 24h          # Hourly traffic
```

See [Insights](../guide/insight.md) for calculations, thresholds, and retention.

`rivulet insight incidents` lists occurrences in the last seven days when the kernel's own connections looped back into the virtual interface. See `rivulet insight --help` for more actions.

#### Sites and outbound routes by time

- With too few samples, only connection counts appear, without speed ratings.
- Site totals group by main domain. Domains dedicated to loading images or video count toward their parent site.
- Time ranges use whole hours, or whole days for data older than eight days, up to 35 days.

### Site icons

The kernel downloads icons for the app only from sites successfully visited within the last 15 minutes. It uses the same outbound as the app's visit and no third-party icon services.

### Diagnostic reports

```sh
rivulet insight report --since 24h
rivulet insight report --keep domains --drop apps -o -
```

By default, a report covers the past hour and goes to the current directory. Codes replace addresses, domains, and network names. Node and app names remain visible. Use `--keep` and `--drop` for `addresses`, `domains`, `networks`, `nodes`, `services`, and `apps`. Credentials, subscription URLs, and file paths are always excluded. Use `--drop nodes` if node names contain personal information.

## Rule sets and subscriptions

### Rule sets

`rivulet rule-sets update` refreshes immediately. A failed download keeps the previous content, shows the reason under `LAST CHECK`, and still returns 0. Unreadable local files or unknown names return 1.

`rivulet rule-sets match example.com` lists sets containing that domain or address. It flags additional conditions such as ports that may prevent a match. See [Rule sets](config/rule-sets.md).

### Rule hit counts

`rivulet rules list` shows comments, hit counts, and the latest match. Each TCP connection counts once, as does each new destination in a UDP session. Counts survive moving or renaming a rule and restarting. Changing conditions or destinations resets them to zero.

### Node subscriptions

`rivulet subscriptions list` shows node counts, update times, failure reasons, and skipped nodes. A failed update preserves previous nodes. See [Node subscriptions](config/subscriptions.md).

## Pairing and sharing

### Paired devices

```sh
rivulet devices pair                  # Show QR code and pairing code
rivulet devices join '<pairing-code>' # Run on another computer
rivulet devices allow Phone           # Let Phone view this computer
rivulet devices allow-manage Study    # Let Study view and manage this computer
rivulet devices disallow Phone
rivulet devices rm Phone              # Remove the device
```

Pairing codes last five minutes by default. Extend to ten minutes with `--for`. The computer listens on TCP port 27843 or another available port if busy. Allow it through the system firewall.

When the peer pairs with `devices join --follow` or chooses to follow in the app, this device enables permission to follow. The peer can retrieve the complete configuration including node passwords. Other permissions default to off. See [Three permissions](../guide/devices.md#three-permissions) for `allow`, `allow-manage`, and `allow-follow`. `devices profiles <device>` lists configurations the peer can follow. `devices rename` changes only the locally displayed name.

### Managing another device

```sh
rivulet --device Study status
rivulet --device Study flows list
rivulet --device Study groups select Proxy Tokyo
rivulet --device Study overlays add --for 1h patch.json
rivulet --device Study changes undo
```

`--device` works with viewing commands, `events`, and `logs -f`. It cannot run tests or diagnostics or combine with `--show-secrets`.

Changes return only after peer confirmation. Without confirmation within 30 seconds, the peer rolls back automatically. See [Automatic rollback](../guide/devices.md#automatic-rollback) for exceptions and [Managing another computer](../guide/devices.md#managing-another-computer) for available changes and limits.

### Following another device's configuration

```sh
rivulet devices join '<pairing-code>' --follow
rivulet follow start Study Daily --select
rivulet follow status
rivulet follow stop               # Stop following and keep the contents
```

See [Following a configuration](../guide/devices.md#following-a-configuration) for transferred data and update timing, and [Following another device](config/managed.md#following-another-device) to add local nodes. `follow update` checks immediately. The computer showing the pairing code must provide the configuration. For mutual following, show a code on each side in turn.

### Sharing configurations

`share seal` encrypts a configuration with a random passphrase. It writes the passphrase to standard error and ciphertext to standard output. Send them over separate channels. `share open` prompts for the passphrase and outputs the configuration. Neither requires a running kernel. Each configuration is limited to 8 MiB.

`share nearby` lets apps exchange configurations directly on a LAN. See [Nearby devices](control.md#nearby-devices) for the protocol.

## Tailscale

```sh
rivulet tailscale login                     # Display the link and wait for sign-in
rivulet tailscale status                    # Sign-in, addresses, peers, and connection types
rivulet tailscale ping nas
rivulet tailscale exit-node home-router     # Override the exit node
rivulet tailscale exit-node --none          # Use no exit node
rivulet tailscale exit-node --clear         # Restore the selection from device settings
```

Specify an endpoint name if you have several. A command-line selection takes precedence over device settings and survives restarts. See [Tailscale](config/endpoints/tailscale.md).

### File transfers

```sh
rivulet tailscale file cp --targets
rivulet tailscale file cp a.jpg b.pdf phone:
rivulet tailscale file get --wait ~/Downloads
```

A colon is required after the device name. By default, transfers work only between devices on the same account. Resending after interruption resumes the transfer. Partial files remain for one hour.

Incoming files go to the inbox for `file get` unless `taildrop_directory` is set, in which case they go directly there. Existing names in the destination directory cause a skip and exit status 1 by default. The file stays in the inbox. Use `--conflict=rename` or `--conflict=overwrite` to resolve conflicts.

If `file get` cannot move the file to its final name, it keeps the temporary copy and prints its path. If the daemon did not reply, the copy may be incomplete. Check the inbox first.

## Updates and upgrades

### Checking for updates

```sh
rivulet update                       # Check
rivulet update --download            # Download and verify
sudo rivulet update --install        # Install on Linux only
sudo rivulet update --automatic off  # Disable automatic checks
```

The kernel checks roughly daily by default. `rivulet update --automatic off` disables automatic checks and `on` reenables them. Both require a running kernel.

Builds without a built-in update source skip checks and explain how to upgrade from a downloaded package. In `--json` output, `phase` is `no_source`. See [Software updates](../guide/running.md#software-updates) for automatic checks and platform installation methods. Install through the app on macOS and Windows.

If versions cannot hand over, `--install` only replaces the file. The old kernel keeps running. Add `--restart` to permit a restart that closes existing connections.

### Upgrades

```sh
rivulet upgrade                                  # Use the new binary at the original path
rivulet upgrade --binary /path/to/rivulet
rivulet upgrade --drain-timeout 60
```

The new kernel accepts new connections. The old one handles existing connections until they finish or `--drain-timeout` expires, by default after 600 seconds. See [Connections during updates](../guide/running.md#connections-during-updates) for the procedure and exceptions.

Handover requires matching handover versions. `rivulet version` shows the binary's handover version. `handover_version` in `rivulet status --json` gives the running kernel's value. A mismatch returns an error and leaves the old kernel running. Use `sudo rivulet service install --restart` to restart into the new version.

If the new kernel is unready after 60 seconds, the configuration is invalid, or the virtual interface name, address, or MTU changed, the upgrade aborts and the old kernel continues. The `--binary` file must belong to root or the user running the kernel. Others must be unable to modify it or its directory. Windows supports upgrades only for installed system services. A kernel run directly from a terminal moves to the background after upgrade.

## Logs and events

```sh
rivulet logs -n 200 --level warn
rivulet logs -f
rivulet logs level debug          # Retain debug logs until restart
rivulet events --kind network_changed,group_switched
```

The kernel retains 1,000 recent log entries in memory, defaulting to `info`. Logs exclude credentials but may contain destinations. `events` omits per-second traffic and logs by default. Request them with `--kind traffic_total` or `--kind log`.

The state directory stores the last hour of connection records and events. Hourly traffic stays for 35 days. None of this is uploaded.
