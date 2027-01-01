# 命令行

本页在 Linux 上安装 Rivulet，启动一个本机代理，再把它装成系统服务。macOS 和 Windows 的 App 自带同一个命令，在「设置」中打开「命令行」后即可使用。命令行的帮助和输出始终使用英文，不随客户端语言切换。

系统服务默认只允许 root 控制。安装后，查询和修改都要在 `rivulet` 前加 `sudo`。如需授权其他用户，见[控制接口](../reference/device.md#控制接口)。

## 安装

从[发布页](https://github.com/rivuletnet/rivulet/releases)下载与处理器对应的 `linux-x86_64.tar.gz` 或 `linux-arm64.tar.gz`。以 x86_64 版为例，解压后进入目录。

```sh
tar -xzf Rivulet-0.7.1-linux-x86_64.tar.gz
cd Rivulet-0.7.1-linux-x86_64
sudo install -m 755 rivulet /usr/local/bin/
rivulet --version
```

网页面板已包含在程序中。压缩包还带有这套文档、配置示例和手册页。

## 编写配置

设置分为两份：配置决定连接的去向，本机设置决定监听端口。以下内容让所有连接直连，并在 7488 端口接受 HTTP 和 SOCKS5。

```sh
sudo install -d -m 700 /etc/rivulet /var/lib/rivulet
echo '{ "final": "direct" }' | sudo install -m 600 /dev/stdin /etc/rivulet/config.jsonc
echo '{ "proxy": { "port": 7488 } }' | sudo install -m 600 /dev/stdin /var/lib/rivulet/device.jsonc
sudo rivulet config check
```

## 启动并验证

```sh
sudo rivulet service install
curl --proxy http://127.0.0.1:7488 https://example.org/
sudo rivulet flows closed
sudo rivulet why example.org
```

第一条命令安装并启动开机自启的服务，等到新内核可以应答后再返回，需要使用 systemd 的系统。`flows closed` 列出刚结束的连接，`why` 说明目标的去向和命中的规则。

没有 systemd，或仅需临时运行时，用 `sudo rivulet run` 代替第一条命令，按 Ctrl+C 停止。

## 使用自己的节点

有订阅地址时：

```sh
sudo rivulet profiles add https://provider.example.org/profile --select
sudo rivulet groups list
sudo rivulet groups list 节点选择
sudo rivulet groups select 节点选择 '日本 01'
```

请将示例地址换成自己的订阅地址。先用 `groups list` 找到手动组，再用 `groups list 组名` 查看可选成员、当前选择和最近一次测速的延迟。名称含空格时保留引号。自行编写时，从[配置示例](../examples/index.md)选择一份修改，先用 `sudo rivulet config plan 文件` 预览，再用 `sudo rivulet config apply 文件` 应用。

## 接管全部流量

```sh
sudo rivulet capture set tun on
```

打开后，未设置代理的应用也由 Rivulet 处理。`sudo rivulet capture set tun off` 恢复原状，见[接管流量](../guide/capture.md)。通过远程登录操作服务器时，先确认去往登录来源的连接是直连。

## 交给 agent

Claude Code、Codex 等 agent 可以直接使用 `rivulet` 命令查看和修改代理，不需要安装插件。能做什么、怎样查看和撤销它的修改，见[交给 agent](../guide/agent.md)。

## 更新和卸载

内置更新来源的版本可以用 `sudo rivulet update --install` 升级，新旧版本不能交接时需要加 `--restart`。没有内置更新来源时，请从[发布页](https://github.com/rivuletnet/rivulet/releases)下载新版本，按本页开头的步骤解压并进入新目录。将示例中的版本号和架构换成下载的版本号和架构。

```sh
sudo install -m 755 ./rivulet /usr/local/bin/rivulet
sudo /usr/local/bin/rivulet service install
```

第二条命令更新已安装的系统服务。仅用 `rivulet run` 时，跳过这条命令，停止旧进程后重新启动。

卸载系统服务请运行以下命令。

```sh
sudo rivulet service uninstall
```

默认卸载保留配置（`/etc/rivulet`）、本机设置和状态（`/var/lib/rivulet`）、缓存（`/var/cache/rivulet`）以及手动安装的命令行程序。卸载时加 `--purge` 会同时删除状态目录和缓存目录。如果不再需要命令行程序，请运行 `sudo rm /usr/local/bin/rivulet`。

全部命令见[命令行参考](../reference/cli.md)，本机设置的字段见[本机设置](../reference/device.md)，供程序调用的接口见[控制接口](../reference/control.md)。
