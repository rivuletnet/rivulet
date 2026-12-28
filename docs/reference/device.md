# 本机设置

本机设置保存只属于这台设备的内容：怎样接管流量、监听哪些端口、端点的密钥，以及谁可以控制内核。它与配置分开存放，切换配置时保持不变。

App 的「设置」中可以修改常用的部分。使用命令行时，用 `rivulet device show` 查看，用 [`rivulet device set`](cli.md#本机设置) 修改。

## 文件

内容保存在[状态目录](cli.md#目录)的 `device.jsonc` 中，格式与配置相同：

```jsonc [device.jsonc]
{
  "proxy": { "port": 7488 },
  "capture": { "system_proxy": true }
}
```

内核只在启动时读取这个文件。运行期间的修改由内核写回，不保留注释。文件可能含有私钥和认证码，应设为仅本人可读。

顶层可以使用以下字段：

| 字段 | 内容 |
| --- | --- |
| `proxy` | [代理端口](#代理端口) |
| `capture` | [接管方式](#接管方式) |
| `tun` | [虚拟网卡](#虚拟网卡)的参数 |
| `inbounds` | 其他[监听](listeners.md) |
| `endpoints` | [端点的本机身份](#端点的本机身份) |
| `control` | [控制接口](#控制接口) |
| `standby` | [待机](../guide/running.md#待机)，停止全部监听、端点和接管，只保留控制接口 |

## 代理端口

`proxy` 在本机回环地址打开一个端口，同时支持 SOCKS5 和 HTTP。这个端口不要求认证，使用 Tailscale 或 WireGuard 端点时，对端可以通过[本机的隧道地址](config/endpoints/tailscale.md#其他设备访问本机)使用它。需要允许局域网使用、要求认证或打开多个端口时，改用[监听](listeners.md)。

App 首次开启本机代理时使用端口 `7488`。将 `proxy.enabled` 设为 `false` 可以关闭监听并保留端口和名字。关闭时仍须填写 `port`，系统代理不能选用这个监听。再次开启时，将 `enabled` 设为 `true` 或省略该字段。

<!-- fields:device@proxy. -->

### `proxy.port`

必填，整数。

监听的端口。

### `proxy.enabled`

可选，布尔值，默认 `true`。

是否启用本机代理。

### `proxy.name`

可选，字符串。

监听的名字。

<!-- /fields -->

## 接管方式

系统代理和虚拟网卡是两个独立的开关，默认都关闭，可以同时打开。两者的区别和选择方法见[接管流量](../guide/capture.md)。日常切换在 App 中进行，或使用 [`rivulet capture`](cli.md#设备接管)。

手机上由系统 VPN 建立虚拟网卡，不使用这两个开关。

<!-- fields:device@capture. -->

### `capture.inbound`

可选，字符串。

系统代理使用的监听的名字，需要同时启用 `system_proxy`。有多个 mixed 或 HTTP 监听时必填。

### `capture.system_proxy`

可选，布尔值，默认 `false`。

将系统代理设为本机的 mixed 或 HTTP 监听。

### `capture.tun`

可选，布尔值，默认 `false`。

通过 TUN 接管流量。电脑上只填写 `tun` 中的参数不会启用接管。

<!-- /fields -->

## 虚拟网卡

`tun` 设置虚拟网卡的参数，都可以省略。填写它不会打开接管，开关是上面的 `capture.tun`。网卡怎样选择地址、各种协议怎样处理，以及严格路由和崩溃时断网的作用与限制，见[接管流量](../guide/capture.md#虚拟网卡)。

<!-- fields:device@tun. -->

### `tun.address`

可选，字符串数组。

虚拟网卡的地址和前缀长度，省略时自动选择空闲的 IPv4 和 IPv6 地址段。启用 `system_dns` 时，地址段中还需要有一个可用的地址，例如使用 `/30`。

### `tun.auto_route`

可选，布尔值，默认 `true`。

自动添加路由，将流量导入虚拟网卡，不替换系统的默认路由。只处理网卡拥有地址的地址族。自行管理路由时关闭。

### `tun.block_when_down`

可选，布尔值，默认 `false`。

内核意外停止或无法启动时，拒绝原本进入虚拟网卡的流量，局域网不受影响。需要启用 `auto_route`，只对 Linux 和 macOS 的系统服务有效。

### `tun.dns_hijack`

可选，布尔值，默认 `true`。

由 Rivulet 回答进入虚拟网卡的 DNS 查询，包括发往任意地址 53 端口的 UDP 和 TCP。

### `tun.exclude_package`

可选，字符串数组。

不接管这些应用的流量。只对 Android 有效。

### `tun.include_package`

可选，字符串数组。

只接管这些应用的流量。只对 Android 有效，不能与 `exclude_package` 同时使用。

### `tun.interface_name`

可选，字符串。

虚拟网卡的名字，省略时由系统分配。macOS 上只能是 `utun` 加数字，Linux 上可以用 `%d` 表示自动编号。

### `tun.mtu`

可选，整数，默认 `9000`。

虚拟网卡的 MTU。iOS 上超过系统允许的值时自动降低。

### `tun.name`

可选，字符串。

名字，供规则、`detour`、组和命令行等引用。

### `tun.route_address`

可选，字符串数组。

导入虚拟网卡的地址段，默认为全部。网卡没有对应地址族的地址时报错。

### `tun.route_exclude_address`

可选，字符串数组。

不导入虚拟网卡的地址段，从 `route_address` 中排除。

### `tun.strict_route`

可选，布尔值，默认 `false`。

阻止流量绕过虚拟网卡：未导入的地址族无法访问，不经过网卡的 DNS 查询被拒绝。需要启用 `auto_route`。

### `tun.system_dns`

可选，布尔值。

将系统 DNS 设为虚拟网卡中的地址，默认与 `auto_route` 相同。需要启用 `dns_hijack`。

<!-- /fields -->

## 端点的本机身份

配置中的[端点](config/endpoints/index.md)描述网络，本机在网络中的身份写在这里，以端点的名字为键：

```jsonc [device.jsonc]
{
  "endpoints": {
    "家庭网络": { "hostname": "laptop", "exit_node": "nas" },
    "office": { "private_key": "<本机的私钥>", "address": ["10.42.0.2/32"] }
  }
}
```

`address`、`listen_port`、`private_key` 和 `peers` 用于 WireGuard，其余用于 Tailscale。

<!-- fields:device@endpoints. -->

### `address`

可选，字符串数组。

本机在隧道中的地址，可以填写多个。

### `advertise_exit_node`

可选，布尔值，默认 `false`。

是否作为出口节点供其他设备使用，经管理员批准后生效。

### `advertise_routes`

可选，字符串数组。

向 tailnet 发布的子网，经管理员批准后生效。其他设备发往这些子网的连接按规则处理。

### `advertise_tags`

可选，字符串数组。

申请使用的标签，用于访问控制，例如 `["tag:server"]`。

### `auth_key`

可选，字符串。

预授权密钥，在首次登录或登录过期时使用。省略时用 `rivulet tailscale login` 取得登录链接。

### `ephemeral`

可选，布尔值，默认 `false`。

注册为临时设备，离线后由控制服务器删除。

### `exit_node`

可选，字符串。

使用的出口节点，填写该设备的 MagicDNS 名字、设备名或 tailnet 地址。交给端点的流量中，目标不在 tailnet 内的部分经它发出。

### `hostname`

可选，字符串。

在 tailnet 中显示的设备名，也用于生成 MagicDNS 名字，最多 63 字节。电脑默认使用主机名，iPhone 使用机型，Android 使用系统中的设备名称或机型。

### `listen_port`

可选，整数，默认 `0`。

使用的 UDP 端口，`0` 表示每次启动时随机选择。需要其他设备主动连接本机时，应填写固定端口。

### `peers`

可选，对象。

各对端的本机设置，以对端的公钥为键。

#### `peers.<名称>.pre_shared_key`

可选，字符串。

预共享密钥，使用 base64 编码，两端必须一致，可以用 `wg genpsk` 生成。

### `private_key`

可选，字符串。

本机的私钥，使用 base64 编码，可以用 `wg genkey` 生成。

### `state_directory`

可选，字符串，默认 `tailscale`。

保存登录密钥的目录，相对路径以配置文件所在目录为基准。省略时，第一个端点使用 `tailscale`，其余依次使用 `tailscale-2`、`tailscale-3`。

### `taildrop_directory`

可选，字符串。

保存 Taildrop 收到的文件的目录，相对路径以配置文件所在目录为基准。省略时存入收件箱，在 App 中或用 `rivulet tailscale file get` 取出。

<!-- /fields -->

## 控制接口

`control` 设置哪些用户和账号可以控制内核。网页面板的用途、账号的级别和从其他设备访问的方法见[网页面板和远程控制](../guide/panel.md)，协议见[控制接口](control.md)。将 `control.http.enabled` 设为 `false` 后，面板和远程控制停止监听，端口、监听地址和 TLS 设置保留。关闭时仍须填写 `listen_port`。本机控制接口不受影响。

以下例子在一个地址上开启面板，并建立一个账号：

```jsonc [device.jsonc]
{
  "control": {
    "http": { "listen": "192.0.2.10", "listen_port": 7489 },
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

`password_hash` 由 `rivulet passwd` 生成，示例中的值需要替换。打开 `http://192.0.2.10:7489/` 后用账号登录。允许其他设备访问时应配置 `http.tls`，否则密码以明文传输。没有网页面板的构建只显示一页说明，控制接口仍可使用。

- 能够连接本机控制接口的用户拥有全部权限。`unix_users` 在 Windows 上填写用户名，例如 `电脑名\用户名`。
- 允许当前登录桌面的用户，用启动参数 `--allow-console-user`，见[系统服务](cli.md#系统服务)。
- 经 HTTP 登录的账号不能修改 `control`。
- 修改立即生效，不需要重启。证书文件更新后自动使用新证书，新证书无效时继续使用原证书。

### 控制接口的参数

<!-- fields:control -->

### `accounts`

可选，对象数组。

可以登录网页面板和远程控制的账号。

#### `accounts[].level`

必填，取值为 `read_only`、`test_traffic`、`modify_state`、`destructive`。

允许的操作，后一级包含前一级。`read_only` 只能查看，`test_traffic` 可以测速和诊断，`modify_state` 可以切换节点和修改配置，`destructive` 还可以断开连接。

#### `accounts[].password_hash`

必填，字符串。

密码的哈希，用 `rivulet passwd` 生成。

#### `accounts[].username`

必填，字符串。

用户名，1 到 64 个字符，只能包含英文字母、数字、`.`、`_`、`-` 和 `@`。

### `http`

可选，对象。

HTTP 端口，供网页面板和远程控制使用，省略时不开启。

#### `http.listen_port`

必填，整数。

监听的端口。

#### `http.enabled`

可选，布尔值，默认 `true`。

是否启用网页面板和远程控制。

#### `http.listen`

可选，字符串，默认 `127.0.0.1`。

监听的 IP 地址，默认只允许本机访问。允许其他设备访问时，建议同时设置 `tls`。

#### `http.session_ttl`

可选，字符串，默认 `1d`。

登录的有效期，必须是大于零的整秒。

#### `http.tls`

可选，对象。

HTTPS 的证书和私钥，文件改动后自动更新。

##### `http.tls.certificate_path`

必填，字符串。

证书文件，格式为 PEM。相对路径以配置文件所在目录为基准。

##### `http.tls.key_path`

必填，字符串。

私钥文件，格式为 PEM。相对路径以配置文件所在目录为基准。

### `unix_users`

可选，数组，元素为字符串或整数。

除运行内核的用户外，允许控制内核的系统用户，填写用户名或 UID。

<!-- /fields -->
