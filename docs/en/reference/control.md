# Control interface

The CLI, apps, and web panel communicate with the kernel through a JSON-RPC 2.0 control interface. Scripts and other clients can use it too. See `crates/control/schema/control.json` in the source tree for methods, parameters, results, and required access levels. Methods appear under `x-methods`. This page covers behavior beyond the schema.

Simple scripts can run `rivulet <command> --json` to get the corresponding method's `result` directly.

## Connections

### Local

| Platform | Address |
| --- | --- |
| Linux, macOS | `control.sock` in the runtime directory |
| Windows service or administrator | `\\.\pipe\rivulet` |
| Windows standard user | `\\.\pipe\rivulet-<user SID>` |

`rivulet paths` shows actual locations. See [Directories](cli.md#directories). Each message occupies one line ending in a newline.

```json
{"jsonrpc":"2.0","id":1,"method":"daemon.info","params":{}}
```

The user running the kernel, root or administrators, and users listed in `control.unix_users` have full access. Windows clients should verify pipe ownership after connecting to avoid a same-name pipe created by another application.

### HTTP

The HTTP port is off by default. Enable it and configure accounts in [`control`](device.md#control-interface) under device settings.

| Path | Method | Purpose |
| --- | --- | --- |
| `/api/login` | `POST` | Send JSON `{"username":"…","password":"…"}` to receive a session cookie |
| `/api/session` | `GET` | Current account, access level, and expiration |
| `/api/control` | WebSocket | Control interface with one message per text frame. Requires a session cookie |
| `/api/logout` | `POST` | End session |

Login requires `Content-Type` of `application/json`. If present, `Origin` must match the host being accessed. Sessions live in memory. Sign in again after a kernel restart, password change, or account removal. After five consecutive failures, login delays start at 30 seconds and double up to 15 minutes. The limit is 64 simultaneous HTTP connections.

## Requests and responses

```json
{"jsonrpc":"2.0","id":1,"method":"selector.select","actor":"My script",
 "params":{"group":"Proxy","member":"Tokyo"}}
```

- Match replies to requests by `id`. Traffic-generating requests such as latency tests reply only after completion, so responses may arrive out of order.
- Requests are limited to 1 MiB and replies to 16 MiB. Oversized requests trigger an error and close the connection.
- `actor` names the operator in up to 120 characters. It sits alongside `method` and applies only to changes. HTTP sessions always use the account name. Client-supplied actor names are unsuitable for security decisions.
- `"agent": true` identifies an AI agent request. Changes appear in `agent.changes` and can be undone within one hour with `agent.undo`.
- Most methods reject unknown parameters.

## Access levels

| Level | Allowed operations |
| --- | --- |
| `read_only` | Read status and records |
| `test_traffic` | Generate traffic for latency tests and diagnostics |
| `modify_state` | Select nodes and make configuration or temporary changes |
| `destructive` | Disconnect connections, transfer files, and similar operations |

Higher levels include all lower-level operations. Some methods require a local connection regardless of access level. These include replacing the kernel, checking for and installing updates, pairing and device permissions, following configurations, reading or managing other devices, and transferring file contents. HTTP accounts also cannot modify `control`.

### Credentials

Local connections return original values. The CLI masks them for display. HTTP accounts receive values according to their level.

| Content | Below `modify_state` | `modify_state` | `destructive` |
| --- | --- | --- | --- |
| Account password hashes, endpoint private keys and pre-shared keys | Hidden | Hidden | Hidden |
| Node passwords, subscription URLs, Tailscale sign-in links | Hidden | Visible | Visible |
| File paths | Filename only | Visible | Visible |
| Query parameters in rule set URLs | Hidden | Hidden | Visible |

Hidden values appear as `(redacted)` or `?(redacted)`. Send these back unchanged when submitting a configuration. The kernel restores originals by account or rule set name. If a changed name or URL prevents matching, the request fails and you must supply the real value.

## Errors

```json
{"jsonrpc":"2.0","id":1,"error":{"code":-32003,"message":"…","reason_code":"…","params":{}}}
```

Use `code` and `reason_code` in client logic. The wording of `message` may change. `params` contains explanatory names and numbers. `data` carries the extra information below.

| `code` | Meaning | Response |
| --- | --- | --- |
| `-32700`, `-32600` | Invalid JSON or request | Fix the request |
| `-32601` | Unknown method | Check for an older kernel |
| `-32602` | Invalid parameters | Fix the request or check if an older kernel rejects a new parameter |
| `-32603` | Internal error | Inspect logs |
| `-32001` | Concurrent configuration change. `data.current_generation` gives the current generation | Read again before submitting |
| `-32002` | Invalid configuration. `data.diagnostics` lists locations and reasons | Fix the configuration |
| `-32003` | Object missing | Refresh the list |
| `-32004` | Unsupported platform or runtime mode | |
| `-32005` | Message too large | Reduce page size |
| `-32006` | Configuration file changed since last read | Run `rivulet config apply` first |
| `-32007` | Insufficient access or local-only method | |
| `-32008` | Paired device unreachable | Check `reason_code` |

On failure, `rivulet --json` writes the same `error` object to standard error. CLI errors such as no running kernel use `-32000`.

## Changing configuration

Every application of a configuration creates a new `generation`. Include `base_generation` in a change request to prevent overwriting concurrent changes. A mismatch returns `-32001`.

- `config.plan` only previews. `config.write` writes the file and applies it. `config.apply` applies without writing.
- `config.write` accepts exactly one [patch](cli.md#patches) or complete text. Full text is written verbatim, including comments.
- When editing raw text, include the `base_path` recorded on opening the file. Local connections may also supply `base_sha256`, the SHA-256 of the original text, to check that the file hasn't changed.
- `replaces_overlays` in `config.write` lists temporary changes to end in the same operation, useful for making them permanent.
- Use `profile` to target an inactive configuration. Omit it for the active one.

## Events

Start receiving events with `events.subscribe`. Select event types in `kinds`. An omitted or empty list includes everything except `traffic`, `traffic_total`, and `log`. `log` includes all levels. `log_warn` includes warnings and more severe messages. Subscribing again on the same connection replaces the filter.

```json
{"jsonrpc":"2.0","method":"events.notification",
 "params":{"event":{"generation":42,"kind":"mode_changed","data":{"previous":"rule","mode":"global"}}}}
```

Each local or WebSocket subscription buffers up to 1,024 events by default, with an estimated memory limit of 16 MiB. The oldest events drop first at either limit. Oversized individual events are also dropped. `{"lost":N}` means N events were missed. Read the full state again. The subscription stays active.

To maintain a local copy of state, subscribe first, read current values, then merge events in order. Events such as `tailscale_status` carry only changes unless `complete` is true.

### Events from paired devices

Include `device` in `events.subscribe` to receive events from a [paired device](cli.md#managing-another-device). Each connection can subscribe to one device. Additional notifications include the following.

| `params` | Meaning | Response |
| --- | --- | --- |
| `{"there":{"missed":true}}` | Connected with gaps in prior events | Refresh state |
| `{"there":{"missed":false}}` | Reconnected with no gaps | Continue |
| `{"away":{"message":"…","code":"…"}}` | Temporarily unreachable | Show the reason and keep the subscription |

Delivery resumes where it left off if disconnection lasts at most two minutes and queued events total at most 256 KB.

## Accessing paired devices

`link.query` invokes read-only methods on a peer. `link.change` invokes changes and requires `base_generation` from the peer's `daemon.info`. For `selector.select`, also include the previous member as `base_member`. Changes return only after peer confirmation.

Error `reason_code` values start with `link.`. Common codes include the following.

| `reason_code` | Meaning |
| --- | --- |
| `link.access_off`, `link.manage_off` | The peer hasn't allowed viewing or management |
| `link.not_connected`, `link.device_asleep`, `link.device_stopped`, `link.device_lost` | Peer offline |
| `link.removed` | Peer removed this device. Pair again |
| `link.rules_only` | Changes went beyond rules |
| `link.change_waiting`, `link.change_limit` | A change awaits confirmation or changes are too frequent |
| `link.change_unconfirmed` | Lost connectivity after a change. Rolled back automatically |
| `link.change_unknown` | Connection interrupted. Outcome unknown. Unconfirmed changes roll back automatically |

## Pagination

| Method | How to continue |
| --- | --- |
| `flows.list` | Use `offset` and `limit`. Default page size is 100. `total` counts all matches |
| `config.get` | Concatenate `text` from each page. Use `next` as `offset`. Start over if `revision` changes |
| `config.facts` | Use `next` as `offset` |
| `insight.export`, `insight.report` | Use `next` as `after` |
| `logs.read` | Use the earliest sequence number as `before_seq` |

Connection lists can change between pages. Deduplicate by `id`. `since_ms` and `until_ms` apply only to closed connections.

## Passing files

For `tailscale.file.send`, `tailscale.file.take`, and `update.take`, the caller opens the file. These methods do not accept paths and are unavailable over HTTP or through a remote device.

On a Unix socket, pass the descriptor with the first bytes of the request using `SCM_RIGHTS`.

On Windows, the two Taildrop methods accept a handle over a local named pipe. Put its integer value in `file_handle` at the top level of the request, alongside `method`. Open a regular disk file for synchronous I/O and keep it open until the reply arrives. Open it for reading to send a file, or create a writable file to receive one. The kernel checks the caller’s identity and permissions before duplicating the handle. This mechanism is unavailable for `update.take`.

## Version compatibility

- `features` in `daemon.info` lists supported methods. Check it before calling newer methods.
- New versions can add fields, event types, and enum values. Ignore unknown additions.
- Older kernels reject new parameters. If a safety check such as `base_sha256` is rejected, never drop it and retry.
- `handover_version` determines only [upgrade](cli.md#upgrades) compatibility. It says nothing about control interface compatibility.

## Field conventions

- **Time and size.** Timestamps ending in `_ms` are Unix milliseconds. Durations use milliseconds. Traffic uses bytes and `_bps` means bits per second.
- **Positions.** `rule`, `index`, and `entry` start at zero. Human-readable numbers in `reason` and similar text start at one.
- **`started_at_ms` in `daemon.info`** records initial kernel startup and survives upgrades. `active_since_ms` records the latest start or exit from standby.
- **`network` and `network_id`.** The first identifies a connection's transport, the second its network.
- **`registrable_domain` and `target.key`.** The former treats `user.github.io` as its own registrable domain for rules. The latter groups it under `github.io` for statistics.
- **`timing` fields** are independent measurements and cannot be added together. For a complete breakdown before the first byte, use `timing.wait`. Its components sum to the total.
- **`process` and `app`** may become known after connection setup and arrive in a later `traffic` event.
- **`split` in traffic history** separates Direct, proxy, and overlay traffic. Subtract their sum from the total for unclassified traffic.
- **`last_ms` for a problem** records the most recent abnormal event. Recovery can occur later.

## Nearby devices

Apps use `rivulet share nearby --name <name>` to exchange configurations directly on a LAN. Write one command per line to standard input and read one event per line from standard output. Closing standard input exits.

| Command | Effect |
| --- | --- |
| `{"do":"show"}`, `{"do":"hide"}` | Start or stop advertising to nearby devices |
| `{"do":"look"}`, `{"do":"rest"}` | Start or stop discovery |
| `{"do":"send","to":"<id>","name":"Daily","text":"…"}` | Offer a configuration. A new request replaces the previous one |
| `{"do":"cancel"}` | Cancel sending |
| `{"do":"answer","offer":"<offer>","accept":true}` | Accept or decline |

| Event | Meaning |
| --- | --- |
| `{"event":"devices","devices":[…]}` | All currently visible devices, each with `id`, `name`, and `platform` |
| `{"event":"trouble","trouble":"denied"}` | `denied` indicates the system denied LAN access, `failed` another failure, and `null` recovery |
| `{"event":"waiting","digits":"4821"}` | Awaiting peer confirmation. Both devices should show the same digits |
| `{"event":"declined"}`, `{"event":"sent"}` | Peer declined or received the configuration |
| `{"event":"failed","why":"…"}` | `unreachable` means connection failed, `busy` the peer is busy, `version` incompatible versions, and `lost` interruption or no answer within two minutes |
| `{"event":"offered","offer":"…","device":"…","platform":"…","name":"…","digits":"…"}` | Another device offers a configuration |
| `{"event":"withdrawn","offer":"…"}` | Peer canceled or transfer interrupted |
| `{"event":"received","offer":"…","name":"…","text":"…"}` | Configuration received |

Both interfaces should display the four digits for comparison. Configuration content is transmitted only after confirmation.
