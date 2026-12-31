//! The configuration's JSON Schema (draft 2020-12), with descriptions in
//! Chinese, for editors, the panel and the App.
//!
//! The schema is written here by hand next to the parser and kept equal to
//! it by tests: every example and test configuration validates against it,
//! and probing each object of a configuration with every field name the
//! schema knows checks that the parser accepts exactly the fields the
//! schema lists there (see `crates/config/tests/schema.rs`).
//!
//! Shape conventions, which those tests rely on: every object lists its
//! `properties` with `additionalProperties: false`; alternatives of
//! different object shapes are a `oneOf` whose branches differ in a `const`
//! `type` (or in JSON type); `$ref` points into `#/$defs`.
//!
//! Every component type also carries what user interfaces need to show it
//! without code of their own per type:
//!
//! - `title`: its display name, like `Shadowsocks` or `直连`;
//! - `x-rivulet-role` (outbounds and endpoints): how interfaces treat it —
//!   `node` (a proxy server), `group` (a selector), `direct`, `block` or
//!   `endpoint`;
//! - `x-rivulet-primary` (outbounds and endpoints): the fields a form shows
//!   first, in order; it lists every required field but `type` and `tag`,
//!   and the other fields go under "more". On nested settings (`tls`,
//!   `multiplex`) it only puts those fields first;
//! - `x-rivulet-server`, `x-rivulet-port` (nodes): the fields holding the
//!   server's address and port, for lists showing "type · address";
//! - `x-rivulet-secret: true` on a field: a password or key that interfaces
//!   mask, and `rivulet` too where it prints a configuration
//!   (`crate::secrets`). On `additionalProperties` it marks the values of a
//!   map, such as request headers. What the control interface hides from
//!   callers is decided by `crate::control`, not by this mark;
//! - `x-rivulet-types` on a device endpoint setting: the endpoint types it
//!   applies to;
//! - `x-rivulet-reference: "outbound"` on a field: it names an outbound or
//!   endpoint by tag, like `detour`;
//! - `title` on the fields of outbounds, endpoints and their nested
//!   settings: the label forms show ([`FIELD_TITLES`]);
//! - `x-rivulet-enum-titles` next to an `enum`: the display names of its
//!   values, in the same order, where the values themselves are not words
//!   a user reads (like `unsafe-raw`). Values that are names already (like
//!   `aes-256-gcm`) have none;
//! - `x-rivulet-tls-title` (nodes): the display name when the node's
//!   `tls.enabled` is `true`, like `HTTPS` for `HTTP`;
//! - `const` on a field: its one valid value, like `tls.enabled` of a
//!   protocol that always uses TLS. Forms do not show a field with one
//!   valid value.
//!
//! Outbound types are listed in the order interfaces offer them; the first
//! node is what a new node starts as.
use serde_json::{Map, Value, json};

fn string(description: &str) -> Value {
    json!({ "type": "string", "description": description })
}
fn tag(description: &str) -> Value {
    json!({ "type": "string", "minLength": 1, "maxLength": 64, "description": description })
}
fn boolean(description: &str, default: bool) -> Value {
    json!({ "type": "boolean", "default": default, "description": description })
}
fn port(description: &str) -> Value {
    json!({ "type": "integer", "minimum": 0, "maximum": 65535, "description": description })
}
fn duration(description: &str, default: Option<&str>) -> Value {
    let mut v = json!({
        "type": "string",
        "pattern": "^[0-9]+(ms|s|m|h|d)$",
        "description": description,
    });
    if let Some(d) = default {
        v["default"] = json!(d);
    }
    v
}
fn list(items: Value, description: &str) -> Value {
    json!({ "type": "array", "items": items, "description": description })
}
/// A single value or a nonempty list of them, as rule conditions accept.
fn one_or_many(item: Value, description: &str) -> Value {
    json!({
        "description": description,
        "anyOf": [item.clone(), { "type": "array", "items": item, "minItems": 1 }],
    })
}
fn with(mut v: Value, extra: Value) -> Value {
    if let (Some(v), Value::Object(extra)) = (v.as_object_mut(), extra) {
        v.extend(extra);
    }
    v
}
/// An `enum` field with display names for its values
/// (`x-rivulet-enum-titles`), in the order of `values`.
fn choices(values: Value, titles: &[&str], extra: Value) -> Value {
    with(
        json!({ "enum": values, "x-rivulet-enum-titles": titles }),
        extra,
    )
}
fn reference(name: &str) -> Value {
    json!({ "$ref": format!("#/$defs/{name}") })
}
fn described_ref(name: &str, description: &str) -> Value {
    json!({ "$ref": format!("#/$defs/{name}"), "description": description })
}
fn object(description: &str, props: Vec<(&str, Value)>, required: &[&str]) -> Value {
    let mut properties = Map::new();
    for (k, v) in props {
        properties.insert(k.into(), v);
    }
    let mut v = json!({
        "type": "object",
        "description": description,
        "properties": properties,
        "additionalProperties": false,
    });
    if !required.is_empty() {
        v["required"] = json!(required);
    }
    v
}
/// One component type: `type` fixed to `name`, a required `name`, and its
/// fields.
fn component(
    name: &str,
    title: &str,
    description: &str,
    mut props: Vec<(&'static str, Value)>,
    required: &[&str],
) -> Value {
    let mut all = vec![
        (
            "type",
            json!({ "const": name, "description": format!("类型：`{name}`") }),
        ),
        ("name", tag("名字，供规则、`detour`、组和命令行等引用")),
    ];
    all.append(&mut props);
    let mut req = vec!["type", "name"];
    req.extend_from_slice(required);
    with(object(description, all, &req), json!({ "title": title }))
}
fn detour(description: &str) -> (&'static str, Value) {
    ("detour", outbound_ref(tag(description)))
}
/// Marks a field (or list item) as naming an outbound or endpoint by tag
/// (`x-rivulet-reference`).
fn outbound_ref(v: Value) -> Value {
    with(v, json!({ "x-rivulet-reference": "outbound" }))
}
/// The members of a group: names, and nodes of a subscription where they
/// belong among them.
fn members() -> Value {
    let nodes = object(
        "一个订阅中的节点，排列在此处。没有符合条件的节点时，此处拒绝连接，不会改用后面的成员",
        vec![
            ("subscription", tag("订阅名")),
            ("include", string("只包含原始名字匹配该正则表达式的节点")),
            ("exclude", string("排除原始名字匹配该正则表达式的节点")),
            (
                "sort",
                choices(
                    json!(["original", "name"]),
                    &["订阅里的顺序", "名字"],
                    json!({"default": "original", "description": "这些节点的排列顺序"}),
                ),
            ),
        ],
        &["subscription"],
    );
    list(
        json!({"anyOf": [outbound_ref(tag("节点、组或端点的名字")), nodes]}),
        "组的成员，按声明的顺序排列。可以是节点、组或端点的名字，也可以是一个订阅中的节点",
    )
}
/// Display names of fields, by name, for the fields of outbounds, endpoints
/// and their nested settings (`title`).
const FIELD_TITLES: &[(&str, &str)] = &[
    ("type", "类型"),
    ("name", "名字"),
    ("server", "服务器"),
    ("server_port", "端口"),
    ("server_ports", "跳跃端口"),
    ("hop_interval", "端口切换间隔"),
    ("congestion", "拥塞控制"),
    ("up_mbps", "上传速率（Mbps）"),
    ("down_mbps", "接收速率（Mbps）"),
    ("obfs", "混淆"),
    ("fec", "前向纠错"),
    ("paths", "路径数"),
    ("also", "其他入口"),
    ("look", "握手外观"),
    ("pq", "后量子密钥交换"),
    ("streams", "Streams"),
    ("sni", "外观域名"),
    ("relay_password", "入口中继密码"),
    ("insecure", "跳过证书校验"),
    ("username", "用户名"),
    ("password", "密码"),
    ("uuid", "用户 UUID"),
    ("flow", "流控"),
    ("transport", "传输层"),
    ("packet_encoding", "UDP 编码"),
    ("http_version", "HTTP 版本"),
    ("host", "请求主机"),
    ("path", "请求路径"),
    ("encryption", "VLESS 加密"),
    ("security", "载荷加密"),
    ("global_padding", "随机填充"),
    ("congestion_control", "拥塞控制"),
    ("udp_relay_mode", "UDP 转发模式"),
    ("heartbeat", "心跳间隔"),
    ("psk", "PSK"),
    ("version", "版本"),
    ("mode", "模式"),
    ("reuse", "复用连接"),
    ("method", "加密方式"),
    ("plugin", "插件"),
    ("plugin_opts", "插件参数"),
    ("multiplex", "多路复用"),
    ("udp_over_tcp", "UDP over TCP"),
    ("tls", "TLS"),
    ("reality", "REALITY"),
    ("short_id", "短 ID"),
    ("mldsa65_verify", "ML-DSA-65 验证公钥"),
    ("detour", "经过的出站"),
    ("idle_session_check_interval", "检查空闲会话的间隔"),
    ("idle_session_timeout", "空闲会话超时"),
    ("min_idle_session", "至少保留的空闲会话"),
    ("client_metadata", "客户端标识"),
    ("members", "成员"),
    ("subscriptions", "节点来源"),
    ("include", "只取名字匹配的"),
    ("exclude", "去掉名字匹配的"),
    ("default", "默认成员"),
    ("connection_policy", "换节点时已有的连接"),
    ("enabled", "启用"),
    ("server_name", "TLS 服务器名"),
    ("certificate", "额外信任的证书"),
    ("certificate_path", "额外信任的证书文件"),
    ("protocol", "协议"),
    ("process_name", "进程名"),
    ("process_path", "进程路径"),
    ("package_name", "应用标识"),
    ("max_connections", "最多几条连接"),
    ("min_streams", "开新连接前的流数"),
    ("max_streams", "每条连接最多几个流"),
    ("padding", "填充"),
    ("state_directory", "状态目录"),
    ("taildrop_directory", "Taildrop 目录"),
    ("auth_key", "预授权 key"),
    ("control_url", "控制服务器"),
    ("ephemeral", "临时节点"),
    ("hostname", "设备名"),
    ("accept_routes", "接受子网路由"),
    ("direct", "打洞直连"),
    ("listen_port", "直连端口"),
    ("exit_node", "出口节点"),
    ("exit_node_allow_lan_access", "局域网不经出口节点"),
    ("advertise_routes", "发布的子网"),
    ("advertise_exit_node", "提供出口节点"),
    ("advertise_tags", "ACL 标签"),
    ("udp_timeout", "UDP 超时"),
    ("private_key", "私钥"),
    ("address", "地址"),
    ("mtu", "MTU"),
    ("peers", "对端"),
    ("public_key", "公钥"),
    ("pre_shared_key", "预共享密钥"),
    ("allowed_ips", "允许的 IP"),
    ("persistent_keepalive_interval", "保活间隔"),
    ("reserved", "保留字节"),
    ("port", "端口"),
];
/// Inbound fields whose label differs from [`FIELD_TITLES`] or has none there.
const INBOUND_TITLES: &[(&str, &str)] = &[
    ("listen", "监听地址"),
    ("listen_port", "监听端口"),
    ("handshake_timeout", "握手超时"),
    ("users", "用户"),
    ("auto_route", "自动路由"),
    ("dns_hijack", "接管 DNS"),
    ("system_dns", "系统 DNS"),
    ("strict_route", "严格路由"),
    ("block_when_down", "崩溃时断网"),
    ("interface_name", "网卡名"),
    ("route_address", "导入网卡的范围"),
    ("route_exclude_address", "不导入网卡的范围"),
    ("include_package", "只导入这些应用"),
    ("exclude_package", "不导入这些应用"),
];
/// `v` with a [`FIELD_TITLES`] title on each of its properties that has
/// one and no title yet.
fn titled(v: Value) -> Value {
    titled_with(v, &[])
}
/// [`titled`], looking in `first` before [`FIELD_TITLES`].
fn titled_with(mut v: Value, first: &[(&str, &str)]) -> Value {
    if let Some(Value::Object(props)) = v.get_mut("properties") {
        for (name, p) in props.iter_mut() {
            let title = first.iter().chain(FIELD_TITLES).find(|(n, _)| n == name);
            if let (Some((_, t)), Some(p)) = (title, p.as_object_mut()) {
                p.entry("title").or_insert_with(|| json!(t));
            }
        }
    }
    v
}
/// Marks a field as a secret (`x-rivulet-secret`).
fn secret(v: Value) -> Value {
    with(v, json!({ "x-rivulet-secret": true }))
}
/// An outbound or endpoint type with its role and its primary fields
/// (`x-rivulet-role`, `x-rivulet-primary`).
fn role(component: Value, role: &str, primary: &[&str]) -> Value {
    with(
        titled(component),
        json!({ "x-rivulet-role": role, "x-rivulet-primary": primary }),
    )
}
/// A node's host and optional port share one authority field.
fn node(mut component: Value, primary: &[&str]) -> Value {
    component["properties"]["server"]["description"] =
        json!("服务器地址，格式为 `主机:端口` 或 `[IPv6]:端口`。有默认端口的协议可以省略端口");
    with(
        role(component, "node", primary),
        json!({ "x-rivulet-server": "server" }),
    )
}

fn listen_fields() -> Vec<(&'static str, Value)> {
    vec![
        (
            "listen",
            string("监听的 IP 地址。`127.0.0.1` 只允许本机使用，`0.0.0.0` 允许局域网中的设备使用"),
        ),
        (
            "listen_port",
            port("监听的端口。`0` 表示由系统分配，实际端口用 `rivulet status` 查看"),
        ),
    ]
}
fn proxy_inbound(name: &str, title: &str, description: &str) -> Value {
    let mut props = listen_fields();
    props.push((
        "users",
        list(
            object(
                "一个用户",
                vec![
                    (
                        "username",
                        with(
                            string("用户名，1 到 255 字节。用于 HTTP 时不能包含 `:`"),
                            json!({"minLength": 1}),
                        ),
                    ),
                    (
                        "password",
                        secret(with(string("密码，1 到 255 字节"), json!({"minLength": 1}))),
                    ),
                ],
                &["username", "password"],
            ),
            "允许使用的账号。填写后客户端必须认证，规则可以用 `auth_user` 匹配用户名",
        ),
    ));
    props.push((
        "handshake_timeout",
        duration("客户端完成认证并发出请求的期限，必须大于零", Some("10s")),
    ));
    component(name, title, description, props, &["listen", "listen_port"])
}

fn inbound() -> Value {
    let tun = component(
        "tun",
        "TUN",
        "虚拟网卡，接管整台设备的流量。电脑上需要管理员权限，同时只能有一个",
        vec![
            (
                "address",
                with(
                    list(
                        string("地址和前缀长度，例如 `172.19.0.1/30`"),
                        "虚拟网卡的地址和前缀长度，省略时自动选择空闲的 IPv4 和 IPv6 地址段。启用 `system_dns` 时，地址段中还需要有一个可用的地址，例如使用 `/30`",
                    ),
                    json!({"minItems": 1}),
                ),
            ),
            (
                "interface_name",
                string(
                    "虚拟网卡的名字，省略时由系统分配。macOS 上只能是 `utun` 加数字，Linux 上可以用 `%d` 表示自动编号",
                ),
            ),
            (
                "mtu",
                json!({"type": "integer", "minimum": 0, "maximum": 65535, "default": 9000,
                       "description": "虚拟网卡的 MTU。iOS 上超过系统允许的值时自动降低"}),
            ),
            (
                "auto_route",
                boolean(
                    "自动添加路由，将流量导入虚拟网卡，不替换系统的默认路由。只处理网卡拥有地址的地址族。自行管理路由时关闭",
                    true,
                ),
            ),
            (
                "route_address",
                list(
                    string("地址段，例如 `10.0.0.0/8`"),
                    "导入虚拟网卡的地址段，默认为全部。网卡没有对应地址族的地址时报错",
                ),
            ),
            (
                "route_exclude_address",
                list(
                    string("地址段"),
                    "不导入虚拟网卡的地址段，从 `route_address` 中排除",
                ),
            ),
            (
                "dns_hijack",
                boolean(
                    "由 Rivulet 回答进入虚拟网卡的 DNS 查询，包括发往任意地址 53 端口的 UDP 和 TCP",
                    true,
                ),
            ),
            (
                "system_dns",
                json!({"type": "boolean",
                       "description": "将系统 DNS 设为虚拟网卡中的地址，默认与 `auto_route` 相同。需要启用 `dns_hijack`"}),
            ),
            (
                "strict_route",
                boolean(
                    "阻止流量绕过虚拟网卡：未导入的地址族无法访问，不经过网卡的 DNS 查询被拒绝。需要启用 `auto_route`",
                    false,
                ),
            ),
            (
                "block_when_down",
                boolean(
                    "内核意外停止或无法启动时，拒绝原本进入虚拟网卡的流量，局域网不受影响。需要启用 `auto_route`，只对 Linux 和 macOS 的系统服务有效",
                    false,
                ),
            ),
            (
                "include_package",
                list(
                    string("Android 应用的包名"),
                    "只接管这些应用的流量。只对 Android 有效，不能与 `exclude_package` 同时使用",
                ),
            ),
            (
                "exclude_package",
                list(
                    string("Android 应用的包名"),
                    "不接管这些应用的流量。只对 Android 有效",
                ),
            ),
        ],
        &[],
    );
    let inbounds = [
        proxy_inbound("socks", "SOCKS5", "SOCKS5 代理，支持 TCP 和 UDP"),
        proxy_inbound(
            "http",
            "HTTP",
            "HTTP 代理，支持 `CONNECT` 和普通的 HTTP 转发",
        ),
        proxy_inbound(
            "mixed",
            "混合（SOCKS5 和 HTTP）",
            "在同一个端口同时提供 SOCKS5 和 HTTP 代理",
        ),
        component(
            "dns",
            "DNS",
            "在同一个端口接受 UDP 和 TCP 的 DNS 查询",
            listen_fields(),
            &["listen", "listen_port"],
        ),
        tun,
    ];
    json!({
        "description": "供应用和其他设备连接的监听端口",
        "oneOf": inbounds.map(|v| titled_with(v, INBOUND_TITLES)),
    })
}

fn ca_fields(file_note: &str) -> Vec<(&'static str, Value)> {
    vec![
        (
            "certificate",
            json!({
                "description": "额外信任的 CA 证书，内容为 PEM，可以是一个字符串或按行拆分的数组。用于自签证书或自建 CA",
                "anyOf": [{"type": "string"}, {"type": "array", "items": {"type": "string"}}],
            }),
        ),
        (
            "certificate_path",
            string(&format!(
                "额外信任的 CA 证书文件，格式为 PEM。相对路径以配置文件所在目录为基准{file_note}"
            )),
        ),
    ]
}

/// The `tls` field of outbounds over TLS (`rivulet_transport::settings::tls`).
/// For a protocol that always uses TLS, `enabled` can only be `true`: a
/// field with one valid value, which forms leave out. Naive verifies the
/// certificate like the Chrome it is, so only it has no `insecure`.
fn outbound_tls(reality: bool, insecure: bool, always: bool) -> Value {
    let enabled = if always {
        json!({"type": "boolean", "const": true, "description": "该协议始终使用 TLS，可以省略，填写时只能是 `true`"})
    } else {
        json!({"type": "boolean", "default": false, "description": "是否启用 TLS"})
    };
    let mut props = vec![
        ("enabled", enabled),
        (
            "server_name",
            string("TLS 的服务器名，用于 SNI 和校验证书，默认取 `server` 的主机名"),
        ),
    ];
    props.extend(ca_fields("。文件改动后自动重新加载"));
    if insecure {
        props.push((
            "insecure",
            boolean("不校验服务器证书。启用后无法识别冒充的服务器", false),
        ));
    }
    if reality {
        props.push((
            "reality",
            described_ref(
                "reality",
                "REALITY 设置。需要同时启用 TLS，并填写 `server_name`",
            ),
        ));
    }
    with(
        titled(object(
            if insecure {
                "TLS 设置，固定使用 Chrome 的 TLS 指纹，默认校验证书"
            } else {
                "TLS 设置，固定使用 Chrome 的 TLS 指纹，始终校验证书"
            },
            props,
            &[],
        )),
        json!({ "x-rivulet-primary": ["enabled", "server_name"] }),
    )
}

fn reality() -> Value {
    with(
        titled(object(
            "REALITY 客户端设置，启用时必须填写 `public_key`",
            vec![
                ("enabled", boolean("是否启用 REALITY", false)),
                (
                    "public_key",
                    with(
                        string("服务端的 X25519 公钥，使用不带填充的 base64url 编码"),
                        json!({
                            "pattern": "^[A-Za-z0-9_-]{43}$"
                        }),
                    ),
                ),
                (
                    "short_id",
                    with(
                        string("服务端允许的短 ID，最多 16 个十六进制字符，长度必须为偶数"),
                        json!({
                            "pattern": "^(?:[0-9A-Fa-f]{2}){0,8}$",
                            "default": ""
                        }),
                    ),
                ),
                (
                    "mldsa65_verify",
                    with(
                        string("ML-DSA-65 验证公钥，使用不带填充的 base64url 编码"),
                        json!({
                            "pattern": "^(?:[A-Za-z0-9_-]{2603})?$"
                        }),
                    ),
                ),
            ],
            &[],
        )),
        json!({
            "if": { "required": ["enabled"], "properties": {"enabled": {"const": true}} },
            "then": { "required": ["public_key"] }
        }),
    )
}

fn headers() -> Value {
    json!({
        "type": "object",
        "description": "额外的请求头，值是字符串或字符串数组，与默认请求头同名时替换默认值。`ws` 和 `httpupgrade` 忽略 `Connection`、`Upgrade`、`Sec-WebSocket-Key`、`Sec-WebSocket-Version` 和 `Sec-WebSocket-Extensions`，`xhttp` 和 `http` 的主机名应填写在 `host` 中",
        "additionalProperties": secret(json!({
            "anyOf": [{"type": "string"}, {"type": "array", "items": {"type": "string"}, "minItems": 1}],
        })),
    })
}

/// The available outbound transports (`rivulet_transport::settings::transport`).
fn transport() -> Value {
    let kind = |name: &str| json!({ "const": name, "description": format!("类型：`{name}`") });
    let path = || string("请求路径，默认为 `/`。不以 `/` 开头时自动补上");
    json!({
        "description": "传输方式，决定代理协议的数据如何传送，需要与服务端一致",
        "oneOf": [
            object("WebSocket", vec![
                ("type", kind("ws")),
                ("path", path()),
                ("headers", headers()),
                ("max_early_data", json!({"type": "integer", "minimum": 0, "maximum": 4294967295u64, "default": 0,
                    "description": "随握手请求发送的数据上限（early data），单位为字节。`0` 表示不使用"})),
                ("early_data_header_name", string("携带 early data 的请求头，省略时附加在路径之后。连接 Xray 服务端时填写 `Sec-WebSocket-Protocol`")),
            ], &["type"]),
            object("HTTP Upgrade，握手后直接传送数据", vec![
                ("type", kind("httpupgrade")),
                ("host", string("请求的主机名，默认依次取 `headers` 中的 `Host`、TLS 的 `server_name` 和 `server`")),
                ("path", path()),
                ("headers", headers()),
                ("websocket_key", boolean("在请求中加入 `Sec-WebSocket-Key` 和 `Sec-WebSocket-Version`。Xray 服务端支持，sing-box 服务端会拒绝", false)),
            ], &["type"]),
            object("XHTTP，使用 HTTP/2", vec![
                ("type", kind("xhttp")),
                ("host", string("请求的主机名，默认使用 TLS 服务器名或节点地址")),
                ("path",path()),
                ("mode",json!({"enum":["auto","stream-one","stream-up","packet-up"],"default":"auto","description":"传送方式：自动选择、单个双向流、上下行分开，或分包上传"})),
                ("headers",headers()),
                ("no_grpc_header",boolean("流式上传时不发送 gRPC 的内容类型",false)),
            ],&["type"]),
            object("gRPC", vec![
                ("type",kind("grpc")),
                ("service_name",string("服务名称，需要与服务端一致。以 `/` 开头时作为完整的请求路径")),
                ("multi_mode",boolean("使用 Xray 的多路模式（TunMulti），只有 Xray 服务端支持",false)),
                ("user_agent",string("请求的 User-Agent，默认与 Chrome 一致")),
                ("idle_timeout",duration("空闲超过该时长后发送 PING，省略时不发送",None)),
                ("ping_timeout",duration("等待 PING 响应的期限",Some("15s"))),
                ("permit_without_stream",boolean("没有连接使用时也发送 PING",false)),
            ],&["type"]),
            object("HTTP/2，需要启用 TLS", vec![
                ("type",kind("http")),
                ("host",one_or_many(string("主机名"),"请求的主机名，每次随机选择一个，默认使用节点地址")),
                ("path",path()),
                ("method",with(string("请求方法"),json!({"default":"PUT"}))),
                ("headers",headers()),
                ("idle_timeout",duration("空闲超过该时长后发送 PING，省略时不发送",None)),
                ("ping_timeout",duration("等待 PING 响应的期限",Some("15s"))),
            ],&["type"]),
        ],
    })
}

/// The `multiplex` field (`rivulet_transport::settings::multiplex`).
fn multiplex() -> Value {
    let count =
        |description: &str| json!({"type": "integer", "minimum": 0, "description": description});
    let v = titled(object(
        "多路复用，使多条连接共用到节点的会话，需要服务端是 sing-box 并启用多路复用",
        vec![
            ("enabled", boolean("是否启用", false)),
            (
                "protocol",
                json!({"enum": ["h2mux", "smux", "yamux"], "default": "h2mux", "description": "多路复用协议，必须与服务端一致"}),
            ),
            (
                "max_connections",
                count("会话数量的上限，`0` 表示不限制。填写后 `max_streams` 不起作用"),
            ),
            (
                "min_streams",
                count(
                    "每个会话至少承载的连接数，全部会话达到后才新建会话。只填写 `max_connections` 时，在达到上限前每条连接都新建会话。两个上限都省略时为 8",
                ),
            ),
            (
                "max_streams",
                count(
                    "每个会话承载的连接数上限，达到后新建会话。填写 `max_connections` 时不起作用，填写后 `min_streams` 不起作用",
                ),
            ),
            (
                "padding",
                boolean("在会话开头加入随机填充，必须与服务端一致", false),
            ),
        ],
        &[],
    ));
    with(v, json!({ "x-rivulet-primary": ["enabled", "protocol"] }))
}

/// The `udp_over_tcp` field (`rivulet_transport::settings::udp_over_tcp`).
fn udp_over_tcp() -> Value {
    json!({
        "description": "通过节点的 TCP 连接传送 UDP，只有 sing-box 服务端支持。填写 `true` 等同于 `{\"enabled\": true}`",
        "anyOf": [
            boolean("是否启用", false),
            titled(object("UDP over TCP 设置", vec![
                ("enabled", boolean("是否启用", false)),
                ("version", choices(json!([2, 1]), &["第 2 版", "第 1 版"], json!({"default": 2, "description": "协议版本"}))),
            ], &[])),
        ],
    })
}

fn group_sources(mut group: Value) -> Value {
    let fields = group["properties"]
        .as_object_mut()
        .expect("group properties");
    fields.get_mut("name").expect("group name")["description"] =
        json!("组的名字，供规则、最终去向、其他组和命令行引用");
    group["properties"]["members"]["minItems"] = json!(1);
    if group["properties"]["type"]["const"] == "selector" {
        group["properties"]["type"]["default"] = json!("selector");
        group["required"] = json!(["name", "members"]);
    } else {
        group["required"] = json!(["type", "name", "members"]);
    }
    group
}

fn automatic_group(protocol: &str, title: &str, description: &str) -> Value {
    let mut fields = vec![
        ("members", members()),
        (
            "interval",
            with(
                duration(
                    "使用期间的测速间隔，最短 30 秒，实际间隔随机浮动 10%",
                    Some("3m"),
                ),
                json!({"title": "探测间隔"}),
            ),
        ),
        (
            "idle_timeout",
            with(
                duration("没有连接使用超过该时长后，停止定期测速", Some("30m")),
                json!({"title": "空闲超时"}),
            ),
        ),
        (
            "connection_policy",
            choices(
                json!(["disconnect", "preserve", "drain"]),
                &["断开", "保留", "自然结束"],
                json!({
                    "default": "preserve",
                    "description": "更换成员时如何处理已有连接：立即断开、保留，或等待其自然结束",
                }),
            ),
        ),
    ];
    let mut primary = vec!["members", "interval", "idle_timeout", "connection_policy"];
    if protocol == "urltest" {
        fields.push((
            "tolerance",
            with(
                duration(
                    "更换成员所需的延迟差，新成员的延迟低于当前成员超过该值时才更换",
                    Some("50ms"),
                ),
                json!({"title":"切换阈值"}),
            ),
        ));
        primary.push("tolerance");
    }
    role(
        group_sources(component(protocol, title, description, fields, &[])),
        "group",
        &primary,
    )
}

fn http_version(h3: bool) -> Value {
    json!({"enum":["h2","h3"], "default":if h3 { "h3" } else { "h2" },
        "description":"HTTP 版本，`h2` 为 HTTP/2，`h3` 为 HTTP/3。HTTP/3 不支持 `detour`"})
}

fn http_tunnel(name: &str, title: &str, description: &str) -> Value {
    let ip = name == "masque";
    let mut fields = vec![
        ("server", string("节点地址")),
        (
            "username",
            with(string("用户名，不能包含 `:`"), json!({"minLength":1})),
        ),
        (
            "password",
            secret(with(string("密码"), json!({"minLength":1}))),
        ),
        ("http_version", http_version(ip)),
        ("tls", described_ref("always_tls", "TLS 设置，始终启用")),
        detour("连接节点时使用的上一跳，只能用于 HTTP/2"),
    ];
    if ip {
        fields.extend([
            ("host", string("请求的主机名，默认使用 TLS 服务器名或节点地址")),
            ("path", with(string("请求路径，需要与服务端一致"),json!({"default":"/.well-known/masque/ip/*/*/","minLength":1}))),
            ("mtu",json!({"type":"integer","minimum":1280,"maximum":65535,"default":1280,"description":"隧道中 IP 数据包的大小上限，单位为字节"})),
        ]);
    }
    let mut node = node(
        component(
            name,
            title,
            description,
            fields,
            &["server", "username", "password"],
        ),
        &["server", "username", "password"],
    );
    node["if"] = json!({"required":["detour"]});
    node["then"] = json!({"properties":{"http_version":{"const":"h2"}}});
    if ip {
        node["then"]["required"] = json!(["http_version"]);
    }
    node
}

fn tsubasa() -> Value {
    // A profile has one server field. The factory receives the host and port separately.
    let host = r"(?:[^:/@?#\[\]\s]+|\[[0-9a-fA-F:.]+\])";
    let port = r"0*(?:[1-9][0-9]{0,3}|[1-5][0-9]{4}|6[0-4][0-9]{3}|65[0-4][0-9]{2}|655[0-2][0-9]|6553[0-5])";
    let octet = r"(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])";
    let v4 = format!(r"{octet}\.{octet}\.{octet}\.{octet}/(?:3[0-2]|[12]?[0-9])");
    // An IPv6 literal has eight groups, or at most seven around a single "::".
    let group = "[0-9a-fA-F]{1,4}";
    let mut forms = vec![
        format!("(?:{group}:){{7}}{group}"),
        format!(":(?::{group}){{1,7}}"),
        format!("(?:{group}:){{1,7}}:"),
    ];
    for left in 1..=6 {
        let right = 7 - left;
        forms.push(format!("(?:{group}:){{{left}}}(?::{group}){{1,{right}}}"));
    }
    let v6 = format!("(?:{})/(?:12[0-8]|1[01][0-9]|[1-9]?[0-9])", forms.join("|"));
    let label = r"[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?";
    let mut node = node(
        component(
            "tsubasa",
            "Tsubasa",
            "Tsubasa v2 的 IP 隧道，转发 IPv4 和 IPv6 的 TCP 和 UDP",
            vec![
                (
                    "server",
                    with(
                        string("节点地址"),
                        json!({"pattern": format!("^{host}:{port}$")}),
                    ),
                ),
                (
                    "password",
                    secret(with(
                        string("最终服务端的密码，不能为空"),
                        json!({"minLength": 1}),
                    )),
                ),
                (
                    "address",
                    json!({
                        "type": "string", "title": "隧道地址", "default": "10.9.0.2/24",
                        "pattern": format!("^{v4}(?:,{v6})?$"),
                        "description": "本机的隧道地址和前缀长度。先填 IPv4，双栈时用逗号追加 IPv6，例如 `10.9.0.2/24,fd09::2/64`。填写网络地址时，在对应子网内随机选择可用地址",
                    }),
                ),
                (
                    "pq",
                    boolean(
                        "要求服务端支持后量子密钥交换。不支持时连接失败。只有显式设为 `false` 才关闭",
                        true,
                    ),
                ),
                (
                    "streams",
                    choices(
                        json!([true, false]),
                        &["强制使用可靠流", "只用 IP 包"],
                        json!({
                            "type": "boolean",
                            "description": "省略时，服务端支持可靠流就用它转发 TCP，否则用 IP 包。`true` 要求服务端支持可靠流，`false` 只用 IP 包。UDP 始终使用 IP 包",
                        }),
                    ),
                ),
                (
                    "transport",
                    choices(
                        json!(["udp", "faketcp"]),
                        &["UDP", "模拟 TCP"],
                        json!({
                            "type": "string", "default": "udp", "description": "连接服务器或入口中继的方式。`faketcp` 必须配合 `look: tls` 使用",
                        }),
                    ),
                ),
                (
                    "look",
                    choices(
                        json!(["quic", "tls"]),
                        &["QUIC", "TLS"],
                        json!({
                            "type": "string", "description": "握手外观。省略时不启用。`quic` 只用于 UDP，`tls` 只用于模拟 TCP。启用时需要 `pq`，不能同时开启 `obfs`，且 `paths` 必须为 1",
                        }),
                    ),
                ),
                (
                    "sni",
                    json!({
                        "type": "string", "maxLength": 253, "pattern": format!(r"^{label}(?:\.{label})*$"),
                        "not": {"pattern": r"^[0-9]+(?:\.[0-9]+){3}$"},
                        "description": "握手使用的单个 DNS 名称，只能在指定 `look` 时填写，省略时使用 `www.example.com`",
                    }),
                ),
                (
                    "relay_password",
                    secret(with(
                        string(
                            "入口中继的密码，不能为空。填写时 `server` 指向入口中继，`paths` 必须为 1",
                        ),
                        json!({"minLength": 1}),
                    )),
                ),
                (
                    "obfs",
                    boolean(
                        "启用 Tsubasa v2 的 UDP 混淆，对应分享链接中的 `obfs=tls`",
                        false,
                    ),
                ),
                (
                    "fec",
                    boolean(
                        "为 IP 包添加纠错帧。Rivulet 根据服务端报告的收包情况调整数量，丢包少时少发，丢包多时多发。没有报告时，每 8 个数据帧配 2 个纠错帧",
                        true,
                    ),
                ),
                (
                    "also",
                    json!({
                        "type": "array", "minItems": 1, "maxItems": 15, "uniqueItems": true,
                        "items": {"type":"string", "pattern": format!(r"^(?:(?:{label}(?:\.{label})*\.?|\[[0-9a-fA-F:.]+\])(?::{port})?|[0-9a-fA-F.]*:[0-9a-fA-F:.]*:[0-9a-fA-F:.]*)$")},
                        "description": "同一服务器的其他入口，每个地址增加一条路径，和 `paths` 合计最多 16 条。只用于未设置 `look` 和 `relay_password` 的 UDP 连接",
                    }),
                ),
                (
                    "paths",
                    json!({
                        "type": "integer", "minimum": 1, "maximum": 16, "default": 1,
                        "description": "连接 `server` 的路径数，取值为 1 到 16。多路径使用多个 UDP 套接字",
                    }),
                ),
            ],
            &["server", "password"],
        ),
        &["server", "password", "address"],
    );
    // Absence means UDP, PQ on, obfs off and one path. TLS look needs an explicit carrier.
    node["if"] = json!({"required":["look"]});
    node["then"] = json!({
        "not":{"required":["also"]},
        "properties":{"pq":{"const":true}, "obfs":{"const":false}, "paths":{"const":1}},
        "if":{"properties":{"look":{"const":"tls"}}},
        "then":{"required":["transport"],"properties":{"transport":{"const":"faketcp"}}},
        "else":{"properties":{"transport":{"const":"udp"}}}
    });
    node["else"] = json!({
        "not":{"required":["sni"]},
        "properties":{"transport":{"const":"udp"}},
        "if":{"required":["relay_password"]},
        "then":{"properties":{"paths":{"const":1}}, "not":{"required":["also"]}}
    });
    node
}

fn outbounds() -> (Value, Value) {
    let branches = vec![
        role(
            component("direct", "直连", "不经过代理，直接连接目标", vec![], &[]),
            "direct",
            &[],
        ),
        role(
            component("block", "拦截", "拦截所有连接", vec![], &[]),
            "block",
            &[],
        ),
        role(
            group_sources(component(
                "selector",
                "选择组",
                "由使用者选择成员的组。用 `rivulet groups select <组> <成员>` 切换，选择保存在本机，不写入配置文件",
                vec![
                    ("members", members()),
                    (
                        "default",
                        outbound_ref(tag("首次使用时选择的成员，省略时为第一个成员")),
                    ),
                    (
                        "connection_policy",
                        choices(
                            json!(["disconnect", "preserve", "drain"]),
                            &["断开", "保留", "自然结束"],
                            json!({
                                "default": "disconnect",
                                "description": "更换成员时如何处理已有连接：立即断开、保留，或等待其自然结束",
                            }),
                        ),
                    ),
                ],
                &[],
            )),
            "group",
            &["members", "default", "connection_policy"],
        ),
        automatic_group("urltest", "延迟优选组", "自动选择统一延迟最低的可用成员"),
        automatic_group("fallback", "故障转移组", "按顺序选择第一个可用的成员"),
        node(
            component(
                "naive",
                "Naive",
                "Naive 代理，支持 HTTP/2 和 HTTP/3。转发 UDP 需要启用 `udp_over_tcp`",
                vec![
                    ("server", string("节点地址，域名或 IP")),
                    ("username", string("用户名，不能包含 `:`")),
                    ("password", secret(string("密码，需要同时填写 `username`"))),
                    ("tls", described_ref("verified_tls", "TLS 设置，始终启用")),
                    ("http_version", http_version(false)),
                    (
                        "udp_over_tcp",
                        described_ref(
                            "udp_over_tcp",
                            "通过 TCP 隧道传送 UDP。只有 sing-box 服务端支持，官方服务端不支持",
                        ),
                    ),
                    detour("连接节点时使用的上一跳"),
                ],
                &["server"],
            ),
            &["server", "username", "password"],
        ),
        http_tunnel(
            "masque",
            "MASQUE",
            "MASQUE（CONNECT-IP）代理，使用用户名和密码认证，支持 TCP、UDP 和 ping",
        ),
        http_tunnel(
            "trusttunnel",
            "TrustTunnel",
            "TrustTunnel 代理，使用 HTTP/2 或 HTTP/3，支持 TCP、UDP 和 ping",
        ),
        node(
            component(
                "vless",
                "VLESS",
                "VLESS 代理，支持 TCP 和 UDP，可以使用 REALITY、Vision、VLESS Encryption 和多种传输方式",
                vec![
                    ("server", string("节点地址，域名或 IP")),
                    (
                        "uuid",
                        secret(with(string("用户 UUID"), json!({"minLength": 1}))),
                    ),
                    (
                        "encryption",
                        with(
                            string(
                                "服务端提供的 VLESS Encryption 客户端参数，`none` 表示不使用。不能与 Vision 同时使用",
                            ),
                            json!({"default":"none","minLength":1}),
                        ),
                    ),
                    (
                        "flow",
                        choices(
                            json!(["", "xtls-rprx-vision", "xtls-rprx-vision-udp443"]),
                            &["关闭", "Vision", "Vision（允许 UDP 443）"],
                            json!({
                                "default": "", "description": "流控方式。Vision 需要使用 TLS 1.3 或 REALITY，不能与 `transport`、`multiplex` 同时使用，`packet_encoding` 只能是 `xudp`",
                            }),
                        ),
                    ),
                    (
                        "tls",
                        described_ref("vless_tls", "TLS 和 REALITY 设置，省略时不使用 TLS"),
                    ),
                    (
                        "transport",
                        described_ref("transport", "传输方式，省略时使用 TCP"),
                    ),
                    (
                        "multiplex",
                        described_ref(
                            "multiplex",
                            "多路复用，同时用于 TCP 和 UDP，需要 sing-box 服务端",
                        ),
                    ),
                    (
                        "packet_encoding",
                        choices(
                            json!(["xudp", ""]),
                            &["XUDP", "长度前缀"],
                            json!({
                                "default": "xudp", "description": "UDP 的编码方式。`xudp` 可以访问多个目标，空字符串表示每个会话只能访问一个目标。启用 `multiplex` 后不起作用",
                            }),
                        ),
                    ),
                    detour("连接节点时使用的上一跳"),
                ],
                &["server", "uuid"],
            ),
            &["server", "uuid", "tls"],
        ),
        node(
            component(
                "trojan",
                "Trojan",
                "Trojan 代理，始终使用 TLS，支持 TCP 和 UDP",
                vec![
                    ("server", string("节点地址")),
                    (
                        "password",
                        secret(with(string("密码"), json!({"minLength":1}))),
                    ),
                    ("tls", described_ref("always_tls", "TLS 设置，始终启用")),
                    (
                        "transport",
                        described_ref("transport", "传输方式，省略时使用 TCP"),
                    ),
                    (
                        "multiplex",
                        described_ref(
                            "multiplex",
                            "多路复用，同时用于 TCP 和 UDP，需要 sing-box 服务端",
                        ),
                    ),
                    detour("连接节点时使用的上一跳"),
                ],
                &["server", "password"],
            ),
            &["server", "password", "tls"],
        ),
        node(
            component(
                "vmess",
                "VMess",
                "VMess 代理，使用 AEAD 认证，支持 TCP 和 UDP",
                vec![
                    ("server", string("节点地址")),
                    (
                        "uuid",
                        secret(with(string("用户 UUID"), json!({"minLength":1}))),
                    ),
                    (
                        "security",
                        json!({"enum":["auto","aes-128-gcm","chacha20-poly1305","none","zero"],"default":"auto","description":"数据的加密方式。`none` 和 `zero` 不加密，只应在启用 TLS 时使用"}),
                    ),
                    (
                        "global_padding",
                        boolean(
                            "加入随机填充。`security` 为 `none` 或 `zero` 时不能启用",
                            false,
                        ),
                    ),
                    (
                        "packet_encoding",
                        json!({"enum":["","xudp"],"default":"","description":"UDP 的编码方式。`xudp` 可以访问多个目标，空字符串表示每个会话只能访问一个目标"}),
                    ),
                    (
                        "tls",
                        described_ref("outbound_tls", "TLS 设置，省略时不使用 TLS"),
                    ),
                    (
                        "transport",
                        described_ref("transport", "传输方式，省略时使用 TCP"),
                    ),
                    (
                        "multiplex",
                        described_ref(
                            "multiplex",
                            "多路复用，同时用于 TCP 和 UDP，需要 sing-box 服务端",
                        ),
                    ),
                    detour("连接节点时使用的上一跳"),
                ],
                &["server", "uuid"],
            ),
            &["server", "uuid", "security", "tls"],
        ),
        node(
            component(
                "tuic",
                "TUIC",
                "TUIC v5 代理，使用 QUIC，支持 TCP 和 UDP",
                vec![
                    ("server", string("节点地址")),
                    (
                        "uuid",
                        secret(with(string("用户 UUID"), json!({"minLength":1}))),
                    ),
                    ("password", secret(string("密码"))),
                    (
                        "congestion_control",
                        json!({"enum":["cubic","new_reno","bbr"],"default":"cubic","description":"QUIC 的拥塞控制算法"}),
                    ),
                    (
                        "udp_relay_mode",
                        json!({"enum":["native","quic"],"default":"native","description":"UDP 的传送方式。`native` 使用 QUIC 数据报，丢失的数据不重传；`quic` 可靠传送每个数据报，开销较高"}),
                    ),
                    ("heartbeat", duration("发送心跳的间隔", Some("10s"))),
                    (
                        "tls",
                        described_ref("always_tls", "QUIC 的 TLS 设置，始终启用"),
                    ),
                ],
                &["server", "uuid", "password"],
            ),
            &["server", "uuid", "password", "tls"],
        ),
        node(
            component(
                "hysteria2",
                "Hysteria2",
                "Hysteria2 代理，使用 QUIC，支持 TCP 和 UDP",
                vec![
                    ("server", string("节点地址，域名或 IP")),
                    (
                        "server_ports",
                        list(
                            with(
                                string("端口或端口范围，例如 `443` 或 `2000:3000`"),
                                json!({"pattern": "^[0-9]{1,5}(:[0-9]{1,5})?$"}),
                            ),
                            "端口跳跃使用的端口，填写后不使用 `server` 中的端口",
                        ),
                    ),
                    ("hop_interval", duration("端口跳跃的切换间隔", Some("30s"))),
                    (
                        "password",
                        secret(with(
                            string("密码。服务端使用 userpass 认证时填写 `用户名:密码`"),
                            json!({"minLength": 1}),
                        )),
                    ),
                    (
                        "congestion",
                        json!({"enum": ["bbr", "reno"], "default": "bbr", "description": "上传的拥塞控制算法。填写 `up_mbps` 后，只在服务端要求自动调速时使用"}),
                    ),
                    (
                        "up_mbps",
                        json!({"type": "integer", "minimum": 0, "maximum": u32::MAX, "description": "上传速率上限，单位为 Mbps。省略或为 `0` 时，由 `congestion` 控制速率"}),
                    ),
                    (
                        "down_mbps",
                        json!({"type": "integer", "minimum": 0, "maximum": u32::MAX, "description": "向服务端声明的下载速率，单位为 Mbps。省略或为 `0` 表示未知"}),
                    ),
                    (
                        "obfs",
                        titled(object(
                            "UDP 混淆，支持 Salamander",
                            vec![
                                (
                                    "type",
                                    json!({"enum": ["salamander"], "default": "salamander", "description": "混淆类型"}),
                                ),
                                (
                                    "password",
                                    secret(with(
                                        string("混淆密码，需要与服务端一致"),
                                        json!({"minLength": 1}),
                                    )),
                                ),
                            ],
                            &["type", "password"],
                        )),
                    ),
                    (
                        "tls",
                        described_ref("always_tls", "QUIC 的 TLS 设置，始终启用"),
                    ),
                ],
                &["server", "password"],
            ),
            &["server", "password", "tls"],
        ),
        tsubasa(),
        node(
            component(
                "shadowsocks",
                "Shadowsocks",
                "Shadowsocks 代理，支持 2022 版和 AEAD 加密方式，支持 TCP 和 UDP，内置 simple-obfs 和 v2ray-plugin",
                vec![
                    ("server", string("节点地址，域名或 IP")),
                    (
                        "method",
                        json!({
                            "enum": [
                                "2022-blake3-aes-128-gcm", "2022-blake3-aes-256-gcm", "2022-blake3-chacha20-poly1305",
                                "aes-128-gcm", "aes-256-gcm", "chacha20-ietf-poly1305",
                            ],
                            "description": "加密方式。不支持旧式的流加密",
                        }),
                    ),
                    (
                        "password",
                        secret(with(
                            string(
                                "密码。2022 版填写 base64 编码的密钥，`2022-blake3-aes-128-gcm` 为 16 字节，另外两种为 32 字节。多用户节点填写 `服务端密钥:用户密钥`，只有两种 AES 加密方式支持",
                            ),
                            json!({"minLength": 1}),
                        )),
                    ),
                    (
                        "multiplex",
                        described_ref(
                            "multiplex",
                            "多路复用，同时用于 TCP 和 UDP，需要 sing-box 服务端。不能与 `udp_over_tcp` 同时启用",
                        ),
                    ),
                    (
                        "plugin",
                        json!({
                            "enum": ["obfs-local", "simple-obfs", "v2ray-plugin"],
                            "description": "内置插件。`obfs-local` 和 `simple-obfs` 相同，`v2ray-plugin` 只支持 WebSocket 模式",
                        }),
                    ),
                    (
                        "plugin_opts",
                        string(
                            "插件参数，用分号分隔，特殊字符用 `\\` 转义。simple-obfs 必须填写 `obfs=http` 或 `obfs=tls`，可选 `obfs-host=域名` 和 `obfs-uri=/路径`。v2ray-plugin 可选 `tls`、`host=域名`、`path=/路径`、`mux=0`，以及启用 `tls` 后的 `cert=文件` 或 `certRaw=内容`",
                        ),
                    ),
                    (
                        "udp_over_tcp",
                        described_ref(
                            "udp_over_tcp",
                            "通过 TCP 连接传送 UDP，只有 sing-box 服务端支持。不能与 `multiplex` 同时启用",
                        ),
                    ),
                    detour("连接节点时使用的上一跳"),
                ],
                &["server", "method", "password"],
            ),
            &["server", "method", "password"],
        ),
        node(
            component(
                "anytls",
                "AnyTLS",
                "AnyTLS 代理，重复使用空闲的会话，支持 TCP 和 UDP",
                vec![
                    ("server", string("节点地址，域名或 IP")),
                    (
                        "password",
                        secret(with(string("密码"), json!({"minLength": 1}))),
                    ),
                    (
                        "idle_session_check_interval",
                        duration("检查空闲会话的间隔。不超过 5 秒时按 30 秒处理", Some("30s")),
                    ),
                    (
                        "idle_session_timeout",
                        duration(
                            "关闭空闲超过该时长的会话。不超过 5 秒时按 30 秒处理",
                            Some("30s"),
                        ),
                    ),
                    (
                        "min_idle_session",
                        json!({
                            "type": "integer", "minimum": 0, "default": 0,
                            "description": "至少保留的空闲会话数量，优先保留最新建立的会话",
                        }),
                    ),
                    (
                        "client_metadata",
                        string("向服务端报告的客户端名称和版本，默认为空"),
                    ),
                    ("tls", described_ref("always_tls", "TLS 设置，始终启用")),
                    detour("连接节点时使用的上一跳"),
                ],
                &["server", "password"],
            ),
            &["server", "password"],
        ),
        node(
            component(
                "snell",
                "Snell",
                "Snell 代理，支持 v4、v5 和 v6，支持 TCP 和 UDP。不支持 `obfs` 和 v5 的 QUIC 代理模式",
                vec![
                    ("server", string("节点地址，域名或 IP")),
                    (
                        "psk",
                        secret(with(
                            string(
                                "预共享密钥。v6 至少为 12 字节，超过 193 字节时官方服务端会出错",
                            ),
                            json!({"minLength": 1}),
                        )),
                    ),
                    (
                        "version",
                        choices(
                            json!([6, 5, 4]),
                            &["v6", "v5", "v4（同 v5）"],
                            json!({"description": "协议版本，必须与服务端一致。`4` 和 `5` 相同"}),
                        ),
                    ),
                    (
                        "mode",
                        choices(
                            json!(["default", "unshaped", "unsafe-raw"]),
                            &["流量整形", "不整形", "不加密（只用于调试）"],
                            json!({
                                "default": "default",
                                "description": "v6 的模式，必须与服务端一致，其他版本不能填写。`default` 进行流量整形，`unshaped` 不整形，`unsafe-raw` 不加密，只用于调试",
                            }),
                        ),
                    ),
                    ("reuse", boolean("是否重复使用空闲的连接", true)),
                    detour("连接节点时使用的上一跳"),
                ],
                &["server", "psk", "version"],
            ),
            &["server", "psk", "version"],
        ),
        node(
            component(
                "socks",
                "SOCKS5",
                "SOCKS5 代理，支持 TCP 和 UDP。不支持 SOCKS4 和 SOCKS4a",
                vec![
                    ("server", string("代理地址，域名或 IP")),
                    (
                        "username",
                        with(string("用户名，1 到 255 字节"), json!({"minLength": 1})),
                    ),
                    (
                        "password",
                        secret(string("密码，最多 255 字节，需要同时填写 `username`")),
                    ),
                    (
                        "udp_over_tcp",
                        described_ref(
                            "udp_over_tcp",
                            "通过 TCP 连接传送 UDP，不使用 `UDP ASSOCIATE`。只有 sing-box 服务端支持",
                        ),
                    ),
                    detour("连接代理时使用的上一跳"),
                ],
                &["server"],
            ),
            &["server", "username", "password"],
        ),
        // Over TLS, an HTTP proxy is an HTTPS proxy.
        with(
            node(
                component(
                    "http",
                    "HTTP",
                    "HTTP 代理，通过 `CONNECT` 转发 TCP，可以启用 TLS。不支持 UDP",
                    vec![
                        ("server", string("代理地址，域名或 IP")),
                        ("username", string("用户名，不能为空，不能包含 `:`")),
                        ("password", secret(string("密码，需要同时填写 `username`"))),
                        (
                            "tls",
                            described_ref(
                                "outbound_tls",
                                "TLS 设置，启用后使用 TLS 连接代理，即 HTTPS 代理",
                            ),
                        ),
                        detour("连接代理时使用的上一跳"),
                    ],
                    &["server"],
                ),
                &["server", "username", "password", "tls"],
            ),
            json!({ "x-rivulet-tls-title": "HTTPS" }),
        ),
    ];
    let (groups, nodes): (Vec<_>, Vec<_>) = branches
        .into_iter()
        .partition(|v| v["x-rivulet-role"] == "group");
    (json!({"oneOf": nodes}), json!({"oneOf": groups}))
}

fn endpoint() -> Value {
    let tls = object(
        "连接控制服务器和 DERP 中继时额外信任的 CA 证书，用于自建的服务器",
        ca_fields(""),
        &[],
    );
    json!({
        "description": "端点，使本机作为一台设备加入隧道网络",
        "oneOf": [role(component(
            "tailscale",
            "Tailscale",
            "作为一台设备加入 tailnet，可以访问其他设备、子网和出口节点，也可以发布子网或作为出口节点",
            vec![
                ("state_directory", with(string("保存登录密钥的目录，相对路径以配置文件所在目录为基准。省略时，第一个端点使用 `tailscale`，其余依次使用 `tailscale-2`、`tailscale-3`"), json!({"default": "tailscale"}))),
                ("auth_key", secret(string("预授权密钥，在首次登录或登录过期时使用。省略时用 `rivulet tailscale login` 取得登录链接"))),
                ("control_url", with(string("控制服务器的地址，使用 Headscale 时填写。格式为 `https://主机名`，可以附带端口，不能包含路径"), json!({"default": "https://controlplane.tailscale.com"}))),
                ("ephemeral", boolean("注册为临时设备，离线后由控制服务器删除", false)),
                ("hostname", string("在 tailnet 中显示的设备名，也用于生成 MagicDNS 名字，最多 63 字节。电脑默认使用主机名，iPhone 使用机型，Android 使用系统中的设备名称或机型")),
                ("accept_routes", boolean("是否接受其他设备发布的子网。关闭时只能访问 tailnet 地址", false)),
                ("wake_relay_probe", boolean("系统唤醒后，在首次通信时检查中继连接是否仍然有效。只在 `direct` 为 `false` 时起作用", true)),
                ("direct", boolean("是否尝试与其他设备直连。关闭时全部流量经 DERP 中继", true)),
                ("listen_port", with(port("直连使用的 UDP 端口，`0` 表示每次启动时随机选择"), json!({"default": 0}))),
                ("exit_node", string("使用的出口节点，填写该设备的 MagicDNS 名字、设备名或 tailnet 地址。交给端点的流量中，目标不在 tailnet 内的部分经它发出")),
                ("exit_node_allow_lan_access", boolean("使用出口节点时，局域网地址仍从本机直接连接", false)),
                ("advertise_routes", list(string("地址段，例如 `192.168.1.0/24`"), "向 tailnet 发布的子网，经管理员批准后生效。其他设备发往这些子网的连接按规则处理")),
                ("advertise_exit_node", boolean("是否作为出口节点供其他设备使用，经管理员批准后生效", false)),
                ("advertise_tags", list(with(string("标签，以 `tag:` 开头"), json!({"pattern": "^tag:"})), "申请使用的标签，用于访问控制，例如 `[\"tag:server\"]`")),
                ("udp_timeout", duration("经过端点的 UDP 会话没有数据超过该时长后结束", Some("5m"))),
                ("tls", tls),
                detour("连接控制服务器和 DERP 中继时使用的上一跳。设备之间的直连不经过它"),
                ("taildrop_directory", string("保存 Taildrop 收到的文件的目录，相对路径以配置文件所在目录为基准。省略时存入收件箱，在 App 中或用 `rivulet tailscale file get` 取出")),
            ],
            &[],
        ), "endpoint", &["control_url", "auth_key", "hostname", "exit_node", "accept_routes"]),
        role(component(
            "wireguard",
            "WireGuard",
            "作为 WireGuard 网络的一端，可以访问对端及其后方的网络，也接受对端发起的连接",
            vec![
                ("private_key", secret(string("本机的私钥，使用 base64 编码，可以用 `wg genkey` 生成"))),
                ("address", list(string("隧道地址，例如 `10.0.0.2/32`。省略前缀长度时表示单个地址"), "本机在隧道中的地址，可以填写多个")),
                ("mtu", with(json!({"type": "integer", "minimum": 1280, "maximum": 65000, "description": "隧道的 MTU"}), json!({"default": 1408}))),
                ("listen_port", with(port("使用的 UDP 端口，`0` 表示每次启动时随机选择。需要其他设备主动连接本机时，应填写固定端口"), json!({"default": 0, "title": "监听端口"}))),
                ("peers", list(titled(object(
                    "一个对端",
                    vec![
                        ("address", string("对端的地址，IP 或域名。省略时等待对端主动连接")),
                        ("port", port("对端的 UDP 端口，必须与 `address` 同时填写")),
                        ("public_key", string("对端的公钥，使用 base64 编码")),
                        ("pre_shared_key", secret(string("预共享密钥，使用 base64 编码，两端必须一致，可以用 `wg genpsk` 生成"))),
                        ("allowed_ips", list(string("地址段，例如 `0.0.0.0/0`"), "允许经过该对端的地址段。发往这些地址的数据交给该对端，也只接受它以这些地址发来的数据")),
                        ("persistent_keepalive_interval", duration("发送保活数据的间隔，必须是整秒，常用 `25s`。`0s` 表示关闭", Some("0s"))),
                        ("reserved", json!({
                            "description": "消息头中三个保留字节的值，用于 Cloudflare WARP。可以是三个 0 到 255 的整数，或对应的 base64 编码",
                            "oneOf": [
                                {"type": "array", "items": {"type": "integer", "minimum": 0, "maximum": 255}, "minItems": 3, "maxItems": 3},
                                {"type": "string"}
                            ]
                        })),
                    ],
                    &["public_key", "allowed_ips"],
                )), "对端列表，至少填写一个")),
                ("udp_timeout", duration("经过端点的 UDP 会话没有数据超过该时长后结束", Some("5m"))),
                detour("连接对端时使用的上一跳，必须支持 UDP。省略时直接连接"),
            ],
            &["private_key", "address", "peers"],
        ), "endpoint", &["private_key", "address", "peers"])],
    })
}

fn condition_fields(dns: bool) -> Vec<(&'static str, Value)> {
    let strings = |d: &str| one_or_many(json!({"type": "string"}), d);
    let ports = |d: &str| {
        one_or_many(
            json!({"type": "integer", "minimum": 0, "maximum": 65535}),
            d,
        )
    };
    let ranges = |d: &str| one_or_many(json!({"type": "string", "pattern": "^[0-9]*:[0-9]*$"}), d);
    let condition = if dns {
        "dns_condition"
    } else {
        "route_condition"
    };
    let mut fields = vec![
        ("domain", strings("与该域名完全相同")),
        (
            "domain_suffix",
            strings(
                "该域名及其子域名。`example.com` 匹配自身和 `a.example.com`，不匹配 `badexample.com`。写成 `.example.com` 时含义相同",
            ),
        ),
        ("domain_keyword", strings("域名中包含该文字")),
        (
            "domain_wildcard",
            strings("域名匹配该通配符。`*` 匹配任意数量的字符，包括点，`?` 匹配一个字符"),
        ),
        (
            "domain_regex",
            strings("域名匹配该正则表达式，只接受 Go 和 Rust 共同支持的写法"),
        ),
        (
            "ip_cidr",
            strings(
                "目标 IP 属于该地址段，也可以填写单个 IP。目标是域名时，结果取决于规则的 `resolve`",
            ),
        ),
        ("source_ip_cidr", strings("来源 IP 属于该地址段")),
        (
            "ip_is_private",
            json!({"type": "boolean", "description": "目标是否为私有地址"}),
        ),
        (
            "source_ip_is_private",
            json!({"type": "boolean", "description": "来源是否为私有地址"}),
        ),
        ("port", ports("目标端口")),
        ("source_port", ports("来源端口")),
        (
            "port_range",
            ranges(
                "目标端口的范围，包含两端，格式为 `\"起:止\"`。可以省略其中一端，例如 `\":1024\"` 或 `\"8000:\"`",
            ),
        ),
        (
            "source_port_range",
            ranges("来源端口的范围，写法与 `port_range` 相同"),
        ),
        (
            "network",
            one_or_many(json!({"enum": ["tcp", "udp", "icmp"]}), "传输协议"),
        ),
        (
            "ip_protocol",
            one_or_many(
                json!({"anyOf": [{"type": "string"}, {"type": "integer", "minimum": 0, "maximum": 255}]}),
                "IP 协议，填写名称或协议号，例如 `tcp`、`udp`、`icmp`、`icmpv6`、`gre`、`esp` 或 `sctp`。IPv6 的 ping 属于 `icmpv6`",
            ),
        ),
        ("inbound", strings("连接进入的监听或端点的名字")),
        ("auth_user", strings("客户端在监听端口认证时使用的用户名")),
        (
            "mode",
            strings("当前的模式，默认为 `rule`，用 `rivulet mode <模式>` 切换"),
        ),
        (
            "network_type",
            one_or_many(
                json!({"enum": ["wifi", "wired", "cellular", "other"]}),
                "设备当前所在网络的类型：Wi-Fi、有线、移动数据或其他",
            ),
        ),
        (
            "wifi_ssid",
            one_or_many(
                json!({"type": "string", "minLength": 1}),
                "设备当前所在 Wi-Fi 的名称，需要完全相同，区分大小写",
            ),
        ),
        ("rule_set", strings("规则集的名字，匹配其中的内容即成立")),
    ];
    if dns {
        fields.push(("preferred_by", strings("DNS 服务器或 Tailscale 端点的名字，查询的域名属于其负责的范围时成立，包括 MagicDNS 名字和拆分 DNS 的后缀")));
        fields.push(("query_type", one_or_many(
            json!({"anyOf": [{"type": "string"}, {"type": "integer", "minimum": 0, "maximum": 65535}]}),
            "查询的记录类型，填写名称或编号，例如 `A`、`AAAA` 或 `HTTPS`",
        )));
        fields.push(("origin", one_or_many(
            json!({"enum": ["hijack", "route", "outbound"]}),
            "查询的来源。`hijack` 是应用的查询，`route` 是路由规则需要的解析，`outbound` 是连接节点或直连目标时的解析",
        )));
    } else {
        fields.push((
            "protocol",
            with(
                list(
                    json!({"enum": ["tls", "http", "quic", "bittorrent", "dns", "stun"]}),
                    "从连接的第一段数据中识别的应用协议",
                ),
                json!({"minItems": 1}),
            ),
        ));
        for (key, description) in [
            (
                "process_name",
                "发起连接的程序的文件名，区分大小写，Windows 除外。只对电脑有效",
            ),
            (
                "process_path",
                "发起连接的程序的完整路径，区分大小写，Windows 除外。只对电脑有效",
            ),
            (
                "package_name",
                "发起连接的应用的标识，区分大小写。Android 上是包名，macOS 上是 Bundle ID，其他系统不支持",
            ),
        ] {
            fields.push((
                key,
                with(
                    list(json!({"type": "string"}), description),
                    json!({"minItems": 1}),
                ),
            ));
        }
        fields.push(("preferred_by", strings("端点的名字，目标属于其负责的范围时成立。Tailscale 端点负责其他设备的地址和 MagicDNS 名字，以及已接受的子网")));
    }
    fields.push((
        "any",
        with(
            list(reference(condition), "一组条件，任意一个成立即可"),
            json!({"minItems": 1}),
        ),
    ));
    fields.push((
        "all",
        with(
            list(reference(condition), "一组条件，需要全部成立"),
            json!({"minItems": 1}),
        ),
    ));
    fields.push(("not", described_ref(condition, "一个条件，不成立时匹配")));
    fields
}

fn rule(dns: bool) -> Value {
    let mut props = vec![
        (
            "name",
            string("规则的名字，显示在诊断和统计中。用名字修改规则时，名字不能重复"),
        ),
        ("disabled", boolean("停用该规则，但保留在配置中", false)),
        (
            "resolve",
            boolean(
                if dns {
                    "DNS 规则不解析正在查询的域名。无论是否启用，目标 IP 条件始终不成立"
                } else {
                    "目标是域名时，是否先解析再判断 IP 条件。启用时，任意一个地址匹配即成立。关闭时，IP 条件不成立"
                },
                false,
            ),
        ),
    ];
    props.extend(condition_fields(dns));
    if dns {
        props.push((
            "action",
            choices(
                json!(["route", "reject"]),
                &["交给服务器", "拦截"],
                json!({"default": "route",
            "description": "命中后的处理。`route` 交给 `server`，`reject` 拦截查询"}),
            ),
        ));
        props.push((
            "server",
            tag("回答查询的 DNS 服务器的名字，`action` 为 `route` 时必填"),
        ));
        props.push((
            "method",
            choices(
                json!(["refused", "drop"]),
                &["返回 REFUSED", "不回应"],
                json!({"default": "refused",
            "description": "拦截方式，只能用于 `reject`。`refused` 返回 REFUSED，`drop` 不作应答"}),
            ),
        ));
    } else {
        props.push((
            "action",
            choices(
                json!(["route", "reject"]),
                &["交给出站", "拦截"],
                json!({"default": "route",
            "description": "命中后的处理。`route` 交给 `to`，`reject` 拦截连接"}),
            ),
        ));
        props.push(("to", tag("连接的去向，`action` 为 `route` 时必填。可以是节点、组、端点或订阅的名字，也可以是 `direct` 或 `block`")));
        props.push(("method", choices(json!(["default", "drop"]), &["明确拒绝", "不应答"], json!({"default": "default",
            "description": "拦截方式，只能用于 `reject`。`default` 使应用立即收到错误，`drop` 不作应答"}))));
    }
    let description = if dns {
        "DNS 规则。不同的条件需要全部成立，同一条件的多个值匹配任意一个即可。按顺序匹配，第一条命中的规则生效"
    } else {
        "路由规则。不同的条件需要全部成立，同一条件的多个值匹配任意一个即可。按顺序匹配，第一条命中的规则生效"
    };
    let target = if dns { "server" } else { "to" };
    with(
        object(description, props, &[]),
        json!({
            "if": {"properties": {"action": {"const": "reject"}}, "required": ["action"]},
            "then": {"not": {"required": [target]}},
            "else": {"required": [target], "not": {"required": ["method"]}},
        }),
    )
}

fn condition(dns: bool) -> Value {
    object(
        "条件，可以嵌套，不能包含名字、动作等规则设置",
        condition_fields(dns),
        &[],
    )
}

fn rule_set() -> Value {
    let format = || {
        choices(
            json!([
                "source",
                "binary",
                "json",
                "srs",
                "mihomo-yaml",
                "mihomo-text",
                "mihomo-mrs",
                "surge-domain"
            ]),
            &[
                "源文件（JSON）",
                "二进制（.srs）",
                "源文件（旧写法 json）",
                "二进制（旧写法 srs）",
                "mihomo YAML",
                "mihomo 纯文本",
                "mihomo 二进制（.mrs）",
                "Surge 域名列表",
            ],
            json!({
               "description": "文件格式，必须与文件一致。`source` 是 sing-box 的 JSON 源文件（第 1 至 5 版），`binary` 是 sing-box 的 `.srs`，`json` 和 `srs` 是两者的旧写法。`mihomo-yaml`、`mihomo-text` 和 `mihomo-mrs` 是 mihomo 的规则集，`surge-domain` 是 Surge 的域名列表"}),
        )
    };
    let behavior = || {
        choices(
            json!(["domain", "ipcidr", "classical"]),
            &["域名", "IP 前缀", "经典规则"],
            json!({"description": "mihomo 规则集的内容类型。`mihomo-yaml` 和 `mihomo-text` 必填。`mihomo-mrs` 可以省略，填写时必须与文件一致，且不能是 `classical`。其他格式不能填写"}),
        )
    };
    json!({
        "description": "规则集，由规则的 `rule_set` 条件引用",
        "if": {"required": ["format"], "properties": {"format": {"enum": ["mihomo-yaml", "mihomo-text"]}}},
        "then": {"required": ["behavior"]},
        "else": {
            "if": {"required": ["format"], "properties": {"format": {"const": "mihomo-mrs"}}},
            "then": {"properties": {"behavior": {"enum": ["domain", "ipcidr"]}}},
            "else": {"not": {"required": ["behavior"]}}
        },
        "oneOf": [
            object("本地规则集，文件改动后自动重新加载", vec![
                ("name", tag("名字，供规则的 `rule_set` 引用")),
                ("type", json!({"const": "local", "description": "本地文件，可以省略"})),
                ("format", format()),
                ("behavior", behavior()),
                ("path", with(string("文件路径，相对路径以配置文件所在目录为基准"), json!({"minLength": 1}))),
            ], &["name", "format", "path"]),
            object("远程规则集，下载后保存在本机，并定期更新", vec![
                ("name", tag("名字，供规则的 `rule_set` 引用")),
                ("type", json!({"const": "remote", "description": "从网址下载"})),
                ("format", format()),
                ("behavior", behavior()),
                ("url", with(string("下载地址，以 `http://` 或 `https://` 开头，不能包含用户名和密码"), json!({"pattern": "^[hH][tT][tT][pP][sS]?://"}))),
                ("update_interval", duration("检查更新的间隔，例如 `12h` 或 `1d`", Some("1d"))),
                ("download_detour", tag("下载时使用的去向，省略时按规则选择")),
            ], &["name", "type", "format", "url"]),
        ],
    })
}

fn subscription_process_step() -> Value {
    json!({"oneOf": [
        object("只保留原始名字匹配的节点", vec![("include", string("保留原始名字匹配该正则表达式的节点，使用 Rust 的语法"))], &["include"]),
        object("排除原始名字匹配的节点", vec![("exclude", string("排除原始名字匹配该正则表达式的节点，使用 Rust 的语法"))], &["exclude"]),
        object("替换节点的名字", vec![("rename", list(
            object("一次替换", vec![
                ("pattern", string("匹配当前名字的正则表达式，使用 Rust 的语法")),
                ("replace", string("替换后的文字，可以用 `$1` 等引用捕获组")),
            ], &["pattern", "replace"]),
            "按顺序执行的替换",
        ))], &["rename"]),
        object("去除重复的节点", vec![("dedupe", json!({"type": "boolean", "const": true, "description": "去除重复的节点，保留第一个"}))], &["dedupe"]),
        object("排列节点的顺序", vec![("sort", choices(
            json!(["name", "original"]), &["显示名", "原始顺序"],
            json!({"description": "排序方式。`name` 按当前显示的名字，`original` 按订阅中的顺序"}),
        ))], &["sort"]),
    ]})
}

fn subscription() -> Value {
    let process = || {
        list(
            reference("subscription_process_step"),
            "对节点依次执行的处理，省略时保留全部节点及其顺序",
        )
    };
    json!({
        "description": "订阅，默认建立同名的手选组",
        "oneOf": [
            component("local", "本地订阅", "从文件读取节点，文件改动后自动重新加载", vec![
                ("path", with(string("订阅文件的路径，相对路径以配置文件所在目录为基准"), json!({"minLength": 1}))),
                ("create_group", boolean("建立同名的手选组。关闭后，节点只能通过其他组使用", true)),
                ("prefix", boolean("在节点名前加上订阅名。关闭后，与其他名字重复的节点添加编号", true)),
                ("process", process()),
            ], &["path"]),
            component("remote", "远程订阅", "从网址下载节点，并定期更新", vec![
                ("url", secret(with(string("订阅地址，以 `http://` 或 `https://` 开头。地址通常包含访问凭据，不应公开"), json!({"type": "string", "format": "uri"})))),
                ("update_interval", duration("自动更新的间隔。省略时使用提供方给出的间隔，提供方没有给出时使用默认值", Some("1d"))),
                ("download_detour", outbound_ref(tag("下载时使用的去向，省略时按规则选择"))),
                ("user_agent", with(string("下载时使用的 User-Agent，默认为 `rivulet/版本 (mihomo compatible)`"), json!({"minLength": 1}))),
                ("create_group", boolean("建立同名的手选组。关闭后，节点只能通过其他组使用", true)),
                ("prefix", boolean("在节点名前加上订阅名。关闭后，与其他名字重复的节点添加编号", true)),
                ("process", process()),
            ], &["url"]),
        ]
    })
}

fn dns_server() -> Value {
    let common = |props: &mut Vec<(&'static str, Value)>| {
        props.push((
            "timeout",
            duration("单次查询的期限，例如 `500ms` 或 `5s`", Some("5s")),
        ));
        props.push((
            "client_subnet",
            string("随查询发送的客户端地址段（ECS），可以是 IP 或地址段"),
        ));
        props.push(("cache", reference("dns_cache")));
    };
    let remote = |name: &'static str, title: &str, description: &str, default_port: u16| {
        let mut props = vec![
            (
                "server",
                string(
                    "服务器地址，IP 或域名。填写域名时，默认由当前网络的 DNS 解析，经过代理时由代理解析",
                ),
            ),
            (
                "port",
                with(
                    port("服务器端口"),
                    json!({"minimum": 1, "default": default_port}),
                ),
            ),
            (
                "bootstrap",
                json!({
                    "description": "服务器域名对应的 IP 列表，或用来解析该域名的另一个 DNS 服务器。`server` 为 IP 或填写了 `detour` 时不能使用",
                    "anyOf": [{"type": "string"}, {"type": "array", "items": {"type": "string"}, "minItems": 1}],
                }),
            ),
        ];
        common(&mut props);
        if name != "udp" && name != "tcp" {
            props.push((
                "tls",
                object(
                    "TLS 设置，固定使用 Chrome 的 TLS 指纹",
                    vec![
                        ("server_name", string("TLS 的服务器名，默认取 `server`")),
                        (
                            "certificate",
                            string("额外信任的 CA 证书，内容为 PEM，用于自建的服务器"),
                        ),
                    ],
                    &[],
                ),
            ));
        }
        if name == "doh" {
            props.push((
                "path",
                with(
                    string("请求路径"),
                    json!({"default": "/dns-query", "pattern": "^/"}),
                ),
            ));
        }
        props.push(detour(
            "连接服务器时使用的去向。省略时按规则选择，解析节点域名时直连",
        ));
        component(name, title, description, props, &["server"])
    };
    let system = {
        let mut props = Vec::new();
        common(&mut props);
        props.push(detour("发送查询时使用的去向，默认直连"));
        component("system", "系统", "当前网络的 DNS 服务器", props, &[])
    };
    let group = component(
        "group",
        "服务器组",
        "服务器组，同时询问全部成员，使用最先通过检查的回答",
        vec![
            (
                "servers",
                with(
                    list(tag("DNS 服务器的名字"), "同时询问的服务器"),
                    json!({"minItems": 1}),
                ),
            ),
            (
                "accept",
                json!({
                    "type": "object",
                    "description": "回答需要满足的条件，只能填写 `all_ips` 或 `any_ip` 中的一项。不含地址的回答视为通过",
                    "properties": {
                        "all_ips": described_ref("ip_condition", "全部地址都需要满足的条件"),
                        "any_ip": described_ref("ip_condition", "至少一个地址需要满足的条件"),
                    },
                    "additionalProperties": false,
                    "minProperties": 1,
                    "maxProperties": 1,
                }),
            ),
            (
                "otherwise",
                tag("没有回答通过检查时改用的服务器，也可以是另一个组"),
            ),
            (
                "speculative",
                boolean(
                    "提前询问 `otherwise` 指定的服务器，以减少改用时的等待",
                    true,
                ),
            ),
            (
                "fail_on_nxdomain",
                boolean(
                    "将域名不存在（NXDOMAIN）视为失败，默认视为有效的回答",
                    false,
                ),
            ),
            ("cache", reference("dns_cache")),
        ],
        &["servers"],
    );
    json!({
        "description": "DNS 服务器",
        "oneOf": [
            remote("udp", "UDP", "使用 UDP 的普通 DNS", 53),
            remote("tcp", "TCP", "使用 TCP 的普通 DNS", 53),
            remote("dot", "DoT", "DNS over TLS", 853),
            remote("doh", "DoH", "DNS over HTTPS", 443),
            system,
            group,
            component("fakeip", "FakeIP", "为域名分配虚拟地址，只用于回答应用的查询", vec![
                ("inet4_range", json!({"type": ["string", "null"], "default": "198.18.0.0/15",
                    "description": "IPv4 虚拟地址段，至少包含 8 个地址。`null` 表示不使用 IPv4，不能与 `inet6_range` 同时为 `null`"})),
                ("inet6_range", json!({"type": ["string", "null"], "default": "2001:2::/48",
                    "description": "IPv6 虚拟地址段，至少包含 8 个地址。`null` 表示不使用 IPv6，不能与 `inet4_range` 同时为 `null`"})),
                ("ttl", json!({"type": "integer", "minimum": 1, "default": 30, "description": "回答的有效期（TTL），单位为秒，必须大于零"})),
            ], &[]),
            component("tailscale", "MagicDNS", "Tailscale 的 MagicDNS，回答 tailnet 中的设备名和拆分 DNS 的域名", vec![
                ("endpoint", tag("Tailscale 端点的名字")),
                ("accept_search_domain", boolean("允许使用不带域名后缀的短名字，按控制服务器下发的搜索域补全", false)),
                ("accept_default_resolvers", boolean("将 tailnet 以外的域名转发给 tailnet 的默认 DNS 服务器。关闭时，这些域名回答 NXDOMAIN", false)),
                detour("上游服务器不在 tailnet 中时，发送查询使用的去向"),
            ], &["endpoint"]),
        ],
    })
}

fn dns_cache() -> Value {
    object(
        "该服务器的缓存设置，各服务器的缓存相互独立",
        vec![
            ("enabled", boolean("是否缓存回答", true)),
            (
                "min_ttl",
                json!({"type": "integer", "minimum": 0, "default": 0, "description": "最短的缓存时间，单位为秒"}),
            ),
            (
                "max_ttl",
                json!({"type": "integer", "minimum": 0, "description": "最长的缓存时间，单位为秒，不能小于 `min_ttl`"}),
            ),
            (
                "serve_stale",
                boolean("缓存过期后，先返回原有结果，同时在后台更新", true),
            ),
            (
                "max_stale",
                duration("过期超过该时长的结果不再使用", Some("24h")),
            ),
        ],
        &[],
    )
}

fn ip_condition() -> Value {
    object(
        "对回答中的地址的要求，只能使用与 IP 有关的条件",
        vec![
            (
                "ip_cidr",
                one_or_many(json!({"type": "string"}), "地址属于该地址段"),
            ),
            (
                "ip_is_private",
                json!({"type": "boolean", "description": "地址是否为私有地址"}),
            ),
            (
                "rule_set",
                one_or_many(
                    json!({"type": "string"}),
                    "规则集的名字，只使用其中的 IP 条目",
                ),
            ),
            (
                "any",
                with(
                    list(reference("ip_condition"), "一组条件，任意一个成立即可"),
                    json!({"minItems": 1}),
                ),
            ),
            (
                "all",
                with(
                    list(reference("ip_condition"), "一组条件，需要全部成立"),
                    json!({"minItems": 1}),
                ),
            ),
            (
                "not",
                described_ref("ip_condition", "一个条件，不成立时匹配"),
            ),
        ],
        &[],
    )
}

fn dns() -> Value {
    object(
        "DNS 设置，指定域名查询由谁回答",
        vec![
            ("servers", list(reference("dns_server"), "DNS 服务器")),
            (
                "rules",
                list(
                    reference("dns_rule"),
                    "DNS 规则，按顺序匹配，第一条命中的规则生效",
                ),
            ),
            (
                "final",
                tag("没有规则命中时使用的服务器。填写了 `servers` 时必填"),
            ),
            (
                "strategy",
                choices(
                    json!(["prefer_ipv4", "prefer_ipv6", "ipv4_only", "ipv6_only"]),
                    &["优先 IPv4", "优先 IPv6", "只用 IPv4", "只用 IPv6"],
                    json!({
                        "default": "prefer_ipv4",
                        "description": "连接使用的地址类型，对全部连接有效",
                    }),
                ),
            ),
            (
                "suppress_https_records",
                boolean(
                    "对应用的 HTTPS 记录查询返回空应答，避免应用使用其中的地址绕过分流",
                    true,
                ),
            ),
            (
                "hosts",
                json!({
                    "type": "object",
                    "description": "域名对应的固定地址，域名需要完全一致。优先于系统 hosts 文件和 DNS 规则",
                    "additionalProperties": {
                        "type": "array",
                        "items": {"anyOf": [
                            {"type": "string", "format": "ipv4"},
                            {"type": "string", "format": "ipv6"}
                        ]}
                    }
                }),
            ),
            (
                "system_hosts",
                boolean(
                    "使用系统的 hosts 文件，文件改动后自动更新。在 Android 和 iOS 上无效",
                    true,
                ),
            ),
        ],
        &[],
    )
}

fn control() -> Value {
    object(
        "控制接口的设置，包括允许的系统用户、HTTP 端口和账号。只能在本机修改",
        vec![
            (
                "unix_users",
                list(
                    json!({"anyOf": [{"type": "string", "minLength": 1}, {"type": "integer", "minimum": 0}]}),
                    "除运行内核的用户外，允许控制内核的系统用户，填写用户名或 UID",
                ),
            ),
            (
                "http",
                object(
                    "HTTP 端口，供网页面板和远程控制使用，省略时不开启",
                    vec![
                        ("enabled", boolean("是否启用网页面板和远程控制", true)),
                        (
                            "listen",
                            with(
                                string(
                                    "监听的 IP 地址，默认只允许本机访问。允许其他设备访问时，建议同时设置 `tls`",
                                ),
                                json!({"default": "127.0.0.1"}),
                            ),
                        ),
                        ("listen_port", port("监听的端口")),
                        (
                            "session_ttl",
                            duration("登录的有效期，必须是大于零的整秒", Some("1d")),
                        ),
                        (
                            "tls",
                            object(
                                "HTTPS 的证书和私钥，文件改动后自动更新",
                                vec![
                                    (
                                        "certificate_path",
                                        with(
                                            string(
                                                "证书文件，格式为 PEM。相对路径以配置文件所在目录为基准",
                                            ),
                                            json!({"minLength": 1}),
                                        ),
                                    ),
                                    (
                                        "key_path",
                                        with(
                                            string(
                                                "私钥文件，格式为 PEM。相对路径以配置文件所在目录为基准",
                                            ),
                                            json!({"minLength": 1}),
                                        ),
                                    ),
                                ],
                                &["certificate_path", "key_path"],
                            ),
                        ),
                    ],
                    &["listen_port"],
                ),
            ),
            (
                "accounts",
                list(
                    object(
                        "一个账号",
                        vec![
                            (
                                "username",
                                with(
                                    string(
                                        "用户名，1 到 64 个字符，只能包含英文字母、数字、`.`、`_`、`-` 和 `@`",
                                    ),
                                    json!({"pattern": "^[A-Za-z0-9._@-]{1,64}$"}),
                                ),
                            ),
                            (
                                "password_hash",
                                secret(string("密码的哈希，用 `rivulet passwd` 生成")),
                            ),
                            (
                                "level",
                                choices(
                                    json!([
                                        "read_only",
                                        "test_traffic",
                                        "modify_state",
                                        "destructive"
                                    ]),
                                    &["只读", "可测试", "可修改", "完全控制"],
                                    json!({
                                        "description": "允许的操作，后一级包含前一级。`read_only` 只能查看，`test_traffic` 可以测速和诊断，`modify_state` 可以切换节点和修改配置，`destructive` 还可以断开连接",
                                    }),
                                ),
                            ),
                        ],
                        &["username", "password_hash", "level"],
                    ),
                    "可以登录网页面板和远程控制的账号",
                ),
            ),
        ],
        &[],
    )
}

fn latency_test() -> Value {
    object(
        "测速设置，用于手动测速和自动组",
        vec![
            (
                "url",
                with(
                    string("测速访问的地址，以 `http://` 或 `https://` 开头"),
                    json!({
                        "default": "https://www.gstatic.com/generate_204", "pattern": "^[hH][tT][tT][pP][sS]?://",
                    }),
                ),
            ),
            (
                "timeout",
                duration("单次测速的期限，包括建立连接，最长 `1m`", Some("5s")),
            ),
        ],
        &[],
    )
}

fn follow() -> Value {
    object(
        "跟随另一台已配对设备的配置，由 `rivulet follow start` 写入",
        vec![
            ("device", string("来源设备的标识")),
            ("profile", string("来源设备上的配置的名字")),
        ],
        &["device", "profile"],
    )
}

fn managed() -> Value {
    object(
        "托管配置，由提供方维护节点、组、订阅、规则和 DNS",
        vec![
            (
                "url",
                with(
                    string("提供方的配置地址，以 `http://` 或 `https://` 开头"),
                    json!({"pattern":"^[hH][tT][tT][pP][sS]?://"}),
                ),
            ),
            (
                "user_agent",
                with(
                    string("下载时使用的 User-Agent，默认为 `rivulet/版本 (mihomo compatible)`"),
                    json!({"minLength":1}),
                ),
            ),
            (
                "update_interval",
                duration(
                    "自动更新的间隔。省略时使用提供方给出的间隔，提供方没有给出时使用默认值",
                    Some("12h"),
                ),
            ),
            ("download_detour", tag("下载时使用的去向，省略时按规则选择")),
        ],
        &["url"],
    )
}

/// Split machine-owned endpoint settings out of the public endpoint schemas.
fn endpoint_schemas() -> (Value, Value) {
    let mut shared = endpoint();
    let mut identities = serde_json::Map::new();
    for variant in shared["oneOf"].as_array_mut().expect("endpoint types") {
        let wireguard = variant["properties"]["type"]["const"] == "wireguard";
        let keys = if wireguard {
            crate::structure::WG_DEVICE
        } else {
            crate::structure::TAILSCALE_DEVICE
        };
        for field in ["required", "x-rivulet-primary"] {
            if let Some(names) = variant[field].as_array_mut() {
                names.retain(|name| !keys.contains(&name.as_str().unwrap()));
            }
        }
        let ty = variant["properties"]["type"]["const"].clone();
        let props = variant["properties"].as_object_mut().unwrap();
        for key in keys {
            // A field two types share keeps the later type's wording.
            let mut field = props.remove(*key).expect("endpoint setting");
            let mut types = identities
                .get(*key)
                .map(|f| f["x-rivulet-types"].clone())
                .unwrap_or_else(|| json!([]));
            types.as_array_mut().expect("type list").push(ty.clone());
            field["x-rivulet-types"] = types;
            identities.insert((*key).into(), field);
        }
        if wireguard {
            let psk = props["peers"]["items"]["properties"]
                .as_object_mut()
                .unwrap()
                .remove("pre_shared_key")
                .unwrap();
            identities.insert(
                "peers".into(),
                json!({"type":"object","title":"对端","description":"各对端的本机设置，以对端的公钥为键","x-rivulet-types":[ty],"additionalProperties":
                object("对端的本机设置", vec![("pre_shared_key", psk)], &[]) }),
            );
        }
    }
    (
        shared,
        json!({"type":"object","description":"各端点的本机身份和地址，以端点的名字为键","additionalProperties":{"type":"object","additionalProperties":false,"properties":identities}}),
    )
}

fn device_schema(endpoints: Value, inbounds: &Value) -> Value {
    let mut tun = inbounds["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["properties"]["type"]["const"] == "tun")
        .unwrap()
        .clone();
    tun["properties"].as_object_mut().unwrap().remove("type");
    tun.as_object_mut().unwrap().remove("required");
    object(
        "本机设置，保存在状态目录的 `device.jsonc` 中",
        vec![
            ("$schema", string("JSON Schema 的地址或路径，供编辑器使用")),
            (
                "capture",
                object(
                    "接管方式，系统代理和 TUN 可以同时启用",
                    vec![
                        (
                            "system_proxy",
                            json!({"type":"boolean","default":false,"description":"将系统代理设为本机的 mixed 或 HTTP 监听"}),
                        ),
                        (
                            "tun",
                            json!({"type":"boolean","default":false,"description":"通过 TUN 接管流量。电脑上只填写 `tun` 中的参数不会启用接管"}),
                        ),
                        (
                            "inbound",
                            tag(
                                "系统代理使用的监听的名字，需要同时启用 `system_proxy`。有多个 mixed 或 HTTP 监听时必填",
                            ),
                        ),
                    ],
                    &[],
                ),
            ),
            (
                "standby",
                json!({"type":"boolean","default":false,"description":"待机，停止全部监听、端点和接管，只保留控制接口。用 `rivulet standby on` 和 `rivulet standby off` 切换"}),
            ),
            (
                "proxy",
                titled(object(
                    "本机的代理端口，同时支持 SOCKS5 和 HTTP",
                    vec![
                        ("enabled", boolean("是否启用本机代理", true)),
                        ("name", tag("监听的名字")),
                        ("port", port("监听的端口")),
                    ],
                    &["port"],
                )),
            ),
            ("control", reference("control")),
            ("tun", tun),
            ("endpoints", endpoints),
            ("inbounds", list(reference("inbound"), "其他监听")),
        ],
        &[],
    )
}

/// The configuration's JSON Schema.
pub fn schema() -> Value {
    let root = object(
        "Rivulet 的共享配置，格式为 JSONC，允许注释和末尾逗号。不认识的字段会报错",
        vec![
            (
                "$schema",
                string("JSON Schema 的地址或路径，供编辑器使用，内核不读取"),
            ),
            ("nodes", list(reference("node"), "节点")),
            ("groups", list(reference("group"), "手选组和自动组")),
            (
                "endpoints",
                list(reference("endpoint"), "端点，包括 Tailscale 和 WireGuard"),
            ),
            (
                "subscriptions",
                list(reference("subscription"), "订阅，从文件或网址取得节点"),
            ),
            (
                "rules",
                list(reference("route_rule"), "路由规则，按顺序匹配"),
            ),
            ("rule_sets", list(reference("rule_set"), "规则集")),
            ("final", outbound_ref(tag("没有规则命中时使用的去向"))),
            ("dns", reference("dns")),
            ("latency_test", reference("latency_test")),
            ("managed", reference("managed")),
            ("follow", reference("follow")),
        ],
        &[],
    );
    let mut doc = json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "Rivulet 配置",
    });
    if let (Some(doc), Value::Object(root)) = (doc.as_object_mut(), root) {
        doc.extend(root);
    }
    doc["if"] = json!({"required":["managed"]});
    doc["then"] =
        json!({"not":{"anyOf":crate::managed::SECTIONS.map(|key| json!({"required":[key]}))}});
    let elsewhere = crate::follow::SECTIONS
        .iter()
        .filter(|key| !crate::follow::OWN.contains(key))
        .map(|key| json!({"required":[key]}))
        .collect::<Vec<_>>();
    doc["else"] = json!({
        "if": {"required":["follow"]},
        "then": {"not":{"anyOf":elsewhere}},
        "else": {"required":["final"]},
    });
    let (nodes, groups) = outbounds();
    let (endpoints, identities) = endpoint_schemas();
    let inbounds = inbound();
    let device = device_schema(identities, &inbounds);
    doc["$defs"] = json!({
        "managed": managed(),
        "follow": follow(),
        "inbound": inbounds,
        "node": nodes,
        "group": groups,
        "device": device,
        "outbound_tls": outbound_tls(false, true, false),
        "always_tls": outbound_tls(false, true, true),
        "verified_tls": outbound_tls(false, false, true),
        "vless_tls": outbound_tls(true, true, false),
        "reality": reality(),
        "transport": transport(),
        "multiplex": multiplex(),
        "udp_over_tcp": udp_over_tcp(),
        "endpoint": endpoints,
        "rule_set": rule_set(),
        "subscription": subscription(),
        "subscription_process_step": subscription_process_step(),
        "route_rule": rule(false),
        "route_condition": condition(false),
        "dns": dns(),
        "dns_server": dns_server(),
        "dns_cache": dns_cache(),
        "ip_condition": ip_condition(),
        "dns_rule": rule(true),
        "dns_condition": condition(true),
        "control": control(),
        "latency_test": latency_test(),
    });
    doc
}

/// [`schema`] as the text of the generated file: pretty-printed with a
/// trailing newline.
pub fn schema_text() -> String {
    let mut text = serde_json::to_string_pretty(&schema()).expect("schema serializes");
    text.push('\n');
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The alternatives of a `$defs` entry that are component types.
    fn types<'a>(schema: &'a Value, def: &str) -> Vec<&'a Value> {
        schema["$defs"][def]["oneOf"]
            .as_array()
            .unwrap()
            .iter()
            .collect()
    }

    #[test]
    fn every_component_type_has_a_title() {
        let schema = schema();
        for def in ["inbound", "node", "group", "endpoint", "dns_server"] {
            for t in types(&schema, def) {
                let name = &t["properties"]["type"]["const"];
                assert!(
                    t["title"].as_str().is_some_and(|s| !s.is_empty()),
                    "{def} {name} has no title"
                );
            }
        }
    }

    #[test]
    fn outbound_and_endpoint_ui_metadata_names_real_fields() {
        let schema = schema();
        for def in ["node", "group", "endpoint"] {
            for t in types(&schema, def) {
                let name = &t["properties"]["type"]["const"];
                let props = t["properties"].as_object().unwrap();
                let role = t["x-rivulet-role"].as_str().unwrap_or_default();
                assert!(
                    ["node", "group", "direct", "block", "endpoint"].contains(&role),
                    "{def} {name}: role {role:?}"
                );
                let primary: Vec<&str> = t["x-rivulet-primary"]
                    .as_array()
                    .unwrap_or_else(|| panic!("{def} {name}: no x-rivulet-primary"))
                    .iter()
                    .map(|v| v.as_str().unwrap())
                    .collect();
                for f in &primary {
                    assert!(props.contains_key(*f), "{def} {name}: primary {f}");
                }
                for r in t["required"].as_array().unwrap() {
                    let r = r.as_str().unwrap();
                    assert!(
                        r == "type" || r == "name" || primary.contains(&r),
                        "{def} {name}: required {r} is not primary"
                    );
                }
                {
                    let key = "x-rivulet-server";
                    match (role, t[key].as_str()) {
                        ("node", Some(f)) => assert!(props.contains_key(f), "{def} {name}: {key}"),
                        ("node", None) => panic!("{def} {name}: node without {key}"),
                        (_, None) => {}
                        (_, Some(_)) => panic!("{def} {name}: {key} on a {role}"),
                    }
                }
            }
        }
    }

    #[test]
    fn protocols_that_always_use_tls_allow_only_enabled_tls() {
        let schema = schema();
        for node in types(&schema, "node") {
            let name = node["properties"]["type"]["const"].as_str().unwrap();
            let Some(tls) = node["properties"]["tls"]["$ref"].as_str() else {
                continue;
            };
            let def = tls.trim_start_matches("#/$defs/");
            let always = schema["$defs"][def]["properties"]["enabled"]["const"] == true;
            assert_eq!(
                always,
                matches!(
                    name,
                    "naive" | "anytls" | "hysteria2" | "trojan" | "tuic" | "masque" | "trusttunnel"
                ),
                "{name}"
            );
        }
    }

    #[test]
    fn every_field_of_an_outbound_has_a_title() {
        let schema = schema();
        let mut objects: Vec<(String, &Value)> = types(&schema, "node")
            .into_iter()
            .map(|t| (t["properties"]["type"]["const"].to_string(), t))
            .collect();
        for def in ["outbound_tls", "always_tls", "multiplex"] {
            objects.push((def.into(), &schema["$defs"][def]));
        }
        objects.push((
            "udp_over_tcp".into(),
            &schema["$defs"]["udp_over_tcp"]["anyOf"][1],
        ));
        for (name, o) in objects {
            for (field, p) in o["properties"].as_object().unwrap() {
                assert!(p["title"].is_string(), "{name}.{field} has no title");
            }
        }
    }

    #[test]
    fn enum_titles_match_their_values() {
        fn visit(v: &Value, path: &str, found: &mut usize) {
            match v {
                Value::Object(map) => {
                    if let Some(titles) = map.get("x-rivulet-enum-titles") {
                        let titles = titles.as_array().unwrap();
                        let values = map["enum"]
                            .as_array()
                            .unwrap_or_else(|| panic!("{path}: no enum"));
                        assert_eq!(titles.len(), values.len(), "{path}");
                        assert!(
                            titles
                                .iter()
                                .all(|t| t.as_str().is_some_and(|t| !t.is_empty())),
                            "{path}"
                        );
                        *found += 1;
                    }
                    for (k, child) in map {
                        visit(child, &format!("{path}/{k}"), found);
                    }
                }
                Value::Array(items) => {
                    for (i, child) in items.iter().enumerate() {
                        visit(child, &format!("{path}/{i}"), found);
                    }
                }
                _ => {}
            }
        }
        let mut found = 0;
        visit(&schema(), "", &mut found);
        assert!(found >= 10, "{found} enums with titles");
    }

    #[test]
    fn tls_titles_are_on_nodes_with_tls() {
        let schema = schema();
        for t in types(&schema, "node") {
            if let Some(title) = t.get("x-rivulet-tls-title") {
                let name = &t["properties"]["type"]["const"];
                assert!(title.as_str().is_some_and(|s| !s.is_empty()), "{name}");
                assert_eq!(t["x-rivulet-role"], "node", "{name}");
                assert!(t["properties"]["tls"].is_object(), "{name} has no tls");
            }
        }
        let http = types(&schema, "node")
            .into_iter()
            .find(|t| t["properties"]["type"]["const"] == "http")
            .unwrap();
        assert_eq!(http["x-rivulet-tls-title"], "HTTPS");
    }

    #[test]
    fn credentials_are_secret() {
        // Whether a field takes text of the user's: not a fixed choice, a
        // duration or a number.
        fn text(p: &Value) -> bool {
            let any = |key: &str| {
                p[key]
                    .as_array()
                    .is_some_and(|kinds| kinds.iter().any(text))
            };
            if p.get("const").is_some() || p.get("enum").is_some() {
                return false;
            }
            let is = |kind: &str| {
                p["type"] == kind
                    || p["type"]
                        .as_array()
                        .is_some_and(|t| t.contains(&json!(kind)))
            };
            (is("string")
                && !p["pattern"]
                    .as_str()
                    .is_some_and(|r| r.contains("(ms|s|m|h|d)")))
                || any("anyOf")
                || any("oneOf")
                || (is("array") && text(&p["items"]))
                || (is("object")
                    && p.get("properties").is_none()
                    && text(&p["additionalProperties"]))
        }
        fn visit(v: &Value, path: &str, out: &mut Vec<(String, bool)>) {
            match v {
                Value::Object(map) => {
                    if let Some(Value::Object(props)) = map.get("properties") {
                        for (k, p) in props {
                            let secret = p["x-rivulet-secret"] == true
                                || p["additionalProperties"]["x-rivulet-secret"] == true;
                            assert!(!secret || text(p), "{path}.{k}: only text is hidden");
                            if text(p) {
                                out.push((format!("{path}.{k}"), secret));
                            }
                        }
                    }
                    for (k, child) in map {
                        visit(child, &format!("{path}/{k}"), out);
                    }
                }
                Value::Array(items) => {
                    for (i, child) in items.iter().enumerate() {
                        visit(child, &format!("{path}/{i}"), out);
                    }
                }
                _ => {}
            }
        }
        let mut fields = Vec::new();
        visit(&schema(), "", &mut fields);
        let mut seen = std::collections::BTreeSet::new();
        for (path, secret) in fields {
            let name = path.rsplit('.').next().unwrap().to_owned();
            if name == "url" {
                continue; // Hidden by what it holds.
            }
            assert_ne!(
                secret,
                PUBLIC.contains(&name.as_str()),
                "{path}: mark a field that can hold a credential with `secret`, or add its name \
                 to PUBLIC; `rivulet` prints public fields"
            );
            seen.insert(name);
        }
        for name in PUBLIC {
            assert!(
                seen.contains(*name),
                "{name} is in PUBLIC but not in the schema"
            );
        }
    }

    /// The text fields that hold no credential.
    const PUBLIC: &[&str] = &[
        "$schema",
        "address",
        "advertise_routes",
        "advertise_tags",
        "allowed_ips",
        "also",
        "auth_user",
        "bootstrap",
        "certificate",
        "certificate_path",
        "client_metadata",
        "client_subnet",
        "control_url",
        "default",
        "detour",
        "device",
        "domain",
        "domain_keyword",
        "domain_regex",
        "domain_suffix",
        "domain_wildcard",
        "download_detour",
        "early_data_header_name",
        "encryption",
        "endpoint",
        "exclude",
        "exclude_package",
        "exit_node",
        "final",
        "host",
        "hostname",
        "hosts",
        "inbound",
        "include",
        "include_package",
        "inet4_range",
        "inet6_range",
        "interface_name",
        "ip_cidr",
        "ip_protocol",
        "key_path",
        "listen",
        "members",
        "method",
        "mldsa65_verify",
        "mode",
        "name",
        "otherwise",
        "package_name",
        "path",
        "pattern",
        "plugin_opts",
        "port_range",
        "preferred_by",
        "process_name",
        "process_path",
        "profile",
        "public_key",
        "query_type",
        "replace",
        "reserved",
        "route_address",
        "route_exclude_address",
        "rule_set",
        "server",
        "server_name",
        "server_ports",
        "servers",
        "service_name",
        "short_id",
        "sni",
        "source_ip_cidr",
        "source_port_range",
        "state_directory",
        "subscription",
        "taildrop_directory",
        "to",
        "unix_users",
        "user_agent",
        "username",
        "wifi_ssid",
    ];
}
