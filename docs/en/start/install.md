# First launch, updates, and removal

See [Getting started](../index.md#installation) for packages and installation instructions. Use `SHA256SUMS` on the releases page to verify your download.

## Blocked on first launch

The macOS and Windows packages currently lack a developer signature, so your system may block the first launch. Once you've confirmed the file came from the releases page, follow the steps for your system.

- **macOS** — Choose Done. Avoid Move to Trash. Open System Settings › Privacy & Security, scroll to the bottom of the right pane, and choose Open Anyway next to Rivulet. Choose Open Anyway again and enter an administrator password. Repeat these steps after manually replacing the app with a new version.
- **Windows** — In the “Windows protected your PC” dialog, choose More info, then Run anyway.

Managed computers may prevent you from making this exception.

## Windows 10 and Windows 11

Starting with Rivulet 0.7.2, Windows 10 and Windows 11 use the same installer. Its filename ends in `windows-x86_64-setup.exe`.

Press `Win + R` and enter `winver` to check your Windows version and build number. Windows 10 requires version 21H2 (build 19044) or later.

If Setup reports .NET error `0x80131506`, install the latest cumulative update for Windows, restart your computer, and run Setup again.

## Updates

Installing a new version replaces the old one and preserves your configuration and settings. Builds with an update source download updates in the background and notify you. You decide when to switch.

On macOS, Linux, and Windows with the system service, the old kernel continues handling existing connections during kernel updates. See [Connections during updates](../guide/running.md#connections-during-updates) for exceptions.

On Android, if the system prompts you after you choose Update, allow Rivulet to install apps and return. Installation may finish without another prompt. The VPN disconnects briefly and reconnects automatically.

## Uninstall

| System | How to uninstall | What remains |
| --- | --- | --- |
| macOS | In Settings, choose Uninstall Rivulet… from the System Service menu, or delete the app directly | Choose whether to keep data or remove everything. Deleting the app directly leaves configuration in `/usr/local/etc/rivulet` |
| Windows | Uninstall from Installed apps | Choose whether to remove everything or keep data in `C:\ProgramData\Rivulet` |
| Android | Uninstall the app | Configuration is removed |
| Linux | `sudo rivulet service uninstall` | Configuration, state, and cache remain. Add `--purge` to remove state and cache |

Uninstalling restores the system proxy, DNS, and routes. On Linux, the manually installed binary remains. Remove it with `sudo rm /usr/local/bin/rivulet` if you no longer need it.
