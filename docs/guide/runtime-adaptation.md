# 网络异常时的自动调整

网络只有一部分功能异常时，例如 IPv6 或 QUIC 不通，内核会改用其他方式建立连接，恢复后自动改回。这样的判断称为「结论」。它们根据真实连接得出，属于[洞察](insight.md#提醒)中「已自动处理」的事项，通常不需要理会。本页说明如何查看、清除结论，以及如何在配置中指定走法。判断的依据见[设计说明](../design.md#网络变化)。

## 可能的结论

| 结论 | 清除时的名字 | 内核的处理 |
| --- | --- | --- |
| IPv6 不通 | `ipv6-unreachable` | 直连只使用 IPv4，经节点的连接尽可能将域名交给节点 |
| QUIC 不通 | `quic-unreachable` | 立即拒绝 QUIC，使应用改用 TCP |
| 大包不通 | `mtu-blackhole` | 新连接使用较小的分段，仅限 Linux、安卓和 macOS 系统服务 |
| 需要网页登录 | `captive-portal` | 登录页直连，其余流量仍按规则处理 |
| DNS 应答可疑 | `suspect-dns` | 5 分钟内忽略该域名的本地解析结果，重新匹配规则 |

## 查看

```sh
rivulet networks conclusions
rivulet networks conclusions --wide   # 包括依据的次数和范围
```

`network` 表示结论针对当前网络的直连，`node` 表示只针对该节点。要查看某条连接是否受到影响，使用 `rivulet flows show <编号>`。

## 清除

内核会借助真实连接定期复核，通常不需要手动清除。确定网络已经恢复时，可以立即清除：

```sh
rivulet networks clear current                    # 当前网络的全部结论
rivulet networks clear current ipv6-unreachable   # 只清除一种
rivulet networks clear 东京                       # 一个节点的结论
```

清除后，新连接重新尝试原来的走法，已有连接不受影响。问题仍然存在时，内核会再次得出相同的结论。

## 网络需要网页登录

内核确认网络需要登录后，`rivulet status` 显示登录页的地址。在浏览器中打开并登录，任何一条经节点的连接成功后，恢复正常。安卓使用系统的登录通知，不显示地址。

登录页无法完整显示时，可以让全部流量临时直连 10 分钟：

```sh
rivulet networks bypass-portal
```

登录完成后，临时直连提前结束。没有检测到登录页时，这条命令会拒绝执行。

## 在配置中指定走法

写明的配置优先于自动调整：

- **IPv6。** 写明 `dns.strategy` 后，内核按该策略选择地址，不再因结论停用 IPv6，写成默认值 `prefer_ipv4` 也同样有效。见 [DNS 策略](../reference/config/dns/index.md)。
- **DNS 应答。** 由 `dns.hosts`、DNS 规则或指定的 DNS 服务器回答的域名，不判断应答是否可疑。
- **QUIC。** 需要始终禁止 QUIC 时，用[规则](../reference/config/rules/index.md#常见的需求)拒绝。不能用配置关闭 QUIC 的自动判断。

## 保存范围

当前网络的结论按网络保存，再次连接时沿用，并在第一次使用时复核。90 天没有连接的网络会删除记录。蜂窝网络和节点的结论只保留在内存中。DNS 应答可疑的结论不保存。

设备睡眠 30 秒以上再唤醒时，[按更换网络处理](running.md#睡眠和更换网络)。只经中继连接的 Tailscale 端点会检查原有连接是否可用，将 `wake_relay_probe` 设为 `false` 可以关闭这项检查。
