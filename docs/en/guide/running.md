# Running and updating

The kernel handles traffic. The app and CLI control it. This page covers run modes, crashes, sleep, network changes, and preserving connections through updates.

## Run modes

| Mode | Use | Behavior |
| --- | --- | --- |
| System service | Everyday use on macOS, Windows, and Linux | Starts at boot with virtual interface privileges, restarts after crashes, and continues after app exit or logout |
| Foreground | Testing and debugging | Run `rivulet run` in a terminal. Stop with Ctrl+C. No restart after crashes |
| System VPN | iPhone, iPad, and Android | Installed with the app, started and managed by the system |

### System service

The macOS and Windows apps install the service with one administrator approval and show its status in Settings. Use the CLI on Linux.

```sh
sudo rivulet service install
rivulet service status
```

On macOS the app-installed service and CLI-installed service cannot run simultaneously.

The service consists of a supervisor and the kernel. The supervisor regularly checks the kernel. If it exits or stops responding for ten seconds, the supervisor restores system networking before restarting it. Traffic goes directly in the meantime unless you [block traffic after a crash](capture.md#blocking-traffic-after-a-crash). After five consecutive failures within a minute of startup, restarts stop and networking stays restored. `rivulet service status` explains why. See [System service](../reference/cli.md#system-service) for directories, log locations, and restart instructions.

### App and kernel

Closing the desktop app leaves the proxy running as a service. Choose Stop and Quit to stop both. Open at Login controls only the app. On Windows, closing the window can leave the app in the notification area.

Foreground `rivulet run` uses the current user's directories, keeping settings and state separate from the system service. Standard users can open proxy ports but cannot enable the virtual interface.

### Phones

The system manages the VPN. Once it starts, the app can close.

- On iPhone, Keep Connected asks the system to reconnect automatically after disconnections and network changes until you stop the VPN in Rivulet or Control Center. After first starting it in the app, you can add a switch to Control Center, the Lock Screen, or the Action button.
- Android supports starting at boot and a Quick Settings tile. Battery saving can terminate background apps. See [Platform differences](platforms.md#android-background-limits).

## Standby

Standby pauses the kernel without exiting. It closes listeners and endpoints, restores system network settings, and disconnects affected connections. Only the control interface remains. On macOS, stopping the proxy in the app enters standby. Starting it again needs no password. Use these CLI commands.

```sh
rivulet standby on
rivulet standby off
```

Standby survives restarts and upgrades, so the next boot won't resume a stopped proxy automatically. Edits take effect on leaving standby. To stop capture but keep proxy ports open, turn off the [system proxy and virtual interface](capture.md#turning-capture-on-and-off).

## Sleep and network changes

The kernel allows system sleep. It keeps connections for sleeps shorter than 30 seconds. Longer sleeps, including exactly 30 seconds, count as network changes. DNS caches clear and subsequent connections start fresh.

After a network switch, existing connections continue while their interface and address remain available. Plugging in Ethernet, for example, keeps Wi-Fi connections alive. When an interface disappears, its connections close immediately so apps can retry without waiting for timeouts. If an interface loses its original IPv4 address for five seconds, connections that haven't received data close too.

After a network change, network-specific rules are reevaluated, automatic groups retest, and Tailscale looks for direct paths again. Findings are kept per network. See [Automatic network adjustments](runtime-adaptation.md).

## Software updates

Builds with a built-in update source check roughly daily by default. Disable checks in Settings or on Linux with `rivulet update --automatic off`. Requests omit device identifiers and the currently installed version. Update handling varies by platform.

| Platform | Download | Installation |
| --- | --- | --- |
| macOS, Windows | Automatic | Confirm in the app |
| Linux | Automatic | `sudo rivulet update --install` |
| Android | Automatic on unmetered Wi-Fi | Choose Update in the app and allow installation when prompted |
| iPhone, iPad | Checking unsupported | [Build from source](../start/build.md) and install |

No platform installs updates automatically. A download triggers a notification. You decide when to install.

Update metadata carries an Ed25519 signature. The public key is built into the program. Neither configuration nor remote management can change the source or key. Invalid signatures and older versions are rejected. Before installation, the package size and SHA-256 must match the metadata.

Builds without a built-in source skip update checks. Install over the existing version from the [releases page](https://github.com/rivuletnet/rivulet/releases) to preserve configuration and settings. See [Updates](../start/install.md#updates).

### Connections during updates

Computers can update the kernel while online. The new kernel starts and completes checks before taking over listening ports, the virtual interface, and system settings for new connections. The old kernel serves existing connections until they finish or ten minutes elapse. Memory use roughly doubles during overlap. Node selections, mode, temporary changes, and statistics survive. If the new kernel isn't ready, the update aborts and the old kernel keeps running.

The following connections still close.

- Connections lasting beyond ten minutes, such as long downloads and remote sessions.
- Tailscale endpoint connections at handover. They can reconnect afterward.
- All connections when versions cannot hand over and a restart is required. The CLI reports an error first and restarts only with `--restart`.
- Connections through Windows kernels running outside the system service.
- On phones, updating the app stops and reconnects the VPN. Android automatically restarts a previously running VPN after the update.

See [Upgrades](../reference/cli.md#upgrades) for commands and requirements.
