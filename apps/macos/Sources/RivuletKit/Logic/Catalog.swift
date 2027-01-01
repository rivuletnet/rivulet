import Foundation
import RivuletControl

/// Node, group and endpoint types as the kernel's configuration schema describes them:
/// display names, roles, the server field, secrets, which fields come first. The app has
/// no code of its own per protocol; a type the kernel adds shows up here. The same
/// reading as the panel (`panel/src/lib/catalog.ts`).
public struct Catalog: Equatable, Sendable {
    /// How interfaces treat a type (`x-rivulet-role`).
    public enum Role: String, Sendable, CaseIterable {
        case node, group, direct, block, endpoint
    }

    public struct Field: Equatable, Sendable, Identifiable {
        public var name: String
        /// The label (`title`), else the field's name.
        public var title: String
        public var description: String
        public var required: Bool
        /// A password or key, masked (`x-rivulet-secret`).
        public var secret: Bool
        /// Names a node, group or endpoint (`x-rivulet-reference`).
        public var reference: Bool
        /// The field's schema, `$ref`s resolved, for nested settings.
        public var schema: JSONValue
        public var id: String { name }
    }

    public struct TypeSpec: Equatable, Sendable {
        /// The schema definition the type comes from; each is a section of the profile.
        public enum Kind: String, Sendable, CaseIterable {
            case node, group, endpoint
            /// The profile section holding components of this kind.
            public var section: String { rawValue + "s" }
        }
        public var kind: Kind
        public var type: String
        public var title: String
        public var description: String
        public var role: Role
        /// The display name over TLS (`x-rivulet-tls-title`), like `HTTPS`.
        public var tlsTitle: String?
        /// The field holding a node's `host:port` address.
        public var server: String?
        /// Fields shown first, in order (`x-rivulet-primary`, required ones included).
        public var primary: [Field]
        /// Every other field but `type` and `name`.
        public var more: [Field]
        /// Whether the type has the field.
        public func has(_ name: String) -> Bool { (primary + more).contains { $0.name == name } }
        /// Position in the schema, for listing types in its order.
        public var order: Int
    }

    let root: JSONValue
    let language: RivuletLanguage
    public private(set) var types: [String: TypeSpec] = [:]

    /// A catalog that knows no types, until the schema arrives.
    public static let empty = Catalog(schema: .null)

    public var isEmpty: Bool { types.isEmpty }

    /// Older services always create a selector and reject the create_group key.
    public func supportsUngroupedSource(remote: Bool) -> Bool {
        let variants = root["$defs"]?["subscription"]?["oneOf"]?.arrayValue ?? []
        return variants.contains { variant in
            let fields = resolve(variant)["properties"]
            return fields?["type"]?["const"]?.stringValue == (remote ? "remote" : "local")
                && fields?["create_group"] != nil
        }
    }

    public init(schema: JSONValue, language: RivuletLanguage = .current) {
        self.language = language
        root = schema
        var order = 0
        for kind in TypeSpec.Kind.allCases {
            for branch in schema["$defs"]?[kind.rawValue]?["oneOf"]?.arrayValue ?? [] {
                guard var spec = typeSpec(kind, resolve(branch)) else { continue }
                // Sections share names, not types; the first definition wins.
                if types[spec.type] != nil { continue }
                spec.order = order
                order += 1
                types[spec.type] = spec
            }
        }
    }

    /// Follows `$ref` to the definition it names, keeping sibling keywords.
    func resolve(_ s: JSONValue) -> JSONValue {
        var cur = s
        for _ in 0..<16 {
            guard case .object(var o) = cur, let ref = o["$ref"]?.stringValue, ref.hasPrefix("#/") else { return cur }
            var target: JSONValue? = root
            for seg in ref.dropFirst(2).split(separator: "/") { target = target?[String(seg)] }
            o["$ref"] = nil
            if o.isEmpty {
                cur = target ?? .bool(true)
            } else if case .object(let t)? = target {
                cur = .object(t.merging(o) { _, own in own })
            } else {
                cur = .object(o)
            }
        }
        return cur
    }

    func typeSpec(_ kind: TypeSpec.Kind, _ b: JSONValue) -> TypeSpec? {
        guard let type = resolve(b["properties"]?["type"] ?? .null)["const"]?.stringValue else { return nil }
        let fields = self.fields(of: b)
        let byName = Dictionary(uniqueKeysWithValues: fields.map { ($0.name, $0) })
        var primary = (b["x-rivulet-primary"]?.arrayValue ?? []).compactMap { $0.stringValue.flatMap { byName[$0] } }
        // Required fields belong up front even if the schema forgot to say so.
        for f in fields where f.required && f.name != "type" && f.name != "name" && !primary.contains(where: { $0.name == f.name }) {
            primary.append(f)
        }
        let more = fields.filter { f in f.name != "type" && f.name != "name" && !primary.contains { $0.name == f.name } }
        let props = b["properties"]
        func field(_ key: String) -> String? {
            guard let name = b[key]?.stringValue, props?[name] != nil else { return nil }
            return name
        }
        let fallback: Role = switch kind {
        case .node: .node
        case .group: .group
        case .endpoint: .endpoint
        }
        let role = b["x-rivulet-role"]?.stringValue.flatMap(Role.init(rawValue:)) ?? fallback
        let title = b["title"]?.stringValue.map(language.schemaLabel) ?? ""
        return TypeSpec(
            kind: kind, type: type, title: title.isEmpty ? type : title, description: b["description"]?.stringValue.map(language.schemaLabel) ?? "",
            role: role, tlsTitle: b["x-rivulet-tls-title"]?.stringValue, server: field("x-rivulet-server"), primary: primary, more: more, order: 0)
    }

    /// Whether a field's schema allows one value only (`const`, or an `enum` of one, null
    /// being the field left out), like `tls.enabled` of a protocol that always uses TLS:
    /// nothing to choose, so no form shows it.
    public static func single(_ schema: JSONValue) -> Bool {
        schema["const"] != nil || schema["enum"]?.arrayValue.map { $0.filter { $0 != .null }.count == 1 } == true
    }

    /// The fields of an object schema, by name (the schema lists them in that order); a
    /// field with one valid value is left out, `type` aside.
    public func fields(of s: JSONValue) -> [Field] {
        let r = resolve(s)
        guard case .object(let props)? = r["properties"] else { return [] }
        let required = Set((r["required"]?.arrayValue ?? []).compactMap(\.stringValue))
        return props.keys.sorted().filter { $0 == "type" || !Self.single(resolve(props[$0]!)) }.map { name in
            let own = props[name]!
            let rp = resolve(own)
            func text(_ key: String) -> String? {
                (own[key]?.stringValue ?? rp[key]?.stringValue).map(language.schemaLabel)
            }
            return Field(
                name: name, title: text("title") ?? name, description: text("description") ?? "",
                required: required.contains(name),
                secret: own["x-rivulet-secret"] == .bool(true) || rp["x-rivulet-secret"] == .bool(true),
                reference: own["x-rivulet-reference"]?.stringValue == "outbound" || rp["x-rivulet-reference"]?.stringValue == "outbound",
                schema: rp)
        }
    }

    /// The fields of a nested settings object (`tls`, `multiplex`), its primary ones
    /// first; none for other fields.
    public func subfields(_ f: Field) -> [Field] {
        let r = resolve(f.schema)
        guard r["properties"] != nil else { return [] }
        let first = (r["x-rivulet-primary"]?.arrayValue ?? []).compactMap(\.stringValue)
        let rank = { (n: String) in first.firstIndex(of: n) ?? first.count }
        return fields(of: r).enumerated().sorted { (rank($0.element.name), $0.offset) < (rank($1.element.name), $1.offset) }.map(\.element)
    }

    public func spec(_ type: String) -> TypeSpec? { types[type] }

    /// What a type is for interfaces; a type the schema does not know is treated as a node.
    public func role(_ type: String) -> Role { types[type]?.role ?? .node }

    /// The type's display name, or the type itself when the schema has none.
    public func label(_ type: String) -> String { types[type]?.title ?? type }

    /// A component's display name: its type's, or the one over TLS when it has TLS on.
    public func label(of o: JSONValue) -> String {
        let type = o["type"]?.stringValue ?? ""
        if let t = types[type]?.tlsTitle, o["tls"]?["enabled"] == .bool(true) { return t }
        return label(type)
    }

    /// Types with this role, in the schema's order.
    public func ofRole(_ role: Role) -> [TypeSpec] {
        types.values.filter { $0.role == role }.sorted { $0.order < $1.order }
    }

    /// The host of a node (an IPv6 address without brackets), or nil.
    public func host(_ o: JSONValue) -> String? {
        guard let address = address(o) else { return nil }
        let host = HostPort.split(address).host
        return host.isEmpty ? nil : host
    }

    /// A node's `server` as written: `host:port`, `[IPv6]:port`, or the host alone when the
    /// protocol has a standard port; nil without one.
    public func address(_ o: JSONValue) -> String? {
        guard let spec = types[o["type"]?.stringValue ?? ""], let server = spec.server,
            let address = o[server]?.stringValue, !address.isEmpty
        else { return nil }
        return address
    }
}
