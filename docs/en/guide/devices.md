# Multiple devices

With multiple devices you can share a configuration, inspect phone connections from a computer, or manage another computer. Each feature requires pairing and its own permission.

Pairing leaves routing unchanged. Each device runs its own kernel and handles rules, DNS, and Insights locally. The phone connects independently of the computer and keeps working when the computer is off.

## What you can do

| Goal | Feature |
| --- | --- |
| Maintain a configuration on a computer for phones and other computers | [Following a configuration](#following-a-configuration) |
| Diagnose a site that won't open on a phone from a computer's CLI | [Viewing another device](#viewing-another-device) |
| Change a server's nodes or rules from your study computer | [Managing another computer](#managing-another-computer) |
| Send a configuration to a friend | [Sharing with others](#sharing-with-others) without pairing |

The roles available depend on the device.

| | Computer | Phone |
| --- | --- | --- |
| Display a pairing code | Yes | No |
| Scan or enter a pairing code | Yes | Yes |
| Allow viewing by another device | Yes | Yes |
| View and manage other devices | Yes | No |
| Allow management | Yes | No |
| Provide a configuration for others to follow | Yes | No |
| Follow another device's configuration | Yes | Yes |

## Pairing

A computer displays a QR code and pairing code. Scan or enter either on another device. Both store each other's public keys. Subsequent connections are encrypted and accept only paired devices. Rivulet has no accounts for pairing and uses no pairing server.

A pairing code works once and lasts five minutes by default. Anyone who gets it can pair before you do and choose to follow, obtaining the full configuration including node passwords. Share the code only with someone you trust with that information. Keep it private. On the command line, use the following commands.

```sh
rivulet devices pair                  # Display a code on one computer
rivulet devices join '<pairing-code>' # Enter it on another
```

Remove devices you no longer use. Removal leaves configurations already received by the peer intact. If a device goes missing, change node passwords too.

## How devices connect

Devices communicate directly over either of two paths.

- **Same LAN.** The devices must be able to reach each other. Guest networks and routers with client isolation prevent this.
- **Same Tailscale network.** For different locations, both configurations need a signed-in [Tailscale endpoint](../reference/config/endpoints/tailscale.md).

LAN takes priority when both paths work. When neither works, both devices continue operating independently. Remote inspection and configuration sync pause.

The computer displaying the pairing code listens on TCP port 27843. Allow it through the system firewall. The other device initiates the connection without opening a listening port. iPhones and phones running Android 17 or later also need local network permission.

## Three permissions

The device being accessed grants permissions. All default to off and work in one direction. Letting a phone follow a computer doesn't let the computer inspect the phone. Choosing to follow during pairing enables that permission automatically. Revoke it when no longer needed.

| Permission | Command | What the peer can do |
| --- | --- | --- |
| Allow access | `rivulet devices allow` | View status, connections, and visited sites without passwords |
| Allow access and management | `rivulet devices allow-manage` | Also switch nodes, edit rules, and switch configurations between computers |
| Allow following | `rivulet devices allow-follow` | Retrieve the complete configuration, including node passwords |

Manage permissions under Paired Devices in the app. Only the device granting access can change or revoke them.

## Viewing another device

Once the peer allows access, you can view its status, connections, and Insights from a computer. Results match local inspection except passwords are hidden. This is a CLI feature with no corresponding app page. Add `--device` and the peer name before the command.

```sh
rivulet --device Phone status
rivulet --device Phone flows closed --since 10m
rivulet --device Phone insight problems
```

The device being viewed shows that it's being viewed, identifies the peer, and lets you revoke access immediately.

A phone's VPN must be running for inspection. Sleep, stopping the VPN, and network changes interrupt the connection. It reconnects automatically when available. Latency tests and diagnostics generate peer traffic, so they cannot run remotely.

## Managing another computer

Once the other computer allows access and management, use the same method for the following changes to its active settings.

- Switch members of manual groups.
- Add, edit, or delete individual rules in the active configuration.
- Add or remove rule-only temporary changes.
- Switch to another existing configuration on the peer.
- Undo a change you just made from this computer.

Other settings, including nodes, DNS, device settings, and traffic capture, require local changes on the peer.

```sh
rivulet --device Study groups select Proxy Tokyo
rivulet --device Study overlays add --for 1h patch.json
```

### Automatic rollback

Remote rule edits could break connectivity between devices. After applying a change, the initiating computer automatically opens a fresh connection to confirm it. Without confirmation within 30 seconds, the peer restores its previous state. If the kernel stops meanwhile, it rolls back at next startup. The command waits for confirmation. A rollback notice means the change was discarded.

If someone changes the same content again or the configuration file becomes unwritable, automatic rollback cannot proceed and the change remains. Check the managed computer locally if the command reports the change still active or the outcome unknown.

This check protects connectivity between devices. It cannot validate that a rule does what you intended.

The peer gets a notification for each change and can [undo it](changes.md#undoing-agent-and-device-changes). Only one change can await confirmation at a time. Each device can make up to 60 changes per ten minutes. Rollbacks consume more of that allowance.

Remote management provides limited access. For full configuration edits or access from a device without Rivulet, see [Web panel and remote control](panel.md).

## Following a configuration

Following lets one device use a configuration from another computer, called the source. Changes on the source propagate automatically. Editing rules only at the source avoids overwriting concurrent edits.

The source must be the computer that displayed the pairing code and must allow this device to follow. Then select a configuration in the app or use these commands on a computer.

```sh
rivulet follow start Study Daily --select
rivulet follow status
```

### What transfers

| Included | Excluded |
| --- | --- |
| Nodes, subscriptions, endpoints, groups, rules, rule sets, DNS, final route, and latency settings | Device settings including ports, capture, and WireGuard private keys |
| Local files referenced by the configuration | Temporary changes |
| | Current node selection in each group |

Followers can choose different nodes from the source. For WireGuard, supply each device's own private key and address. For Tailscale, sign in separately on each device.

### Update timing

Connected devices refresh immediately after changes at the source. To save battery, phones avoid a persistent connection just for following. They check every 30 minutes and on network changes, wake, and VPN reconnection.

If the source is unreachable, the last received version stays active across restarts. An unusable new version also leaves the previous one active. Check Configuration in the app or `rivulet follow status` for the reason.

### Local additions

A follower cannot edit source rules or groups locally. It can add local nodes, subscriptions, and endpoints and include them in existing source groups. They survive source updates. Name conflicts or removal of the corresponding source group temporarily deactivate additions. `rivulet follow status` lists them. See [Following another device](../reference/config/managed.md#following-another-device).

Use [temporary changes](changes.md#temporary-changes) to adjust rules locally. Stopping following keeps the contents as an independently editable configuration.

## Sharing with others

Following suits your own devices because updates continue. Sharing gives someone else an independent copy. Later changes on either side stay separate. The configuration contains node passwords and allows the recipient to use those nodes.

- **Encrypted sharing.** A random passphrase encrypts a configuration into text or a file you can send through chat. Communicate the passphrase through a different channel. Each configuration is limited to 8 MiB.
- **Nearby sharing.** The apps can transfer directly on the same LAN. The recipient becomes visible only after opening the import page. Compare the four digits on both devices before accepting.

For CLI encryption and decryption, see [Sharing configurations](../reference/cli.md#sharing-configurations).

## Phone limitations

- Phones cannot manage other devices or be managed remotely. Edit a followed configuration on its source computer and the phone updates afterward.
- Phones cannot provide source configurations.
- With the VPN stopped, a phone can still pair and receive configurations, but remote viewing is unavailable.
