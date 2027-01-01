# Making and undoing changes

You can edit a configuration at any time without restarting. Write changes to the file or apply them temporarily on top of it. Every write creates a revision you can restore.

The app, CLI, and web panel share this process.

## How changes take effect

The kernel validates the new configuration and prepares all required components before switching in one operation. If any step fails, the entire change is abandoned and the original configuration keeps running. The file write and switch happen together to keep disk and runtime in sync.

Only changed components are rebuilt. Listening ports, the virtual interface, Tailscale sign-in, and unchanged nodes remain in use. Connections through them continue.

After editing the file in a text editor, run `rivulet config apply`. The kernel does not automatically reread it.

### Existing connections

New connections always use the new configuration. Existing connections are affected if their node or group changed or if new rules would route them elsewhere.

- App rule edits disconnect connections whose routes change. When the app reconnects, it immediately uses the new rules.
- CLI edits preserve connections until they end by default. Add `--policy disconnect` to close them immediately.

One change always interrupts connections. Editing a Tailscale or WireGuard endpoint's identity, addresses, or similar settings restarts it and disconnects traffic through it.

Switching nodes manually leaves the configuration unchanged and by default closes that group's connections on its previous node. See [Groups](../reference/config/groups.md).

## Preview before applying

Preview changes to settings and affected connections without modifying anything.

```sh
rivulet config check new.jsonc      # Validate only
rivulet config plan new.jsonc       # Compare with the running configuration
rivulet rules preview new.jsonc     # Test rules against recent connections
```

`check` works without a running kernel, so you can validate a file on another device. It also points out rules that can never match.

## Temporary changes

Use temporary changes for experiments or short-lived needs such as routing a site through another node for an afternoon. They overlay the file without modifying it and expire automatically at the specified time.

When changing a site's route in connection details, choose 30 minutes, one hour, one day, or a lasting change. On the CLI, specify a duration with `--for` or omit it to keep the change until manually removed.

```sh
rivulet overlays add --for 1h patch.json
rivulet overlays list
rivulet overlays rm 2
```

`patch.json` specifies the rules and components to add, replace, or remove. See [Patches](../reference/cli.md#patches).

- Temporary changes and their timers survive restarts and upgrades.
- Several can coexist. You can continue editing the file and unrelated changes take effect as usual.
- Removing a targeted rule or component from the file invalidates its temporary change.
- Switching configurations clears all temporary changes.
- Devices [following this configuration](devices.md#following-a-configuration) never receive them.

Once satisfied, write the change to the configuration file. Saving and ending the temporary change happen together. Take over provider-maintained rules before writing them. See [Managed configuration](../reference/config/managed.md).

## History and rollback

Each configuration retains its latest 20 revisions locally, recording time, operator, and content. The operator can be the app, CLI, an agent, or a paired device.

```sh
rivulet config history
rivulet config rollback 42
```

Rollback restores the file including comments without restarting or needing a network. It creates another revision, so you can reverse the rollback itself. Temporary changes and [device settings](../reference/device.md) remain unaffected.

If the file contains changes the kernel hasn't read, rollback refuses to overwrite them. Roll back a followed configuration on its source device.

## Multiple configurations

One device can store several configurations, such as your own and one supplied by a provider, with one active at a time.

```sh
rivulet profiles list
rivulet profiles add Work --file work.jsonc
rivulet profiles select Work
```

Switching replaces all nodes, groups, and rules while preserving device settings and clearing temporary changes. Each configuration has its own history. Inactive subscriptions still refresh on schedule. Failures don't affect the active configuration. See [Multiple configurations](../reference/cli.md#multiple-configurations).

To vary just a few rules by situation, keep one configuration and match the [current network](../reference/config/rules/conditions.md) or use [modes](../reference/config/rules/index.md#mode).

## Undoing agent and device changes

When an agent or a [device with management access](devices.md#managing-another-computer) makes changes, the macOS and Windows apps show who changed what. Undo the changes together within one hour.

```sh
rivulet changes list
rivulet changes undo
```

Rollback restores the configuration file alone. Undo restores all affected items, including temporary changes, device settings, mode, selected nodes, and active configuration. Successive changes by one agent within ten minutes form a single undo operation.

Undo preserves your later selections and reverts only what the other party changed. It cannot proceed if the file changed again after their edit or if a later temporary change depends on their work. In the first case restore an appropriate revision from history. In the second remove that temporary change first. Undo records live in memory and clear on kernel restart. Revision history persists.
