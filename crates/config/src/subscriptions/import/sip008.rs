//! The JSON document that shares Shadowsocks servers (SIP008), and the older
//! lists some panels give: the same servers as an array or under `configs`.
use super::Object;
use serde_json::Value;

/// Whether an entry of a list is a server of this format.
pub(super) fn is_server(entry: &Value) -> bool {
    entry.get("type").is_none()
        && ["server", "method"]
            .iter()
            .all(|key| entry[*key].is_string())
}

/// The server as sing-box writes one.
pub(super) fn node(entry: Value) -> Value {
    let Value::Object(entry) = entry else {
        return entry;
    };
    let mut node = Object::new();
    node.insert("type".into(), "shadowsocks".into());
    for (key, value) in entry {
        let empty = value == "" || value.is_null();
        let key = match key.as_str() {
            "remarks" => "tag",
            "server" | "server_port" | "method" | "password" => key.as_str(),
            "plugin" | "plugin_opts" if !empty => key.as_str(),
            // What is left is about the list, such as the server's `id`.
            _ => continue,
        };
        let value = match (key, value) {
            ("server_port", Value::String(port)) => {
                port.parse::<u16>().map_or(Value::String(port), Value::from)
            }
            (_, value) => value,
        };
        node.insert(key.into(), value);
    }
    node.into()
}
