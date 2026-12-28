// Generates Sources/RivuletControl/Schema.gen.swift and Sources/RivuletControlBase/Schema.gen.swift
// from the control protocol schema (crates/control/schema/control.json). The base file holds
// the attention items and every type they reference, which the iOS network extension
// links without the rest of the protocol.
//
//   swift run rivulet-schema-gen          write the file
//   swift run rivulet-schema-gen --check  fail when the file is out of date
//
// The generator understands exactly the JSON Schema constructs the daemon emits and
// stops with an error on anything else, so a schema change that needs a new mapping
// is noticed instead of silently becoming `JSONValue`.
import CryptoKit
import Foundation

typealias Obj = [String: Any]

struct GenError: Error, CustomStringConvertible {
    let description: String
    init(_ d: String) { description = d }
}

let packageRoot = URL(fileURLWithPath: #filePath)
    .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
let schemaURL = packageRoot.appending(path: "../../crates/control/schema/control.json").standardized
let outURL = packageRoot.appending(path: "Sources/RivuletControl/Schema.gen.swift")
let baseURL = packageRoot.appending(path: "Sources/RivuletControlBase/Schema.gen.swift")

/// The definitions RivuletControlBase starts from; it holds them and what they reference.
let baseRoots = ["AttentionItem", "AttentionResolution"]

// MARK: - Names

let swiftKeywords: Set<String> = [
    "associatedtype", "class", "deinit", "enum", "extension", "fileprivate", "func", "import", "init",
    "inout", "internal", "let", "open", "operator", "private", "protocol", "public", "rethrows",
    "static", "struct", "subscript", "typealias", "var", "break", "case", "continue", "default",
    "defer", "do", "else", "fallthrough", "for", "guard", "if", "in", "repeat", "return", "switch",
    "where", "while", "as", "Any", "catch", "false", "is", "nil", "super", "self", "Self", "throw",
    "throws", "true", "try", "Type", "Protocol",
]

/// `quarter_hour` → `quarterHour`, `daemon.info` → `daemonInfo`.
func camel(_ raw: String) -> String {
    let parts = raw.split(whereSeparator: { $0 == "_" || $0 == "." || $0 == "-" }).map(String.init)
    guard let first = parts.first else { return raw }
    return first + parts.dropFirst().map { $0.prefix(1).uppercased() + $0.dropFirst() }.joined()
}

func ident(_ raw: String) -> String {
    let name = camel(raw)
    return swiftKeywords.contains(name) ? "`\(name)`" : name
}

/// The identifier without backticks, for use inside other names.
func bare(_ raw: String) -> String { camel(raw) }

func upperFirst(_ s: String) -> String { s.prefix(1).uppercased() + s.dropFirst() }

func literal(_ s: String) -> String {
    var out = "\""
    for ch in s.unicodeScalars {
        switch ch {
        case "\"": out += "\\\""
        case "\\": out += "\\\\"
        case "\n": out += "\\n"
        default: out.unicodeScalars.append(ch)
        }
    }
    return out + "\""
}

func doc(_ text: Any?, _ indent: String) -> String {
    guard let text = text as? String, !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    else { return "" }
    return text.split(separator: "\n", omittingEmptySubsequences: false)
        .map { $0.isEmpty ? "\(indent)///\n" : "\(indent)/// \($0)\n" }.joined()
}

// MARK: - Schema helpers

func isNull(_ s: Any) -> Bool { (s as? Obj)?["type"] as? String == "null" }

/// Whether the schema accepts any JSON value (`true`, or `{}` with only annotations).
func isAny(_ s: Any) -> Bool {
    if let b = s as? Bool { return b }
    guard let o = s as? Obj else { return false }
    return o.keys.allSatisfy { $0 == "description" || $0 == "default" }
}

typealias StringCase = (value: String, doc: Any?, staticValue: Bool)

/// String constants of an enum-like schema: `enum: [...]` or `oneOf` of `const`s.
func stringCases(_ s: Obj) -> [StringCase]? {
    if let values = s["enum"] as? [Any] {
        let strings = values.compactMap { $0 as? String }
        return strings.count == values.count ? strings.map { ($0, nil, false) } : nil
    }
    if let variants = s["oneOf"] as? [Obj], !variants.isEmpty {
        var out: [StringCase] = []
        for v in variants {
            guard let c = v["const"] as? String else { return nil }
            out.append((c, v["description"], v["x-swift-static-value"] as? Bool == true))
        }
        return out
    }
    return nil
}

struct Field {
    let json: String
    let swiftType: String  // without the optional marker
    let optional: Bool
    let defaultValue: String?  // a Swift expression, for non-optional fields with a default
    let doc: Any?
    var required: Bool
}

final class Generator {
    let defs: [String: Obj]
    let methods: [Obj]
    let schemaHash: String
    var out = ""

    init(schema: Obj, schemaHash: String) throws {
        guard let defs = schema["$defs"] as? [String: Obj], let methods = schema["x-methods"] as? [Obj]
        else { throw GenError("schema has no $defs or x-methods") }
        self.defs = defs
        self.methods = methods
        self.schemaHash = schemaHash
    }

    func refName(_ ref: String) -> String { String(ref.split(separator: "/").last!) }

    /// The Swift type of a property or item schema, and whether it may be null.
    func type(_ s: Any, at path: String) throws -> (String, Bool) {
        if isAny(s) { return ("JSONValue", false) }
        guard let o = s as? Obj else { throw GenError("\(path): unsupported schema \(s)") }
        if let ref = o["$ref"] as? String { return (refName(ref), false) }
        if let any = o["anyOf"] as? [Any] {
            let nonNull = any.filter { !isNull($0) }
            guard nonNull.count == 1, any.count == 2 else { throw GenError("\(path): unsupported anyOf") }
            let (t, _) = try type(nonNull[0], at: path)
            return (t, true)
        }
        if let types = o["type"] as? [String] {
            let nonNull = types.filter { $0 != "null" }
            guard nonNull.count == 1, types.count == 2 else { throw GenError("\(path): unsupported type list") }
            var single = o
            single["type"] = nonNull[0]
            let (t, _) = try type(single, at: path)
            return (t, true)
        }
        switch o["type"] as? String {
        case "string":
            guard o["enum"] == nil, o["const"] == nil else { throw GenError("\(path): inline enum") }
            return ("String", false)
        case "boolean": return ("Bool", false)
        case "number": return ("Double", false)
        case "integer":
            switch o["format"] as? String {
            case "uint64": return ("UInt64", false)
            case "uint32": return ("UInt32", false)
            case "uint16": return ("UInt16", false)
            case "uint8": return ("UInt8", false)
            case "uint": return ("UInt", false)
            case "int64": return ("Int64", false)
            case "int32": return ("Int32", false)
            case "int16": return ("Int16", false)
            case nil, "int": return ("Int", false)
            case let f?: throw GenError("\(path): unknown integer format \(f)")
            }
        case "array":
            let (t, nullable) = try type(o["items"] ?? true, at: path + "[]")
            return ("[\(t)\(nullable ? "?" : "")]", false)
        case "object":
            if (o["properties"] as? Obj)?.isEmpty == false {
                throw GenError("\(path): inline object with properties")
            }
            if let extra = o["additionalProperties"], !(extra is Bool) {
                let (t, nullable) = try type(extra, at: path + "{}")
                return ("[String: \(t)\(nullable ? "?" : "")]", false)
            }
            return ("JSONValue", false)
        default:
            throw GenError("\(path): unsupported schema \(o)")
        }
    }

    /// A Swift expression for a property's default, when it can be non-optional.
    func defaultExpression(_ value: Any, type t: String) -> String? {
        if t.hasPrefix("[String:"), let d = value as? Obj, d.isEmpty { return "[:]" }
        if t.hasPrefix("["), let a = value as? [Any], a.isEmpty { return "[]" }
        if t == "Bool", let b = value as? Bool { return b ? "true" : "false" }
        if t == "String", let s = value as? String { return literal(s) }
        if ["UInt64", "UInt32", "UInt16", "UInt8", "UInt", "Int64", "Int32", "Int16", "Int"].contains(t),
            let n = value as? NSNumber, CFGetTypeID(n) != CFBooleanGetTypeID()
        {
            return n.stringValue
        }
        if let def = defs[t], let cases = stringCases(def), let s = value as? String,
            cases.contains(where: { $0.value == s })
        {
            return "." + ident(s)
        }
        return nil
    }

    func fields(_ s: Obj, at path: String) throws -> [Field] {
        let props = (s["properties"] as? Obj) ?? [:]
        let required = Set((s["required"] as? [String]) ?? [])
        var out: [Field] = []
        for name in props.keys.sorted() {
            let p = props[name]!
            var (t, nullable) = try type(p, at: "\(path).\(name)")
            var def: String?
            if !required.contains(name) && !nullable {
                if let d = (p as? Obj)?["default"], !(d is NSNull) {
                    def = defaultExpression(d, type: t)
                }
                if def == nil { nullable = true }
            }
            if t == "JSONValue" && !required.contains(name) { nullable = true; def = nil }
            out.append(
                Field(
                    json: name, swiftType: t, optional: nullable, defaultValue: def,
                    doc: (p as? Obj)?["description"], required: required.contains(name)))
        }
        return out
    }

    // MARK: Emitters

    func emitStringEnum(_ name: String, _ def: Obj, _ values: [StringCase]) {
        // Keep exhaustive switches source compatible when a wire value is added.
        let cases = values.filter { !$0.staticValue }
        out += doc(def["description"], "")
        out += "public enum \(name): RawRepresentable, Codable, Hashable, Sendable {\n"
        for c in cases {
            out += doc(c.doc, "    ")
            out += "    case \(ident(c.value))\n"
        }
        out += "    /// A value this version of the app does not know.\n"
        out += "    case unknown(String)\n\n"
        for value in values where value.staticValue {
            out += doc(value.doc, "    ")
            out += "    public static let \(ident(value.value)): Self = .unknown(\(literal(value.value)))\n\n"
        }
        out += "    public static let knownCases: [\(name)] = [\(values.map { "." + ident($0.value) }.joined(separator: ", "))]\n\n"
        out += "    public init(rawValue: String) {\n        switch rawValue {\n"
        for c in cases { out += "        case \(literal(c.value)): self = .\(ident(c.value))\n" }
        out += "        default: self = .unknown(rawValue)\n        }\n    }\n\n"
        out += "    public var rawValue: String {\n        switch self {\n"
        for c in cases { out += "        case .\(ident(c.value)): \(literal(c.value))\n" }
        out += "        case .unknown(let value): value\n        }\n    }\n\n"
        out += "    public init(from decoder: any Decoder) throws {\n"
        out += "        self.init(rawValue: try decoder.singleValueContainer().decode(String.self))\n    }\n\n"
        out += "    public func encode(to encoder: any Encoder) throws {\n"
        out += "        var container = encoder.singleValueContainer()\n        try container.encode(rawValue)\n    }\n"
        out += "}\n\n"
    }

    func fieldDecl(_ f: Field) -> String { "\(f.swiftType)\(f.optional ? "?" : "")" }

    func emitCodingKeys(_ keys: [String], _ indent: String) {
        if keys.isEmpty {
            out += "\(indent)private enum CodingKeys: CodingKey {}\n"
            return
        }
        out += "\(indent)private enum CodingKeys: String, CodingKey {\n"
        for k in keys {
            let id = ident(k)
            out += bare(k) == k ? "\(indent)    case \(id)\n" : "\(indent)    case \(id) = \(literal(k))\n"
        }
        out += "\(indent)}\n"
    }

    func decodeLine(_ f: Field, _ indent: String) -> String {
        let key = "." + ident(f.json)
        let target = "self.\(bare(f.json))"
        if let d = f.defaultValue {
            return "\(indent)\(target) = try container.decodeIfPresent(\(f.swiftType).self, forKey: \(key)) ?? \(d)\n"
        }
        if f.optional {
            return "\(indent)\(target) = try container.decodeIfPresent(\(f.swiftType).self, forKey: \(key))\n"
        }
        return "\(indent)\(target) = try container.decode(\(f.swiftType).self, forKey: \(key))\n"
    }

    func encodeLine(_ f: Field, _ indent: String) -> String {
        let key = "." + ident(f.json)
        let value = "self.\(bare(f.json))"
        // Required but nullable fields are sent as `null`; other optionals are omitted.
        if f.optional && !f.required {
            return "\(indent)try container.encodeIfPresent(\(value), forKey: \(key))\n"
        }
        return "\(indent)try container.encode(\(value), forKey: \(key))\n"
    }

    func refersBack(_ type: String, to target: String, visited: Set<String>) -> Bool {
        if type == target { return true }
        guard !visited.contains(type), let def = defs[type] else { return false }
        return storedRefs(def).contains { refersBack($0, to: target, visited: visited.union([type])) }
    }

    /// The definitions a schema stores by value: its fields' and its variants' (such as
    /// an event's payloads), but not through arrays or maps, which already hold theirs
    /// out of line.
    func storedRefs(_ schema: Any) -> [String] {
        if let list = schema as? [Any] { return list.flatMap(storedRefs) }
        guard let object = schema as? [String: Any] else { return [] }
        var out: [String] = []
        for (key, value) in object {
            if key == "$ref", let ref = value as? String {
                out.append(String(ref.split(separator: "/").last ?? ""))
            } else if key != "items" && key != "additionalProperties" {
                out += storedRefs(value)
            }
        }
        return out
    }

    /// A struct of `fields`, plus optionally one extra stored property decoded from the same
    /// container (`extra`: declaration, init parameter, decode and encode code).
    func emitStruct(
        _ name: String, _ description: Any?, _ fields: [Field],
        extraKeys: [String] = [],
        extra: (decl: String, param: String, assign: String, decode: String, encode: String)? = nil,
        nested: String = ""
    ) {
        out += doc(description, "")
        out += "public struct \(name): Codable, Hashable, Sendable {\n"
        if let extra { out += extra.decl }
        for f in fields {
            out += doc(f.doc, "    ")
            // Break a cycle of directly stored optional structs (such as DNS
            // groups and their fallback) while preserving the public wire type.
            if f.optional, refersBack(f.swiftType, to: name, visited: []) {
                out += "    @Indirect\n"
            }
            out += "    public var \(ident(f.json)): \(fieldDecl(f))\n"
        }
        out += "\n"
        // Memberwise initializer.
        var params: [String] = []
        if let extra { params.append(extra.param) }
        for f in fields {
            var p = "\(ident(f.json)): \(fieldDecl(f))"
            if let d = f.defaultValue { p += " = \(d)" } else if f.optional { p += " = nil" }
            params.append(p)
        }
        out += "    public init(\(params.joined(separator: ", "))) {\n"
        if let extra { out += extra.assign }
        for f in fields { out += "        self.\(bare(f.json)) = \(ident(f.json))\n" }
        out += "    }\n\n"
        emitCodingKeys(fields.map(\.json) + extraKeys, "    ")
        out += "\n    public init(from decoder: any Decoder) throws {\n"
        if fields.isEmpty && extra == nil {
            out += "        _ = try decoder.container(keyedBy: CodingKeys.self)\n"
        } else {
            out += "        let container = try decoder.container(keyedBy: CodingKeys.self)\n"
        }
        if let extra { out += extra.decode }
        for f in fields { out += decodeLine(f, "        ") }
        out += "    }\n\n"
        out += "    public func encode(to encoder: any Encoder) throws {\n"
        if fields.isEmpty && extra == nil {
            out += "        _ = encoder.container(keyedBy: CodingKeys.self)\n"
        } else {
            out += "        var container = encoder.container(keyedBy: CodingKeys.self)\n"
        }
        if let extra { out += extra.encode }
        for f in fields { out += encodeLine(f, "        ") }
        out += "    }\n"
        out += nested
        out += "}\n\n"
    }

    /// `oneOf` of objects that differ in which single key they carry, such as
    /// `{"event": …}` or `{"lost": …}`.
    func keyedVariants(_ def: Obj, at path: String) throws -> [(key: String, type: String, doc: Any?)]? {
        guard let variants = def["oneOf"] as? [Obj] else { return nil }
        var out: [(String, String, Any?)] = []
        for v in variants {
            guard let props = v["properties"] as? Obj, props.count == 1,
                let req = v["required"] as? [String], req.count == 1, props[req[0]] != nil
            else { return nil }
            // A lone constant is a tag (`{"kind": "x"}`), not a key carrying a value.
            if (props[req[0]] as? Obj)?["const"] is String { return nil }
            let (t, nullable) = try type(props[req[0]]!, at: "\(path).\(req[0])")
            out.append((req[0], t + (nullable ? "?" : ""), v["description"] ?? (props[req[0]] as? Obj)?["description"]))
        }
        guard Set(out.map(\.0)).count == out.count else { return nil }
        return out
    }

    func keyedEnumBody(_ name: String, _ variants: [(key: String, type: String, doc: Any?)], _ indent: String)
        -> String
    {
        var s = ""
        for v in variants {
            s += doc(v.doc, indent + "    ")
            s += "\(indent)    case \(ident(v.key))(\(v.type))\n"
        }
        return s
    }

    func keyedDecode(_ enumName: String, _ variants: [(key: String, type: String, doc: Any?)], assignTo target: String,
                     _ indent: String) -> String
    {
        var s = ""
        for (i, v) in variants.enumerated() {
            let kw = i == 0 ? "if" : "} else if"
            s += "\(indent)\(kw) container.contains(.\(ident(v.key))) {\n"
            s += "\(indent)    \(target) = .\(ident(v.key))(try container.decode(\(v.type).self, forKey: .\(ident(v.key))))\n"
        }
        s += "\(indent)} else {\n"
        s += "\(indent)    throw DecodingError.dataCorrupted(.init(codingPath: decoder.codingPath, debugDescription: \(literal("none of the \(enumName) variants"))))\n"
        s += "\(indent)}\n"
        return s
    }

    func keyedEncode(_ variants: [(key: String, type: String, doc: Any?)], value: String, _ indent: String) -> String {
        var s = "\(indent)switch \(value) {\n"
        for v in variants {
            s += "\(indent)case .\(ident(v.key))(let value): try container.encode(value, forKey: .\(ident(v.key)))\n"
        }
        return s + "\(indent)}\n"
    }

    /// `oneOf` of objects told apart by a constant property (`kind`), each with the same
    /// content property (`data`).
    func taggedVariants(_ def: Obj, at path: String) throws
        -> (tag: String, content: String, cases: [(value: String, type: String, doc: Any?)])?
    {
        guard let variants = def["oneOf"] as? [Obj], !variants.isEmpty else { return nil }
        var tagKey: String?
        var contentKey: String?
        var cases: [(String, String, Any?)] = []
        for v in variants {
            guard let props = v["properties"] as? Obj, props.count == 2 else { return nil }
            guard let tk = props.first(where: { ($0.value as? Obj)?["const"] is String })?.key else { return nil }
            let ck = props.keys.first { $0 != tk }!
            if tagKey == nil { tagKey = tk; contentKey = ck }
            guard tk == tagKey, ck == contentKey else { return nil }
            let (t, nullable) = try type(props[ck]!, at: "\(path).\(ck)")
            cases.append((((props[tk] as! Obj)["const"] as! String), t + (nullable ? "?" : ""), v["description"]))
        }
        return (tagKey!, contentKey!, cases)
    }

    func emitDef(_ name: String, _ def: Obj) throws {
        if let cases = stringCases(def) {
            emitStringEnum(name, def, cases)
            return
        }
        let shared = try fields(def, at: name)
        if def["oneOf"] != nil {
            if let variants = try keyedVariants(def, at: name) {
                if shared.isEmpty {
                    emitKeyedEnum(name, def, variants)
                } else {
                    let decl = "    /// Which of the alternative forms this is.\n    public var variant: Variant\n"
                    let nested = "\n    public enum Variant: Hashable, Sendable {\n"
                        + keyedEnumBody("Variant", variants, "    ") + "    }\n"
                    emitStruct(
                        name, def["description"], shared, extraKeys: variants.map(\.key),
                        extra: (
                            decl, "variant: Variant", "        self.variant = variant\n",
                            keyedDecode(name, variants, assignTo: "self.variant", "        "),
                            keyedEncode(variants, value: "variant", "        ")
                        ), nested: nested)
                }
                return
            }
            if let tagged = try taggedVariants(def, at: name) {
                emitTagged(name, def, shared, tagged)
                return
            }
            if shared.isEmpty, let tagged = internallyTagged(def) {
                try emitInternallyTagged(name, def, tagged)
                return
            }
            throw GenError("\(name): unsupported oneOf")
        }
        if def["anyOf"] != nil || def["allOf"] != nil { throw GenError("\(name): unsupported anyOf/allOf") }
        let isObject = def["type"] as? String == "object" || def["properties"] != nil
        guard isObject else { throw GenError("\(name): unsupported definition") }
        if (def["properties"] as? Obj)?.isEmpty ?? true, let extra = def["additionalProperties"], !(extra is Bool) {
            let (t, _) = try type(def, at: name)
            out += doc(def["description"], "")
            out += "public typealias \(name) = \(t)\n\n"
            return
        }
        emitStruct(name, def["description"], shared)
    }

    /// `oneOf` of objects told apart by a constant property (`kind`), each with its own
    /// fields beside it, possibly none.
    func internallyTagged(_ def: Obj) -> (tag: String, cases: [(value: String, def: Obj)])? {
        guard let variants = def["oneOf"] as? [Obj], !variants.isEmpty else { return nil }
        var tagKey: String?
        var cases: [(String, Obj)] = []
        for v in variants {
            guard let props = v["properties"] as? Obj else { return nil }
            let tags = props.filter { ($0.value as? Obj)?["const"] is String }
            guard tags.count == 1, let (tk, t) = tags.first else { return nil }
            if tagKey == nil { tagKey = tk }
            guard tk == tagKey, ((v["required"] as? [String]) ?? []).contains(tk) else { return nil }
            cases.append(((t as! Obj)["const"] as! String, v))
        }
        guard let tagKey, Set(cases.map(\.0)).count == cases.count else { return nil }
        return (tagKey, cases)
    }

    /// An enum with one case per kind, each carrying a struct of the kind's own fields.
    func emitInternallyTagged(_ name: String, _ def: Obj, _ tagged: (tag: String, cases: [(value: String, def: Obj)])) throws {
        let tag = ident(tagged.tag)
        var cases: [(value: String, type: String, fields: [Field], doc: Any?)] = []
        for (value, v) in tagged.cases {
            var own = v
            own["properties"] = ((v["properties"] as? Obj) ?? [:]).filter { $0.key != tagged.tag }
            let type = upperFirst(camel(value))
            cases.append((value, type, try fields(own, at: "\(name).\(type)"), v["description"]))
        }
        guard !cases.contains(where: { ["Unknown", "TagKeys"].contains($0.type) }),
              Set(cases.map(\.type)).count == cases.count
        else { throw GenError("\(name): variant names collide") }
        out += doc(def["description"], "")
        out += "public enum \(name): Codable, Hashable, Sendable {\n"
        for c in cases {
            out += doc(c.doc, "    ")
            out += c.fields.isEmpty ? "    case \(ident(c.value))\n" : "    case \(ident(c.value))(\(c.type))\n"
        }
        out += "    /// A kind this version of the app does not know, as sent.\n"
        out += "    case unknown(\(tag): String, raw: JSONValue)\n\n"
        out += "    /// The `\(tagged.tag)` this value is sent with.\n"
        out += "    public var \(tag): String {\n        switch self {\n"
        for c in cases { out += "        case .\(ident(c.value)): \(literal(c.value))\n" }
        out += "        case .unknown(let value, _): value\n        }\n    }\n\n"
        out += "    private enum TagKeys: String, CodingKey {\n        case \(tag) = \(literal(tagged.tag))\n    }\n\n"
        out += "    public init(from decoder: any Decoder) throws {\n"
        out += "        switch try decoder.container(keyedBy: TagKeys.self).decode(String.self, forKey: .\(tag)) {\n"
        for c in cases {
            out += c.fields.isEmpty
                ? "        case \(literal(c.value)): self = .\(ident(c.value))\n"
                : "        case \(literal(c.value)): self = .\(ident(c.value))(try \(c.type)(from: decoder))\n"
        }
        out += "        case let other: self = .unknown(\(tag): other, raw: try JSONValue(from: decoder))\n        }\n    }\n\n"
        out += "    public func encode(to encoder: any Encoder) throws {\n"
        out += "        if case .unknown(_, let raw) = self {\n            try raw.encode(to: encoder)\n            return\n        }\n"
        out += "        var container = encoder.container(keyedBy: TagKeys.self)\n"
        out += "        try container.encode(\(tag), forKey: .\(tag))\n"
        out += "        switch self {\n"
        for c in cases where !c.fields.isEmpty { out += "        case .\(ident(c.value))(let value): try value.encode(to: encoder)\n" }
        out += "        default: break\n        }\n    }\n"
        // The kinds' own fields, as structs nested in the enum.
        for c in cases where !c.fields.isEmpty {
            let saved = out
            out = ""
            emitStruct(c.type, c.doc, c.fields)
            let body = out
            out = saved
            out += "\n" + body.split(separator: "\n", omittingEmptySubsequences: false).dropLast(2)
                .map { $0.isEmpty ? "" : "    " + $0 }.joined(separator: "\n") + "\n"
        }
        out += "}\n\n"
    }

    func emitKeyedEnum(_ name: String, _ def: Obj, _ variants: [(key: String, type: String, doc: Any?)]) {
        out += doc(def["description"], "")
        out += "public enum \(name): Codable, Hashable, Sendable {\n"
        out += keyedEnumBody(name, variants, "")
        out += "\n"
        emitCodingKeys(variants.map(\.key), "    ")
        out += "\n    public init(from decoder: any Decoder) throws {\n"
        out += "        let container = try decoder.container(keyedBy: CodingKeys.self)\n"
        out += keyedDecode(name, variants, assignTo: "self", "        ")
        out += "    }\n\n"
        out += "    public func encode(to encoder: any Encoder) throws {\n"
        out += "        var container = encoder.container(keyedBy: CodingKeys.self)\n"
        out += keyedEncode(variants, value: "self", "        ")
        out += "    }\n}\n\n"
    }

    func emitTagged(
        _ name: String, _ def: Obj, _ shared: [Field],
        _ tagged: (tag: String, content: String, cases: [(value: String, type: String, doc: Any?)])
    ) {
        let tag = ident(tagged.tag)
        let content = ident(tagged.content)
        var nested = "\n    public enum Payload: Hashable, Sendable {\n"
        for c in tagged.cases {
            nested += doc(c.doc, "        ")
            nested += "        case \(ident(c.value))(\(c.type))\n"
        }
        nested += "        /// A kind this version of the app does not know.\n"
        nested += "        case unknown(\(tag): String, \(content): JSONValue)\n\n"
        nested += "        /// The `\(tagged.tag)` this payload is sent with.\n"
        nested += "        public var \(tag): String {\n            switch self {\n"
        for c in tagged.cases { nested += "            case .\(ident(c.value)): \(literal(c.value))\n" }
        nested += "            case .unknown(let value, _): value\n            }\n        }\n    }\n"

        var decode = "        switch try container.decode(String.self, forKey: .\(tag)) {\n"
        for c in tagged.cases {
            decode += "        case \(literal(c.value)): self.payload = .\(ident(c.value))(try container.decode(\(c.type).self, forKey: .\(content)))\n"
        }
        decode += "        case let other: self.payload = .unknown(\(tag): other, \(content): try container.decodeIfPresent(JSONValue.self, forKey: .\(content)) ?? .null)\n"
        decode += "        }\n"
        var encode = "        try container.encode(payload.\(tag), forKey: .\(tag))\n        switch payload {\n"
        for c in tagged.cases {
            encode += "        case .\(ident(c.value))(let value): try container.encode(value, forKey: .\(content))\n"
        }
        encode += "        case .unknown(_, let value): try container.encode(value, forKey: .\(content))\n        }\n"
        emitStruct(
            name, def["description"], shared, extraKeys: [tagged.tag, tagged.content],
            extra: (
                "    public var payload: Payload\n", "payload: Payload", "        self.payload = payload\n",
                decode, encode
            ), nested: nested)
    }

    /// The definitions `roots` reference, directly or through others, and the roots.
    func closure(_ roots: [String]) -> Set<String> {
        var seen = Set<String>()
        var stack = roots
        while let name = stack.popLast() {
            guard !seen.contains(name), let def = defs[name] else { continue }
            seen.insert(name)
            stack += allRefs(def)
        }
        return seen
    }

    /// Every definition a schema names, stored or not.
    func allRefs(_ schema: Any) -> [String] {
        if let list = schema as? [Any] { return list.flatMap(allRefs) }
        guard let object = schema as? [String: Any] else { return [] }
        return object.flatMap { key, value in
            key == "$ref" ? [refName(value as? String ?? "")] : allRefs(value)
        }
    }

    var header: String {
        "// Generated by rivulet-schema-gen from crates/control/schema/control.json.\n"
            + "// Do not edit; run `swift run rivulet-schema-gen` in apps/macos after the schema changes.\n"
            + "// Schema SHA-256: \(schemaHash)\n"
            + "// swift-format-ignore-file\n\n"
    }

    /// The base file: the indirect wrapper and the definitions of `names`.
    func generateBase(_ names: Set<String>) throws -> String {
        out = header
        out += """
        @propertyWrapper
        public indirect enum Indirect<T: Hashable & Sendable>: Hashable, Sendable {
            case storage(T)
            public init(wrappedValue: T) { self = .storage(wrappedValue) }
            public var wrappedValue: T {
                get { switch self { case .storage(let value): value } }
                set { self = .storage(newValue) }
            }
        }

        """
        out += "\n"
        for name in names.sorted() { try emitDef(name, defs[name]!) }
        return out
    }

    /// The main file: every definition not in the base file, and the method table.
    func generate(excluding base: Set<String>) throws -> String {
        out = header
        out += "import RivuletControlBase\n\n"
        for name in defs.keys.sorted() where name != "Message" && !base.contains(name) {
            try emitDef(name, defs[name]!)
        }
        let levels = Array(Set(methods.compactMap { $0["level"] as? String })).sorted()
        emitStringEnum(
            "Level", ["description": "Operation level a method needs, as declared by the daemon."],
            levels.map { ($0, nil, false) })
        out += "/// Every control method with its parameters and result.\n"
        out += "public enum Methods {\n"
        for m in methods {
            guard let name = m["name"] as? String, let level = m["level"] as? String else {
                throw GenError("x-methods entry without name or level")
            }
            let (p, pn) = try type(m["params"] ?? true, at: "\(name).params")
            let (r, rn) = try type(m["result"] ?? true, at: "\(name).result")
            out += doc(m["description"], "    ")
            out += "    /// `\(name)`, level `\(level)`.\n"
            out += "    public static let \(ident(name)) = RPCMethod<\(p)\(pn ? "?" : ""), \(r)\(rn ? "?" : "")>(name: \(literal(name)), level: .\(ident(level)))\n"
        }
        out += "\n    /// Every method name, in schema order.\n"
        out += "    public static let names: [String] = [\(methods.map { literal($0["name"] as! String) }.joined(separator: ", "))]\n"
        out += "}\n"
        return out
    }
}

do {
    let data = try Data(contentsOf: schemaURL)
    guard let schema = try JSONSerialization.jsonObject(with: data) as? Obj else {
        throw GenError("schema is not an object")
    }
    // Recorded in the file so the repository's checks see a stale file without Swift.
    let hash = SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined()
    let generator = try Generator(schema: schema, schemaHash: hash)
    let base = generator.closure(baseRoots)
    let files = [
        (baseURL, try generator.generateBase(base)),
        (outURL, try generator.generate(excluding: base)),
    ]
    for (url, text) in files {
        let path = url.path.replacingOccurrences(of: packageRoot.path + "/", with: "")
        if CommandLine.arguments.contains("--check") {
            let current = (try? String(contentsOf: url, encoding: .utf8)) ?? ""
            if current != text {
                FileHandle.standardError.write(Data("\(path) is out of date; run `swift run rivulet-schema-gen`.\n".utf8))
                exit(1)
            }
        } else {
            try text.write(to: url, atomically: true, encoding: .utf8)
        }
    }
} catch {
    FileHandle.standardError.write(Data("rivulet-schema-gen: \(error)\n".utf8))
    exit(1)
}
