import CryptoKit
import Foundation
import RivuletControl

/// The endpoint types with a page of their own, and what the app does per type: the
/// one place the app names endpoint types (the device fields aside, `DeviceShape`).
public enum EndpointKind {
    public static let tailscale = "tailscale"
    public static let wireguard = "wireguard"

    /// What an address of a Tailscale control server of one's own looks like.
    public static let ownServerExample = "https://headscale.example.com"

    /// Its product's name.
    public static func title(_ type: String) -> String {
        switch type {
        case tailscale: "Tailscale"
        case wireguard: "WireGuard"
        default: type
        }
    }

    /// What a list calls an endpoint: what it is, then its name unless that says the same.
    public static func words(_ type: String, name: String) -> (title: String, name: String?) {
        let title = title(type)
        return (title, title.caseInsensitiveCompare(name) == .orderedSame ? nil : name)
    }

    /// The types with a page.
    static let paged = [tailscale, wireguard]

    /// The page showing an endpoint of `type`; nil for types without one.
    public static func page(_ type: String) -> Page? {
        switch type {
        case tailscale: .tailscale
        case wireguard: .wireguard
        default: nil
        }
    }

    /// The endpoint type a page shows.
    public static func type(of page: Page) -> String? {
        paged.first { self.page($0) == page }
    }

    /// Whether a wg-quick file can fill its form.
    public static func importsConf(_ type: String) -> Bool { type == wireguard }

    /// Whether its form also holds the received files' settings.
    public static func receivesFiles(_ type: String) -> Bool { type == tailscale }
}

/// What the add menu offers, in its order.
public enum EndpointAddition: CaseIterable, Sendable {
    /// On to what it is and its login: it needs nothing filled in.
    case tailscale
    case wireguard
    /// Another control server (Headscale), whose address is needed before the login.
    case tailscaleOwnServer

    public var title: String {
        switch self {
        case .tailscale: "Tailscale…"
        case .wireguard: "WireGuard…"
        case .tailscaleOwnServer: TextTable.text(.message, "endpoint_own_server")
        }
    }

    public var type: String { self == .wireguard ? EndpointKind.wireguard : EndpointKind.tailscale }
}

/// Names for new components: the type's short name, numbered when taken.
public enum ComponentNames {
    /// `ts`, then `ts-2`, `ts-3`… past the names `taken`.
    public static func unique(_ base: String, taken: Set<String>) -> String {
        if !taken.contains(base) { return base }
        var i = 2
        while taken.contains("\(base)-\(i)") { i += 1 }
        return "\(base)-\(i)"
    }

    /// The short name a new endpoint of `type` starts from.
    public static func base(endpoint type: String) -> String {
        switch type {
        case EndpointKind.tailscale: "ts"
        case EndpointKind.wireguard: "wg"
        default: type
        }
    }

    /// A name from a file's: letters, digits, `-` and `_` kept, the rest dropped.
    public static func from(file: String) -> String? {
        let stem = (file as NSString).deletingPathExtension
        let kept = String(stem.unicodeScalars.filter { CharacterSet.alphanumerics.contains($0) || $0 == "-" || $0 == "_" }.map(Character.init))
        return kept.isEmpty ? nil : kept
    }
}

/// An endpoint's whole set of parameters as one form edits them, split back into the
/// shared configuration's entry and this device's settings (`device.endpoints.<name>`) by
/// the schema: the device's fields are those `DeviceShape.identityFields` names for the
/// type (`deviceFields`), and a WireGuard peer's pre-shared key, kept under its public key.
public struct EndpointDraft: Equatable, Sendable {
    public var type: String
    public var name: String
    /// The configuration's fields, without `name`, `type` and the peers.
    public var shared: [String: JSONValue]
    /// This device's fields, without the peers' keys.
    public var device: [String: JSONValue]
    /// WireGuard's peers, each with its pre-shared key from this device. The device's
    /// settings for peers no longer listed go with them.
    public var peers: [Peer]
    /// The type's fields kept on this device (`DeviceShape.identityFields`).
    public var deviceFields: Set<String>

    public struct Peer: Equatable, Sendable, Identifiable {
        public var id: Int
        public var value: [String: JSONValue]
        public var preSharedKey: JSONValue?

        public init(id: Int, value: [String: JSONValue], preSharedKey: JSONValue? = nil) {
            self.id = id
            self.value = value
            self.preSharedKey = preSharedKey
        }

        public var publicKey: String? { value["public_key"]?.stringValue.flatMap { $0.isEmpty ? nil : $0 } }
    }

    public init(type: String, name: String, deviceFields: [String], entry: JSONValue = .null, identity: [String: JSONValue] = [:]) {
        self.type = type
        self.name = name
        self.deviceFields = Set(deviceFields)
        var shared = entry.objectValue ?? [:]
        shared["name"] = nil
        shared["type"] = nil
        var device = identity
        let keys = identity["peers"]?.objectValue ?? [:]
        device["peers"] = nil
        var peers: [Peer] = []
        if Self.hasPeers(type) {
            for (i, p) in (shared["peers"]?.arrayValue ?? []).enumerated() {
                let value = p.objectValue ?? [:]
                let key = value["public_key"]?.stringValue ?? ""
                peers.append(Peer(id: i, value: value, preSharedKey: keys[key]?["pre_shared_key"]))
            }
            shared["peers"] = nil
        }
        self.shared = shared
        self.device = device
        self.peers = peers
    }

    /// Types whose peers the form lists one by one.
    public static func hasPeers(_ type: String) -> Bool { type == EndpointKind.wireguard }

    /// The configuration's entry.
    public var entry: JSONValue {
        var o = shared
        o["name"] = .string(name)
        o["type"] = .string(type)
        if Self.hasPeers(type) { o["peers"] = .array(peers.map { .object($0.value) }) }
        return .object(o)
    }

    /// This device's settings for the endpoint.
    public var identity: [String: JSONValue] {
        var o = device
        if Self.hasPeers(type) {
            var keys: [String: JSONValue] = [:]
            for p in peers {
                guard let key = p.publicKey, let psk = p.preSharedKey, psk != .null, psk.stringValue?.isEmpty != true else { continue }
                keys[key] = .object(["pre_shared_key": psk])
            }
            if !keys.isEmpty { o["peers"] = .object(keys) }
        }
        return o
    }

    /// Whether a field is this device's rather than the configuration's.
    public func isDevice(_ field: String) -> Bool { deviceFields.contains(field) }

    public subscript(field: String) -> JSONValue? {
        get { isDevice(field) ? device[field] : shared[field] }
        set {
            let v = newValue == .null ? nil : newValue
            if isDevice(field) { device[field] = v } else { shared[field] = v }
        }
    }

    /// A new peer, numbered after the others.
    public mutating func addPeer() {
        peers.append(Peer(id: (peers.map(\.id).max() ?? -1) + 1, value: [:]))
    }

    /// The form's fields: those shown first, then the rest under 更多. The configuration's
    /// and the device's are mixed by what they are about, not where they are kept.
    /// First is what an ordinary user changes; a new Tailscale endpoint on one's own control
    /// server (`ownServer`) starts with that.
    public static func layout(_ type: String, ownServer: Bool = false, catalog: Catalog) -> (primary: [String], more: [String]) {
        let own = (catalog.spec(type).map { ($0.primary + $0.more).map(\.name) } ?? [])
        let device = DeviceShape.identityFields(type, catalog: catalog)
        // Fields the form does not offer: the peers have their own section, `workers` does nothing.
        let hidden: Set<String> = ["peers", "workers"]
        let primary: [String] = switch type {
        case EndpointKind.tailscale where ownServer: ["control_url", "auth_key"]
        case EndpointKind.tailscale: ["hostname", "accept_routes"]
        case EndpointKind.wireguard: ["private_key", "address"]
        default: (catalog.spec(type)?.primary.map(\.name) ?? []) + device
        }
        let all = (own + device).filter { !hidden.contains($0) }
        let shownFirst = primary.filter(all.contains)
        // Of the rest, those with a purpose of their own before the technical ones.
        let next = ["hostname", "accept_routes", "exit_node", "advertise_exit_node", "advertise_routes", "control_url", "auth_key", "listen_port"]
        var seen = Set(shownFirst)
        let more = (next.filter(all.contains) + all).filter { seen.insert($0).inserted }
        return (shownFirst, more)
    }

    /// The field behind a name: the configuration's from the type's schema, the device's
    /// from the device schema.
    public static func field(_ name: String, type: String, catalog: Catalog) -> Catalog.Field? {
        if DeviceShape.identityFields(type, catalog: catalog).contains(name) { return catalog.deviceEndpointFields()[name] }
        return catalog.spec(type).flatMap { s in (s.primary + s.more).first { $0.name == name } }
    }

    /// What keeps the draft from being saved, or nil.
    public func problem(taken: Set<String>, isNew: Bool) -> String? {
        let trimmed = name.trimmingCharacters(in: .whitespaces)
        if trimmed.isEmpty { return L("要有名字") }
        if isNew && taken.contains(trimmed) { return L("名字「%@」已经有了", trimmed) }
        if Self.hasPeers(type) {
            if peers.isEmpty { return L("至少要有一个对端") }
            for (i, p) in peers.enumerated() {
                if p.publicKey == nil { return L("对端 %@ 缺公钥", i + 1) }
                if (p.value["allowed_ips"]?.arrayValue ?? []).isEmpty { return L("对端 %@ 缺允许的地址", i + 1) }
            }
        }
        return nil
    }
}

/// A wg-quick file (`[Interface]` and `[Peer]` sections), read into an endpoint: the keys
/// and addresses of this device, the peers for the configuration. Settings Rivulet has no
/// place for (DNS, routing tables, scripts) are named in `ignored`.
public struct WireGuardConf: Equatable, Sendable {
    public var privateKey: String?
    public var addresses: [String] = []
    public var listenPort: Int?
    public var mtu: Int?
    public var peers: [Peer] = []
    public var ignored: [String] = []

    public struct Peer: Equatable, Sendable {
        public var publicKey: String?
        public var preSharedKey: String?
        public var allowedIPs: [String] = []
        public var host: String?
        public var port: Int?
        public var keepalive: Int?
    }

    public enum ParseError: Error, Equatable {
        case notWireGuard
        case line(Int, String)
    }

    public static func parse(_ text: String) throws -> WireGuardConf {
        var conf = WireGuardConf()
        var section: String?
        var sawInterface = false
        for (i, raw) in text.components(separatedBy: .newlines).enumerated() {
            let line = raw.split(separator: "#", maxSplits: 1, omittingEmptySubsequences: false).first.map(String.init)?
                .trimmingCharacters(in: .whitespaces) ?? ""
            if line.isEmpty { continue }
            if line.hasPrefix("[") && line.hasSuffix("]") {
                section = line.dropFirst().dropLast().trimmingCharacters(in: .whitespaces).lowercased()
                if section == "interface" { sawInterface = true }
                if section == "peer" { conf.peers.append(Peer()) }
                continue
            }
            guard let eq = line.firstIndex(of: "=") else { throw ParseError.line(i + 1, raw) }
            let key = line[..<eq].trimmingCharacters(in: .whitespaces).lowercased()
            let value = line[line.index(after: eq)...].trimmingCharacters(in: .whitespaces)
            let list = value.split(separator: ",").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
            switch (section, key) {
            case ("interface", "privatekey"): conf.privateKey = value
            case ("interface", "address"): conf.addresses += list
            case ("interface", "listenport"): conf.listenPort = Int(value)
            case ("interface", "mtu"): conf.mtu = Int(value)
            case ("peer", "publickey"): conf.peers[conf.peers.count - 1].publicKey = value
            case ("peer", "presharedkey"): conf.peers[conf.peers.count - 1].preSharedKey = value
            case ("peer", "allowedips"): conf.peers[conf.peers.count - 1].allowedIPs += list
            case ("peer", "endpoint"):
                let (host, port) = Self.endpoint(value)
                conf.peers[conf.peers.count - 1].host = host
                conf.peers[conf.peers.count - 1].port = port
            case ("peer", "persistentkeepalive"):
                conf.peers[conf.peers.count - 1].keepalive = value.lowercased() == "off" ? nil : Int(value)
            case (nil, _): throw ParseError.line(i + 1, raw)
            default:
                let name = line[..<eq].trimmingCharacters(in: .whitespaces)
                if !conf.ignored.contains(name) { conf.ignored.append(name) }
            }
        }
        guard sawInterface || !conf.peers.isEmpty else { throw ParseError.notWireGuard }
        return conf
    }

    /// `host:port`, `[v6]:port`.
    static func endpoint(_ s: String) -> (String?, Int?) {
        if s.hasPrefix("["), let close = s.firstIndex(of: "]") {
            let host = String(s[s.index(after: s.startIndex)..<close])
            let rest = s[s.index(after: close)...]
            return (host, rest.hasPrefix(":") ? Int(rest.dropFirst()) : nil)
        }
        if let colon = s.lastIndex(of: ":"), s.firstIndex(of: ":") == colon {
            return (String(s[..<colon]), Int(s[s.index(after: colon)...]))
        }
        return (s.isEmpty ? nil : s, nil)
    }

    /// The endpoint the file describes, named `name`; `deviceFields` as the draft's.
    public func draft(name: String, deviceFields: [String]) -> EndpointDraft {
        var shared: [String: JSONValue] = [:]
        if let mtu { shared["mtu"] = .number(Double(mtu)) }
        var device: [String: JSONValue] = [:]
        if let privateKey { device["private_key"] = .string(privateKey) }
        if !addresses.isEmpty { device["address"] = .array(addresses.map(JSONValue.string)) }
        if let listenPort, listenPort != 0 { device["listen_port"] = .number(Double(listenPort)) }
        var draft = EndpointDraft(type: "wireguard", name: name, deviceFields: deviceFields, entry: .object(shared), identity: device)
        draft.peers = peers.enumerated().map { i, p in
            var v: [String: JSONValue] = [:]
            if let k = p.publicKey { v["public_key"] = .string(k) }
            if !p.allowedIPs.isEmpty { v["allowed_ips"] = .array(p.allowedIPs.map(JSONValue.string)) }
            if let h = p.host { v["address"] = .string(h) }
            if let port = p.port { v["port"] = .number(Double(port)) }
            if let k = p.keepalive, k > 0 { v["persistent_keepalive_interval"] = .string("\(k)s") }
            return EndpointDraft.Peer(id: i, value: v, preSharedKey: p.preSharedKey.map(JSONValue.string))
        }
        return draft
    }
}

/// WireGuard's keys: Curve25519, in base64.
public enum WireGuardKey {
    /// A new private key, as `wg genkey` makes.
    public static func generate() -> String {
        Curve25519.KeyAgreement.PrivateKey().rawRepresentation.base64EncodedString()
    }

    /// The public key of a private key, as `wg pubkey` gives; nil when it is not one.
    public static func publicKey(_ privateKey: String) -> String? {
        guard let raw = Data(base64Encoded: privateKey.trimmingCharacters(in: .whitespaces)), raw.count == 32,
            let key = try? Curve25519.KeyAgreement.PrivateKey(rawRepresentation: raw)
        else { return nil }
        return key.publicKey.rawRepresentation.base64EncodedString()
    }

    /// `cGVl…MDA=`: a key's start and end, enough to tell keys apart.
    public static func short(_ key: String) -> String {
        key.count <= 12 ? key : "\(key.prefix(4))…\(key.suffix(4))"
    }
}

/// One WireGuard endpoint as its page shows it, from what the kernel reports now: the
/// component's state, bound port and peers, the configuration's peers and this device's
/// settings.
public struct WireGuardView: Equatable, Sendable {
    /// What a WireGuard endpoint needs from this device before it works here.
    static let required = ["private_key", "address"]

    public var name: String
    /// The component's state (`running`, `stopped`, `unavailable`, or an error).
    public var state: String?
    /// The device's fields the endpoint needs here and lacks.
    public var missing: [String]
    public var addresses: [String]
    /// The listen port set here; nil picks one at random.
    public var listenPort: Int?
    /// The port the kernel's sockets are bound to now; nil through a detour or when not
    /// running.
    public var boundPort: Int?
    public var publicKey: String?
    public var peers: [Peer]
    /// What went through the endpoint, from the outbound statistics.
    public var uploaded: UInt64?
    public var downloaded: UInt64?
    public var activeFlows: UInt64?

    public struct Peer: Equatable, Sendable, Identifiable {
        public var publicKey: String
        public var host: String?
        public var port: Int?
        public var allowedIPs: [String]
        public var keepalive: Int?
        public var reserved: JSONValue?
        public var hasPreSharedKey: Bool
        /// What the kernel reports while the endpoint runs; nil otherwise.
        public var online: Bool?
        public var lastHandshakeMs: UInt64?
        public var received: UInt64?
        public var sent: UInt64?
        public var id: String { publicKey }

        /// `wg.example.com:51820`, or nil when the peer connects first.
        public var endpoint: String? {
            guard let host else { return nil }
            let h = host.contains(":") ? "[\(host)]" : host
            return port.map { "\(h):\($0)" } ?? h
        }
    }

    public init(component: ConfigSummary.Component, device: JSONValue, runtime: RuntimeState?, stats: Stats?) {
        name = component.name
        let reported = runtime?.components.first { $0.kind == "endpoint" && $0.name == component.name }
        state = reported?.status
        boundPort = reported?.listenPort.map(Int.init)
        let live = Dictionary((reported?.peers ?? []).map { ($0.publicKey, $0) }, uniquingKeysWith: { a, _ in a })
        let identity = DeviceShape.identity(component.name, in: device)
        missing = DeviceShape.missing(Self.required, identity: identity)
        addresses = (identity["address"]?.arrayValue ?? []).compactMap(\.stringValue)
        listenPort = DeviceShape.int(identity["listen_port"]).flatMap { $0 == 0 ? nil : $0 }
        publicKey = identity["private_key"]?.stringValue.flatMap(WireGuardKey.publicKey)
        let keys = identity["peers"]?.objectValue ?? [:]
        peers = (component.value["peers"]?.arrayValue ?? []).compactMap { p in
            guard let key = p["public_key"]?.stringValue else { return nil }
            let now = live[key]
            return Peer(
                publicKey: key, host: p["address"]?.stringValue, port: DeviceShape.int(p["port"]),
                allowedIPs: (p["allowed_ips"]?.arrayValue ?? []).compactMap(\.stringValue),
                keepalive: configMilliseconds(p["persistent_keepalive_interval"]?.stringValue).flatMap { $0 == 0 ? nil : Int(exactly: $0 / 1000) },
                reserved: p["reserved"],
                hasPreSharedKey: keys[key]?["pre_shared_key"]?.stringValue?.isEmpty == false,
                online: now?.online, lastHandshakeMs: now?.lastHandshakeMs,
                received: now?.rxBytes, sent: now?.txBytes)
        }
        // Left out while it carried nothing.
        let out = stats?.outbounds.first { $0.name == component.name }
        uploaded = out?.uploadedBytes ?? stats.map { _ in 0 }
        downloaded = out?.downloadedBytes ?? stats.map { _ in 0 }
        activeFlows = out?.activeFlows ?? stats.map { _ in 0 }
    }

    /// How many peers shook hands within a session's lifetime; nil until the kernel
    /// reports them.
    public var onlinePeers: Int? {
        peers.contains { $0.online != nil } ? peers.filter { $0.online == true }.count : nil
    }

    /// Whether it works on this device: running, or at least not held back here.
    public var works: Bool { missing.isEmpty && state != "unavailable" }

    /// The card's state in words.
    public var stateText: String {
        if !works { return TextTable.text(.reason, "config.device_identity_missing") }
        switch state {
        case "running"?: return TextTable.text(.word, "tailscale_state.running")
        case "stopped"?: return L("已停止")
        case "draining"?: return L("正在停止")
        case nil: return L("未启动")
        default: return L("出错")
        }
    }

    /// An error the kernel reported, when the state is one.
    public var error: String? {
        guard let state, !["running", "stopped", "draining", "unavailable"].contains(state) else { return nil }
        return state
    }
}
