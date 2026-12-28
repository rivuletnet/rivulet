# MASQUE

MASQUE 通过 [CONNECT-IP](https://www.rfc-editor.org/rfc/rfc9484.html) 建立 IP 隧道，转发 TCP、UDP 和 ping，默认使用 HTTP/3。服务端需要支持 HTTP Basic 认证并分配隧道地址，例如 [Xray 的 MASQUE 入站](https://xtls.github.io/en/config/inbounds/masque.html)。

```jsonc
"nodes": [
  { "name": "东京", "type": "masque", "server": "proxy.example.org:443", "username": "guest", "password": "<密码>" }
]
```

## 参数

<!-- fields:node:masque -->

### `password`

必填，字符串。

密码。

### `username`

必填，字符串。

用户名，不能包含 `:`。

### `host`

可选，字符串。

请求的主机名，默认使用 TLS 服务器名或节点地址。

### `http_version`

视情况必填，取值为 `h2`、`h3`，默认 `h3`。

HTTP 版本，`h2` 为 HTTP/2，`h3` 为 HTTP/3。HTTP/3 不支持 `detour`。

### `mtu`

可选，整数，默认 `1280`。

隧道中 IP 数据包的大小上限，单位为字节。

### `path`

可选，字符串，默认 `/.well-known/masque/ip/*/*/`。

请求路径，需要与服务端一致。

### 通用参数

另有 `name`、`server`、`detour`、`tls.server_name`、`tls.certificate`、`tls.certificate_path`、`tls.insecure`，见[通用参数](common.md)。始终使用 TLS，不需要填写 `tls.enabled`。`detour` 只能用于 HTTP/2。

<!-- /fields -->

## 隧道

隧道在首次使用时建立，由 Rivulet 自行处理，不需要系统权限，也不会出现在系统的网卡列表中。目标域名由本机的 DNS 解析，能否使用 IPv4、IPv6 和 ping 取决于服务端。服务端更换已分配的地址时，当前隧道结束，下次连接时重新建立。

服务端使用自定义路径时，两端的 `path` 需要一致，其中的 `{target}` 和 `{ipproto}` 都替换为 `*`。

## HTTP/2

当前网络不允许 UDP 时，将 `http_version` 设为 `h2`。使用 HTTP/3 时，网络路径需要能够承载 1280 字节的数据包，否则无法连接。

## 使用限制

不支持 Cloudflare WARP 的设备认证、固定的隧道地址和 CONNECT-UDP。
