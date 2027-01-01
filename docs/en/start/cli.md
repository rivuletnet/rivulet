# Command line

The command-line interface is in English. This guide installs Rivulet on Linux, starts a local proxy, and sets it up as a system service. The macOS and Windows apps bundle the same command. Enable Command Line in Settings to use it.

By default, only root can control the system service. After installation, prefix `rivulet` with `sudo` for both queries and changes. To grant access to other users, see [Control interface](../reference/device.md#control-interface).

## Installation

Download `linux-x86_64.tar.gz` or `linux-arm64.tar.gz` for your processor from the [releases page](https://github.com/rivuletnet/rivulet/releases). Extract it and enter the directory. This example uses the x86_64 build.

```sh
tar -xzf Rivulet-0.6.5-linux-x86_64.tar.gz
cd Rivulet-0.6.5-linux-x86_64
sudo install -m 755 rivulet /usr/local/bin/
rivulet --version
```

The binary includes the web panel. The archive also contains this manual, example configurations, and man pages.

## Write a configuration

Two files control the setup. The configuration determines where connections go, and device settings specify listening ports. The following example sends all connections directly and accepts HTTP and SOCKS5 on port 7488.

```sh
sudo install -d -m 700 /etc/rivulet /var/lib/rivulet
echo '{ "final": "direct" }' | sudo install -m 600 /dev/stdin /etc/rivulet/config.jsonc
echo '{ "proxy": { "port": 7488 } }' | sudo install -m 600 /dev/stdin /var/lib/rivulet/device.jsonc
sudo rivulet config check
```

## Start and verify

```sh
sudo rivulet service install
curl --proxy http://127.0.0.1:7488 https://example.org/
sudo rivulet flows closed
sudo rivulet why example.org
```

The first command requires systemd. It installs the service, enables it at boot, starts it, and waits until the new kernel responds. `flows closed` lists recently closed connections. `why` shows the route to a destination and the rule that matched.

Without systemd, or for a temporary session, replace the first command with `sudo rivulet run`. Press Ctrl+C to stop.

## Use your own nodes

If you have a subscription URL, run the following commands.

```sh
sudo rivulet profiles add https://provider.example.org/profile --select
sudo rivulet groups list
sudo rivulet groups list 节点选择
sudo rivulet groups select 节点选择 'Japan 01'
```

Substitute your subscription URL and actual group and node names. Use `groups list` to find a manual group, then `groups list GROUP` to see its members, current selection, and latest latency measurements. Quote names containing spaces. To write your own configuration, adapt an [example](../examples/index.md), preview it with `sudo rivulet config plan FILE`, and apply it with `sudo rivulet config apply FILE`.

## Capture all traffic

```sh
sudo rivulet capture set tun on
```

This also captures apps without proxy settings. Run `sudo rivulet capture set tun off` to restore the previous state. See [Capturing traffic](../guide/capture.md). If you're administering a server remotely, first make sure traffic back to your login address goes directly.

## Working with agents

Claude Code, Codex, and other agents can inspect and change the proxy directly with `rivulet` without installing a plugin. See [Working with agents](../guide/agent.md) for available actions and how to review and undo changes.

## Update and uninstall

For builds with a built-in update source, run `sudo rivulet update --install`. Add `--restart` if the versions cannot hand over to each other. Otherwise, download a new build from the [releases page](https://github.com/rivuletnet/rivulet/releases), extract it, and enter the new directory as above. Substitute the version and architecture you downloaded.

```sh
sudo install -m 755 ./rivulet /usr/local/bin/rivulet
sudo /usr/local/bin/rivulet service install
```

The second command updates the installed system service. If you only use `rivulet run`, skip it and restart the process manually.

To remove the system service, run the following command.

```sh
sudo rivulet service uninstall
```

By default, uninstalling preserves configuration (`/etc/rivulet`), device settings and state (`/var/lib/rivulet`), the cache (`/var/cache/rivulet`), and the manually installed binary. Add `--purge` to remove the state and cache directories as well. To remove the binary, run `sudo rm /usr/local/bin/rivulet`.

See the [CLI reference](../reference/cli.md) for all commands, [Device settings](../reference/device.md) for local fields, and [Control interface](../reference/control.md) for programmatic access.
