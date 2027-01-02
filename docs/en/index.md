---
title: Rivulet manual
---

# Getting started

Rivulet uses rules to decide whether to connect directly, use a proxy, or block each connection. Rivulet comes without nodes. Have a subscription URL or your own server ready before you start.

## Installation

Download the package for your system from the [releases page](https://github.com/rivuletnet/rivulet/releases/latest).

| System | Requirements | Installation |
| --- | --- | --- |
| macOS | macOS 27 on Apple silicon | Open the `.dmg` and drag Rivulet to Applications |
| [Windows 10 / 11](start/install.md#windows-10-and-windows-11) | Windows 10 21H2 (build 19044) or later, x64 | Run the installer and approve the administrator prompt |
| Android | Android 12 or later on 64-bit ARM | Open the `.apk` and allow installation when prompted |
| iPhone and iPad | iOS 27 | Currently available only as a [source build](start/build.md) |
| Linux and servers | glibc 2.28 or later | See [Command line](start/cli.md) |

On macOS and Windows you may need to [allow Rivulet to open](start/install.md#blocked-on-first-launch) the first time.

The apps and web panel follow your system or browser language by default. You can choose Simplified Chinese, English, or Russian. Your choice stays on this device when you sync a configuration. The command line always uses English.

## Add a subscription

Open Rivulet, choose to import a configuration during setup, and paste the subscription URL. If the subscription includes rules, Rivulet uses them as supplied. If it contains only nodes, traffic goes through the Node Selection group (`节点选择`), which defaults to the node with the lowest latency.

- If you've used Clash, sing-box, or Surge, you can [import your existing configuration](guide/import.md).
- If you run your own server, see [Nodes](reference/config/nodes/index.md).

## Connect

Choose how to capture traffic during setup. Use TUN for all apps or the system proxy if you only need a browser. Phones always use the system VPN. You'll be asked to allow a VPN configuration the first time. See [Capturing traffic](guide/capture.md) for a comparison.

## Check the connection

Open a website in your browser. When traffic appears on the home screen, Rivulet is handling your connections. If the site won't load, follow the [troubleshooting steps in Connections](guide/connections.md#when-a-site-won-t-load).

You're ready for everyday use. To customize your setup, start with these topics in order.

1. [How it works](guide/how-it-works.md) walks through a connection and the settings that affect each step.
2. [Configuration](reference/config/index.md) covers the file structure and what happens when you omit a setting.
3. [Rules](reference/config/rules/index.md) shows how to change the route for a site or app.
4. [Making and undoing changes](guide/changes.md) explains when changes take effect and how to recover from a mistake.
5. [Insights](guide/insight.md) helps you diagnose slow or failed connections.

See [Multiple devices](guide/devices.md) to use Rivulet on more than one device. To get help with configuration and troubleshooting from Claude Code, Codex, or another agent, see [Working with agents](guide/agent.md). For other questions, see the [FAQ](guide/faq.md).
