import Foundation
import RivuletControl

/// The device settings (`device.jsonc`) the settings page shows, and the `device.set`
/// changes it sends: each change replaces one top-level item, endpoints by name; null
/// clears it. Everything is off until set.
public enum DeviceShape {
    /// The port a newly turned-on local proxy listens on.
    public static let proxyPort = 7488
    /// The port a newly turned-on panel listens on.
    public static let panelPort = 7489
    /// The panel's address for this machine only, and for the local network.
    public static let loopback = "127.0.0.1"
    public static let anyAddress = "0.0.0.0"

    /// The inbounds the system proxy can point at: the local proxy (named `proxy` unless
    /// it has a name) and declared mixed and HTTP inbounds.
    public static func proxyInbounds(_ d: JSONValue) -> [String] {
        var out: [String] = []
        if proxyPort(d) != nil { out.append(proxyName(d)) }
        for i in d["inbounds"]?.arrayValue ?? [] {
            switch i["type"]?.stringValue {
            case "mixed"?, "http"?: if let name = Profile.name(i) { out.append(name) }
            default: break
            }
        }
        return out
    }

    /// The local proxy's inbound name: `proxy` unless it has one.
    public static func proxyName(_ d: JSONValue) -> String { d["proxy"]?["name"]?.stringValue ?? "proxy" }

    private static func active(_ listener: JSONValue?) -> JSONValue? {
        listener?["enabled"] == .bool(false) ? nil : listener
    }

    /// The local proxy's port; nil when it is off.
    public static func proxyPort(_ d: JSONValue) -> Int? { int(active(d["proxy"])?["port"]) }

    /// The panel's address and port; nil when it is off.
    public static func panel(_ d: JSONValue) -> (listen: String, port: Int)? {
        guard let http = active(d["control"]?["http"]), let port = int(http["listen_port"]) else { return nil }
        return (http["listen"]?.stringValue ?? loopback, port)
    }

    /// The panel's web address as a browser opens it: on every address of the machine, the
    /// `local` one, which other devices reach as well.
    public static func panelAddress(_ d: JSONValue, local: String?) -> URL? {
        guard let panel = panel(d) else { return nil }
        let tls = d["control"]?["http"]?["tls"].map { $0 != .null } ?? false
        let host = ["0.0.0.0", "::"].contains(panel.listen) ? local ?? loopback : panel.listen
        var parts = URLComponents()
        parts.scheme = tls ? "https" : "http"
        parts.host = host.contains(":") ? "[\(host)]" : host
        parts.port = panel.port
        return parts.url
    }

    /// The panel's accounts.
    public static func accounts(_ d: JSONValue) -> Int { accountList(d).count }

    /// The panel's accounts as the settings hold them: `username`, `password_hash`, `level`.
    public static func accountList(_ d: JSONValue) -> [JSONValue] { d["control"]?["accounts"]?.arrayValue ?? [] }

    /// What an account may do (`level`), in the schema's order, with its title.
    public static let accountLevels: [(level: String, title: String)] = [
        ("read_only", L("只读")), ("test_traffic", L("可测试")), ("modify_state", L("可修改")), ("destructive", L("完全控制")),
    ]

    public static func levelTitle(_ level: String) -> String {
        accountLevels.first { $0.level == level }?.title ?? level
    }

    /// A user name the kernel accepts: 1 to 64 ASCII letters, digits, `.`, `_`, `-`, `@`.
    public static func validUsername(_ s: String) -> Bool {
        (1...64).contains(s.count) && s.allSatisfy { $0.isASCII && ($0.isLetter || $0.isNumber || "._-@".contains($0)) }
    }

    /// Replaces the panel's accounts; the HTTP port, local users and TLS stay.
    public static func accounts(_ list: [JSONValue], in d: JSONValue) -> [String: JSONValue] {
        var control = d["control"]?.objectValue ?? [:]
        control["accounts"] = list.isEmpty ? nil : .array(list)
        return ["control": control.isEmpty ? .null : .object(control)]
    }

    /// A new account with a password hash from `rivulet passwd`.
    public static func account(username: String, hash: String, level: String) -> JSONValue {
        .object(["username": .string(username), "password_hash": .string(hash), "level": .string(level)])
    }

    /// The account `username` at another level.
    public static func account(_ a: JSONValue, level: String) -> JSONValue {
        var o = a.objectValue ?? [:]
        o["level"] = .string(level)
        return .object(o)
    }

    public static func proxy(enabled: Bool? = nil, port: Int? = nil, in d: JSONValue) -> [String: JSONValue] {
        var proxy = d["proxy"]?.objectValue ?? ["port": .number(Double(proxyPort))]
        if let enabled { proxy["enabled"] = enabled ? nil : .bool(false) }
        if let port { proxy["port"] = .number(Double(port)) }
        return ["proxy": .object(proxy)]
    }

    /// Replace only the HTTP fields being changed, keeping TLS and accounts.
    public static func panel(enabled: Bool? = nil, listen: String? = nil, port: Int? = nil, in d: JSONValue) -> [String: JSONValue] {
        var control = d["control"]?.objectValue ?? [:]
        var http = control["http"]?.objectValue ?? ["listen": .string(loopback), "listen_port": .number(Double(panelPort))]
        if let enabled { http["enabled"] = enabled ? nil : .bool(false) }
        if let port { http["listen_port"] = .number(Double(port)) }
        if let listen { http["listen"] = .string(listen) }
        control["http"] = .object(http)
        return ["control": .object(control)]
    }

    /// This device's settings for the endpoint `name`.
    public static func identity(_ name: String, in d: JSONValue) -> [String: JSONValue] {
        d["endpoints"]?[name]?.objectValue ?? [:]
    }

    /// Replaces the endpoint's settings with `value`, or clears them when it is empty.
    public static func identity(_ name: String, value: [String: JSONValue]) -> [String: JSONValue] {
        ["endpoints": .object([name: value.isEmpty ? .null : .object(value)])]
    }

    /// An endpoint type's fields kept on this device: those the device schema marks for the
    /// type (`x-rivulet-types`), a WireGuard peer's pre-shared key aside (kept under
    /// `peers`); the endpoint's form edits them with the configuration's.
    public static func identityFields(_ type: String, catalog: Catalog) -> [String] {
        catalog.deviceEndpointFieldList().filter { f in
            f.name != "peers" && (f.schema["x-rivulet-types"]?.arrayValue ?? []).contains(.string(type))
        }.map(\.name)
    }

    /// The empty field's text where the schema's default reads as a kernel value:
    /// `listen_port` 0 picks a free port, and without `hostname` the device's own name is used.
    public static func placeholder(_ field: String) -> String? {
        switch field {
        case "listen_port": L("自动")
        case "hostname": L("这台设备的名字")
        default: nil
        }
    }

    /// Which of `required` the settings lack.
    public static func missing(_ required: [String], identity: [String: JSONValue]) -> [String] {
        required.filter { f in
            switch identity[f] {
            case nil, .null?: true
            case .string(let s)?: s.isEmpty
            case .array(let a)?: a.isEmpty
            default: false
            }
        }
    }

    static func int(_ v: JSONValue?) -> Int? {
        if case .number(let n)? = v { return Int(n) }
        return nil
    }
}

extension Catalog {
    /// The fields of an endpoint's device settings, by name.
    public func deviceEndpointFields() -> [String: Field] {
        Dictionary(deviceEndpointFieldList().map { ($0.name, $0) }, uniquingKeysWith: { a, _ in a })
    }

    /// The fields of an endpoint's device settings.
    public func deviceEndpointFieldList() -> [Field] {
        fields(of: root["$defs"]?["device"]?["properties"]?["endpoints"]?["additionalProperties"] ?? .null)
    }
}
