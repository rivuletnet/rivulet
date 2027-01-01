# Web panel and remote control

The kernel serves a browser-based panel with features similar to the app. Use it for headless servers or on devices without Rivulet installed. The panel is off by default and requires sign-in when enabled.

## What the panel can do

The panel includes Overview, Node, Rules, Configuration, Insights, Logs, Tailscale, and Device Settings. Depending on your access level, you can inspect status and connections, switch nodes, test latency, edit configurations and rules, apply temporary changes, and restore earlier revisions.

The following operations require the local app or CLI.

- Check for and install updates or replace the kernel.
- Pair devices, set permissions, follow configurations, and view or manage other devices.
- Send or receive file contents.
- Change the panel's own port and accounts.

## Enabling the panel

Specify a port and at least one account. On macOS and Windows, enable Remote Panel in Settings and add accounts there. On first use, the app listens only on loopback port `7489`. Turning it off and on reuses the saved port, listening scope, and TLS settings.

On a server, first generate a password hash with `rivulet passwd`. Replace `password_hash` in this example and write it to [device settings](../reference/device.md#control-interface).

```jsonc [device.jsonc]
{
  "control": {
    "http": { "listen_port": 7489 },
    "accounts": [
      {
        "username": "admin",
        "password_hash": "$argon2id$v=19$m=19456,t=2,p=1$HjsrXvkHTD/up63B8SB7tA$k2WF9My4bAhCwsVNSBP+7gwQ1bNb8VThrEEPZNDC9tE",
        "level": "modify_state"
      }
    ]
  }
}
```

The kernel reads the file at startup. While running, use [`rivulet device set`](../reference/cli.md#device-settings) for immediate changes. Open `http://127.0.0.1:7489/` in your browser.

Without `listen`, the panel binds only to loopback, so other LAN devices cannot reach it. Tailscale and WireGuard peers can still access it through [this device's tunnel address](../reference/config/endpoints/tailscale.md#access-from-other-devices).

## Accounts and levels

Create accounts for different people or purposes. Each level includes all operations from the preceding levels.

| Level | Allowed operations |
| --- | --- |
| `read_only` | View status, connections, and visited sites |
| `test_traffic` | Test latency and run diagnostics |
| `modify_state` | Switch nodes, edit configuration, and see node passwords and subscription URLs |
| `destructive` | Disconnect connections and delete received files |

Use `read_only` for viewing alone. It hides node passwords but reveals visited sites. See [Credentials](../reference/control.md#credentials) for visibility by level.

Sessions last one day by default. Kernel restarts, password changes, or account removal require a new login. After five consecutive password failures, the delay starts at 30 seconds and doubles up to 15 minutes.

## Access from other devices

Choose an access method suited to the network.

| Method | Setting | Notes |
| --- | --- | --- |
| Tailscale | Keep loopback only | With a [Tailscale endpoint](../reference/config/endpoints/tailscale.md#access-from-other-devices), peers use this device's tailnet address and panel port. Tailscale encrypts the traffic |
| SSH forwarding | Keep loopback only | Useful for occasional server access, for example `ssh -L 7489:127.0.0.1:7489 server` |
| LAN or public network | Set `listen` to `0.0.0.0` or a specific address | Configure HTTPS |

On a LAN or public address, unencrypted HTTP exposes passwords and access history in plaintext. Supply your own certificate and private key in `http.tls` to use HTTPS. Rivulet reloads certificate changes without restarting. It doesn't request certificates for you.

## How the panel compares with pairing

[Paired devices](devices.md) can also view and manage this device. Their capabilities differ.

| | Web panel | Paired device |
| --- | --- | --- |
| Client | Any device with a browser | Computer running Rivulet |
| Identity | Username and password | Device keys exchanged during pairing |
| Interface | Graphical | Command line |
| Connection | Requires a listening port and your own certificate on LAN or public networks | Automatically encrypted over LAN or Tailscale |
| Editable items | Entire configuration and most device settings | Node selection, active configuration rules, temporary changes, and configuration switching |
| Lost contact after an edit | Restore locally | Attempt [automatic rollback](devices.md#automatic-rollback) after 30 seconds |

Use pairing between your own computers or for agent access to a phone. Use the panel to manage a server, inspect from another device occasionally, or edit the entire configuration. Both can run together.

For your own client or script, see the panel's [Control interface](../reference/control.md).
