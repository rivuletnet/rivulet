# Platform differences

All platforms share one kernel and configuration format. Rules, nodes, DNS, endpoints, and Insights behave consistently within system limitations. A configuration can run unchanged on all devices. Unsupported conditions fail to match without raising errors.

## Comparison

| Feature | macOS | Windows | Linux | Android | iPhone and iPad |
| --- | --- | --- | --- | --- | --- |
| [Capture methods](capture.md) | System proxy, TUN | System proxy, TUN | TUN | System VPN | System VPN |
| [Proxy port](capture.md#proxy-port) | Yes | Yes | Yes | Yes | Yes |
| Select VPN apps | No | No | No | Yes | Unavailable in OS |
| [App rules](../reference/config/rules/conditions.md#processes-and-apps) | Yes | Yes | Yes | Yes | Unavailable in OS |
| Wi-Fi name rules | Location permission | No | Yes | Location permission | Yes |
| [Block traffic after a crash](capture.md#blocking-traffic-after-a-crash) | System service | No | System service | No | No |
| [Keep connections during updates](running.md#connections-during-updates) | Yes | System service | Yes | VPN reconnects | VPN reconnects |
| [Check for updates](running.md#software-updates) | Yes | Yes | Yes | Yes | No |
| Graphical interface | App | App | [Web panel](panel.md) | App | App |
| [Command line](../reference/cli.md) | Yes | Yes | Yes | Unavailable | Unavailable |
| [Web panel](panel.md) | Yes | Yes | Yes | Unavailable | Unavailable |
| Send Tailscale files | Yes | No | Yes | Yes | Yes |
| [Receive Tailscale files](../reference/config/endpoints/tailscale.md#file-transfers) | Yes | Specify directory | Yes | Yes | Yes |
| [Allow viewing by other devices](devices.md#three-permissions) | Yes | Yes | Yes | Yes | Yes |
| [Allow management or following](devices.md#three-permissions) | Yes | Yes | Yes | No | No |
| [Follow a configuration](devices.md#following-a-configuration) | Yes | Yes | Yes | Yes | Yes |

See [Getting started](../index.md#installation) for system requirements and installation.

## Apps and Wi-Fi names

App rules use platform-specific identifiers, such as process names on computers and package names on Android. See [Processes and apps](../reference/config/rules/conditions.md#processes-and-apps). iPhone withholds app identity from VPN apps. App rules never match and connection lists lack app names. Use domain rules there.

macOS and Android treat Wi-Fi names as location information and require permission. Without it, or on Windows, `wifi_ssid` cannot match. Distinguishing home from work and remembering network findings require neither names nor this permission.

The Windows app can display the current Wi-Fi name or wired network profile name. Manual names take priority. If no name or corresponding adapter is available, it shows the network type and gateway. System names appear locally only, outside the kernel's network history and routing decisions.

## Computers

On macOS both the system proxy and TUN require root, provided by the service installed by the app. On Windows the system proxy affects only the current user and needs no administrator access. TUN does. Linux uses the CLI for installation and management, with an optional web panel.

On Windows only the system service preserves connections during updates. Kernels running in a terminal require a restart. Windows currently cannot retrieve incoming Tailscale files from the inbox. Specify [`taildrop_directory`](../reference/device.md#local-endpoint-identity) in device settings to receive files directly there.

## Android

### VPN app selection

Include or exclude selected apps in Settings, then reconnect the VPN. Excluded apps bypass Rivulet and produce no connection records. See [Choosing VPN apps](capture.md#choosing-vpn-apps) for differences from app rules.

### LAN

The phone's Wi-Fi subnet bypasses the VPN. Casting, printing, and NAS access work as usual outside routing rules. On Android 17 or later, grant Nearby devices permission to reach other LAN addresses and paired computers.

### Android background limits

System or vendor battery saving may stop the VPN after screen lock. Settings lists required changes under the option to stay connected while locked, such as allowing background activity. Xiaomi phones also require autostart and unrestricted battery use.

You can also enable Always-on VPN in system settings to have Android restart it.

## iPhone and iPad

### Apple push notifications

The system maintains a connection to Apple for iPhone notifications. The Apple Push setting determines whether it enters the VPN.

| Option | Wi-Fi | Cellular |
| --- | --- | --- |
| Bypass | Direct | Direct |
| System default | VPN | Direct |
| Capture cellular too | VPN | VPN |

Usually leave the system default. Capturing cellular too can briefly disconnect the entire phone during VPN reconnection, startup failure, or Rivulet updates. Restore the default if notifications slow down or disappear. Changing this while connected restarts the VPN.

If connectivity stays down after an update, disable the VPN in system settings.

### Memory limits

iOS terminates the VPN extension if it exceeds roughly 50 MB, causing a sudden disconnect. The kernel limits buffers and records accordingly.

### Local network

The system asks for local network access on first use. Without permission, connecting to paired computers and sharing configurations nearby are unavailable.
