# Working with agents

Agents that can run terminal commands, including Claude Code and Codex, can use `rivulet` directly to diagnose network problems, edit configuration, and verify results. They use the same CLI as you and need no plugin or MCP service.

## Getting started

Two prerequisites apply.

- **Command access.** The macOS and Windows apps bundle the CLI. Enable Command Line in Settings. On Linux, see [Command line](../start/cli.md).
- **Kernel access.** If `rivulet status` works in your terminal, you already have access. The macOS app's system service allows the current desktop user. CLI-installed services default to root only. See [Control interface](../reference/device.md#control-interface) to grant access.

Describe the problem or goal in your own words, such as “Find out why example.com won't load” or “Route company domains through WireGuard.” The agent learns usage from `rivulet --help` and command-specific help. Each command explains its purpose, includes examples, and reports the reason for failures.

## What agents can do

Agents can use all CLI features. Common tasks include the following.

| Task | Commands |
| --- | --- |
| Diagnose slow or unreachable sites | `status`, `why`, `diagnose`, `flows`, `insight` |
| Edit rules or add nodes, subscriptions, and groups | `config edit`, `overlays` |
| Check the impact before editing | `config plan`, `rules preview` |
| Recover from a mistake | `changes undo`, `config rollback` |
| Investigate a phone | Prefix the command with `--device` |

Configuration changes take effect immediately without restarting or disrupting unrelated connections. The agent can verify the result and adjust it right away. Ask it to try uncertain changes as [temporary changes](changes.md#temporary-changes) that expire automatically.

The kernel retains connections for an hour and problem summaries for 35 days. You can ask “Why was it slow at 9 last night?” without reproducing the problem.

## What agents can see

Query output replaces passwords, keys, and subscription URLs with `(redacted)` to keep them out of the conversation. Keep these exceptions in mind.

- `--show-secrets` reveals original values. `config import`, `config convert`, and `share open` output full configurations. `share seal` prints a passphrase and `devices pair` prints a pairing code.
- Configuration files are unencrypted. An agent with direct file access can read their passwords.
- Visited sites, app names, and node names remain visible and go to the agent's model service with command output.

## Reviewing and undoing changes

Rivulet doesn't require approval for each agent edit. You can undo a set of changes together afterward. The macOS and Windows apps identify the agent and summarize its changes. Within one hour, undo in the app or run the following command.

```sh
rivulet changes list
rivulet changes undo
```

After an hour, or after further edits to the file, restore an earlier revision from [history](changes.md#history-and-rollback). Each revision records who changed it.

`rivulet` recognizes Claude Code, Codex, and Gemini CLI through their environments. Other agents can set `AI_AGENT` to their name. Unrecognized agents appear as ordinary commands. Their changes generate no alert and stay out of `rivulet changes list`, but remain reversible through history.

## Troubleshooting a phone

Agents run on a computer and can inspect a phone remotely. [Pair](devices.md#pairing) the devices, allow access on the phone, and keep its VPN running.

```sh
rivulet --device Phone flows closed --since 10m
rivulet --device Phone insight problems --since 24h
```

Phone access from a computer is read-only. If the phone [follows](devices.md#following-a-configuration) the computer's configuration, the agent can edit the source on the computer. The phone updates automatically, and the agent can check its connection history afterward. Otherwise, apply the agent's recommendations on the phone yourself.

## Permissions

An agent running local commands has the same privileges as you. Rivulet adds no separate restrictions. To limit access, use the agent's command permissions, for example to allow only read operations.

The runtime supplies the agent name for display and attribution only. Never rely on it for security.
