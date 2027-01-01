import Foundation
import RivuletControl

/// How a field is edited, from its schema (the panel's `inputKind` and `SchemaField`).
public enum FieldInput: Equatable, Sendable {
    /// One of a fixed list of values.
    case select([JSONValue])
    case bool
    case int
    case string
    /// Masked text.
    case secret
    /// A list of strings, entered separated by commas.
    case list
    /// A list of whole numbers (WireGuard's `reserved`), entered separated by commas; text
    /// that is not numbers stays a string where the schema takes one too.
    case numbers
    /// The name of another node, group or endpoint.
    case reference
    /// Nested settings (`tls`), edited field by field.
    case nested([Catalog.Field])
    /// Anything else, as JSON text.
    case json
}

extension Catalog {
    /// How to edit a field.
    public func input(_ f: Field) -> FieldInput {
        let sub = subfields(f)
        if !sub.isEmpty { return .nested(sub) }
        var types: [String] = []
        var choices: [JSONValue] = []
        var stringItems = false
        var intItems = false
        func visit(_ s: JSONValue, _ depth: Int) {
            let r = resolve(s)
            guard case .object = r, depth <= 4 else { return }
            if let t = r["type"]?.stringValue { types.append(t) }
            if let ts = r["type"]?.arrayValue { types += ts.compactMap(\.stringValue) }
            if let c = r["const"] { choices.append(c) }
            if let e = r["enum"]?.arrayValue { choices += e }
            if r["type"]?.stringValue == "array" {
                let items = resolve(r["items"] ?? .null)
                if items["type"]?.stringValue == "string" || items["enum"] != nil { stringItems = true }
                if items["type"]?.stringValue == "integer" { intItems = true }
            }
            for k in ["anyOf", "oneOf"] { for b in r[k]?.arrayValue ?? [] { visit(b, depth + 1) } }
        }
        visit(f.schema, 0)
        if !choices.isEmpty && !types.contains("array") { return .select(choices) }
        if types.contains("boolean") { return .bool }
        if types.contains("array") && stringItems { return .list }
        if types.contains("array") && intItems && !types.contains("object") { return .numbers }
        if types.contains("object") || types.contains("array") { return .json }
        if types.contains("integer") || types.contains("number") { return .int }
        if types.contains("string") { return f.secret ? .secret : f.reference ? .reference : .string }
        return .json
    }

    /// The display name of one of a field's choices (`x-rivulet-enum-titles`), or nil
    /// when the schema gives none.
    public func choiceTitle(_ f: Field, _ v: JSONValue) -> String? {
        func visit(_ s: JSONValue, _ depth: Int) -> String? {
            let r = resolve(s)
            guard case .object = r, depth <= 4 else { return nil }
            if let values = r["enum"]?.arrayValue, let titles = r["x-rivulet-enum-titles"]?.arrayValue,
                let i = values.firstIndex(of: v), i < titles.count, let t = titles[i].stringValue
            {
                return language.schemaLabel(t)
            }
            for k in ["anyOf", "oneOf"] {
                for b in r[k]?.arrayValue ?? [] { if let t = visit(b, depth + 1) { return t } }
            }
            return nil
        }
        return visit(f.schema, 0)
    }

    /// The schema's default for a field, if it has one.
    public func defaultValue(_ f: Field) -> JSONValue? {
        resolve(f.schema)["default"].flatMap { $0 == .null ? nil : $0 }
    }

    /// A starting value: the default, the first choice, or an empty value of the type.
    public func blank(_ s: JSONValue) -> JSONValue {
        let r = resolve(s)
        if let d = r["default"], d != .null { return d }
        if let c = r["const"] { return c }
        if let first = r["enum"]?.arrayValue?.first { return first }
        switch r["type"]?.stringValue ?? r["type"]?.arrayValue?.first?.stringValue {
        case "object": return .object([:])
        case "array": return .array([])
        case "boolean": return .bool(false)
        case "integer", "number": return .number(r["minimum"].flatMap { if case .number(let n) = $0 { n } else { nil } } ?? 0)
        case "string": return .string("")
        default: return r["anyOf"]?.arrayValue?.first.map(blank) ?? .string("")
        }
    }

    /// A new node, group or endpoint of a type, its required fields filled in so it can be
    /// edited.
    public func newComponent(_ spec: TypeSpec, name: String) -> [String: JSONValue] {
        var out: [String: JSONValue] = ["type": .string(spec.type), "name": .string(name)]
        for f in spec.primary where f.required && f.name != spec.server {
            let v = blank(f.schema)
            // Only values that start the form valid: a choice, a number, a switch.
            switch v {
            case .string(let s) where s.isEmpty: continue
            case .object, .array: continue
            default: out[f.name] = v
            }
        }
        return out
    }

    /// A switch can share a name with a nested password. Only copy fields with matching types.
    func retyped(_ edit: ComponentEditing, as next: TypeSpec) -> [String: JSONValue] {
        let fields = spec(edit.type).map { $0.primary + $0.more } ?? []
        var kept = newComponent(next, name: edit.name)
        for field in next.primary + next.more {
            guard let value = edit.value[field.name], let old = fields.first(where: { $0.name == field.name }),
                old.schema["type"] == field.schema["type"]
            else { continue }
            kept[field.name] = value
        }
        return kept
    }
}

/// Changes to nodes, groups and endpoints, as patch operations against the configuration in
/// effect (temporary) and the file (writing), addressed by section and name.
public enum ComponentChange {
    static func op(_ op: String, section: String, name: String, value: JSONValue? = nil) -> JSONValue {
        var o: [String: JSONValue] = ["op": .string(op), "section": .string(section), "name": .string(name)]
        if let value { o["value"] = value }
        return .object(o)
    }

    /// `value` as an entry of `section`, new or in the place of `original`. A new name is
    /// given by the kernel, which changes it wherever the configuration uses it.
    static func put(_ value: JSONValue, section: String, original: String?, in config: JSONValue) -> [JSONValue] {
        let name = Profile.name(value) ?? ""
        let entry = original.flatMap { old in config[section]?.arrayValue?.first { Profile.name($0) == old } }
        guard let original, original != name, case .object(var renamed)? = entry else {
            return [op("upsert", section: section, name: name, value: value)]
        }
        renamed["name"] = .string(name)
        let rename = JSONValue.object([
            "op": .string("rename"), "section": .string(section), "name": .string(original), "to": .string(name),
        ])
        return .object(renamed) == value ? [rename] : [rename, op("upsert", section: section, name: name, value: value)]
    }

    /// Saving `value` (new, or replacing `original`), and putting it into the groups that
    /// `memberOf` names (taking it out of the others).
    public static func save(
        _ value: JSONValue, kind: Catalog.TypeSpec.Kind, original: String?, memberOf: [String: Bool], in config: JSONValue,
        catalog: Catalog
    ) -> [JSONValue] {
        let name = Profile.name(value) ?? ""
        var ops = put(value, section: kind.section, original: original, in: config)
        for g in Profile.groups(config) {
            guard let gname = Profile.name(g), kind != .group || (gname != name && gname != original) else { continue }
            // As they are once `original` has its new name.
            let members = Profile.members(g).map { $0 == original ? name : $0 }
            let current = g["default"]?.stringValue.map { $0 == original ? name : $0 }
            var next = members
            let want = memberOf[gname] ?? next.contains(name)
            if want && !next.contains(name) { next.append(name) }
            if !want { next.removeAll { $0 == name } }
            var def = current
            if let d = def, members.contains(d), !next.contains(d) { def = next.first }
            guard next != members || def != current else { continue }
            let list = Profile.members(next, keeping: g["members"]) { $0 == original ? name : $0 }
            guard list != nil else { continue }
            guard case .object(var updated) = g else { continue }
            updated["members"] = list
            updated["default"] = def.map(JSONValue.string)
            ops.append(op("upsert", section: "groups", name: gname, value: .object(updated)))
        }
        return ops
    }
}

/// Deleting a node, a group or a subscription: groups stop using it, and one left with nothing
/// goes too. What else names something that goes has to be changed first. Every client does it
/// alike (`apps/cases/removals.json`).
public struct ComponentRemoval: Equatable, Sendable {
    public let ops: [JSONValue]
    /// The groups left without members, which go with it.
    public let emptied: [String]
    /// The groups that go on without it.
    public let leaving: [String]
    /// What still names something that goes, in words; it cannot be deleted while there is any.
    public let places: [String]
    private let nodes: Bool

    public init(_ name: String, section: String, in config: JSONValue, catalog: Catalog) {
        var gone: Set = [name]
        var left = Profile.groups(config).compactMap { g in Profile.name(g).map { (name: $0, was: g, value: g) } }
        if section == "groups" { left.removeAll { $0.name == name } }
        let all = left.map(\.name)
        var found = true
        while found {
            found = false
            for i in left.indices where !gone.contains(left[i].name) {
                left[i].value = Self.without(gone, left[i].was)
                guard left[i].value != left[i].was, left[i].value["members"] == nil else { continue }
                gone.insert(left[i].name)
                found = true
            }
        }
        emptied = all.filter(gone.contains)
        leaving = left.filter { !gone.contains($0.name) && $0.value != $0.was }.map(\.name)
        places = Self.places(gone, in: config, catalog: catalog)
        nodes = section == "subscriptions"
        ops = [ComponentChange.op("remove", section: section, name: name)] + left.compactMap { g in
            if gone.contains(g.name) { return ComponentChange.op("remove", section: "groups", name: g.name) }
            return g.value == g.was ? nil : ComponentChange.op("upsert", section: "groups", name: g.name, value: g.value)
        }
    }

    /// `group` without what is `gone` among its members, after them and as the one used first.
    private static func without(_ gone: Set<String>, _ group: JSONValue) -> JSONValue {
        guard case .object(var g) = group else { return group }
        let hit = { (v: JSONValue?) in (v?["subscription"] ?? v)?.stringValue.map(gone.contains) == true }
        guard Profile.members(group).contains(where: gone.contains) || Profile.sources(group).contains(where: gone.contains) else { return group }
        let list = (g["members"]?.arrayValue ?? []).filter { !hit($0) }
        g["members"] = list.isEmpty ? nil : .array(list)
        if let first = g["default"]?.stringValue, !Profile.members(.object(g)).contains(first),
           // One of the nodes of a subscription still among the members.
           !(g["members"]?.arrayValue ?? []).contains(where: { $0["subscription"] != nil }) || gone.contains(where: { first == $0 || first.hasPrefix($0 + "/") }) {
            g["default"] = nil
        }
        return .object(g)
    }

    private static func places(_ gone: Set<String>, in config: JSONValue, catalog: Catalog) -> [String] {
        func named(_ value: JSONValue?) -> String? { value?.stringValue.flatMap { gone.contains($0) ? $0 : nil } }
        var out: [String] = []
        for (i, r) in Profile.rules(config).enumerated() {
            guard let to = named(r["to"]) else { continue }
            let name = r["name"]?.stringValue
            out.append(TextTable.text(.message, name == nil ? "remove_rule" : "remove_rule/named", ["n": "\(i + 1)", "name": name ?? "", "to": to]))
        }
        if let to = named(config["final"]) { out.append(TextTable.text(.message, "remove_final", ["to": to])) }
        let detours: [(list: [JSONValue], key: String, title: String)] = [
            (config["subscriptions"]?.arrayValue ?? [], "download_detour", L("下载出口")),
            (config["rule_sets"]?.arrayValue ?? [], "download_detour", L("下载出口")),
            (config["dns"]?["servers"]?.arrayValue ?? [], "detour", L("出口")),
        ]
        func add(_ c: JSONValue, _ key: String, _ title: String) {
            guard let name = Profile.name(c), !gone.contains(name), let to = named(c[key]) else { return }
            out.append(TextTable.text(.message, "remove_field", ["name": name, "field": title, "to": to]))
        }
        for c in Profile.nodes(config) + Profile.endpoints(config) {
            guard let spec = catalog.spec(c["type"]?.stringValue ?? "") else { continue }
            for f in spec.primary + spec.more where f.reference { add(c, f.name, f.title) }
        }
        for (list, key, title) in detours { for c in list { add(c, key, title) } }
        return out
    }

    /// What is asked before.
    public var says: String {
        func groups(_ key: String, _ names: [String]) -> String {
            names.isEmpty ? "" : TextTable.text(.message, key, ["groups": names.joined(separator: RivuletLanguage.current == .zh ? L("」、「") : L("、"))])
        }
        var sentences = [groups("remove_empty", emptied)]
        if !places.isEmpty {
            sentences.append(TextTable.text(.message, "remove_first", ["places": places.joined(separator: L("、"))]))
        } else {
            if nodes { sentences.insert(TextTable.text(.message, "remove_nodes"), at: 0) }
            sentences.append(groups("remove_leaves", leaving))
        }
        return sentences.filter { !$0.isEmpty }.joined(separator: RivuletLanguage.current == .zh ? "" : " ")
    }
}

/// What is missing from a component before it can be saved, in words; nil when nothing is.
public enum ComponentCheck {
    package static func missingField(_ value: [String: JSONValue], spec: Catalog.TypeSpec) -> String? {
        func empty(_ v: JSONValue?) -> Bool {
            switch v {
            case nil, .null?: true
            case .string(let s)?: s.trimmingCharacters(in: .whitespaces).isEmpty
            case .array(let a)?: a.isEmpty
            default: false
            }
        }
        if let server = spec.server, empty(value[server]) {
            return L("填上%@", spec.primary.first { $0.name == server }?.title ?? server)
        }
        for f in spec.primary + spec.more where f.required && f.name != "type" && f.name != "name" && empty(value[f.name]) {
            return L("填上%@", f.title)
        }
        return nil
    }

    public static func problem(_ value: [String: JSONValue], original: String?, taken: Set<String>, catalog: Catalog) -> String? {
        let name = value["name"]?.stringValue?.trimmingCharacters(in: .whitespaces) ?? ""
        if name.isEmpty { return L("起个名字") }
        if name != original && taken.contains(name) { return L("已经有一个叫「%@」的出口", name) }
        guard let type = value["type"]?.stringValue, let spec = catalog.spec(type) else {
            return L("不认识的类型 %@", value["type"]?.stringValue ?? "")
        }
        if let reason = missingField(value, spec: spec) { return reason }
        for f in spec.primary + spec.more where catalog.input(f) == .int {
            if case .string(let s)? = value[f.name] { return L("%@要填数字，现在是「%@」", f.title, s) }
        }
        if spec.role == .group, (value["members"]?.arrayValue ?? []).isEmpty {
            return L("至少加一个成员")
        }
        return nil
    }
}

extension FieldInput {
    /// `a, b` for a list of texts.
    public static func itemsText(_ v: JSONValue?) -> String {
        (v?.arrayValue ?? []).map(RuleText.text).joined(separator: ", ")
    }

    /// The value of `itemsText`; nil when it has no item.
    public static func items(_ text: String) -> JSONValue? {
        let items = text.split(whereSeparator: { $0 == "," || $0 == "，" }).map { $0.trimmingCharacters(in: .whitespaces) }
            .filter { !$0.isEmpty }
        return items.isEmpty ? nil : .array(items.map(JSONValue.string))
    }

    /// `0, 1, 2` for a list of numbers; a string as it is.
    public static func numbersText(_ v: JSONValue?) -> String {
        if let s = v?.stringValue { return s }
        return (v?.arrayValue ?? []).map(RuleText.text).joined(separator: ", ")
    }

    /// The value of `numbersText`: numbers when every part is one, otherwise the text as a
    /// string (a base64 form, or a mistake the kernel's check reports); nil when empty.
    public static func numbers(_ text: String) -> JSONValue? {
        let t = text.trimmingCharacters(in: .whitespaces)
        if t.isEmpty { return nil }
        let parts = t.split(whereSeparator: { $0 == "," || $0 == "，" || $0 == " " }).map(String.init)
        let ints = parts.compactMap(Int.init)
        return ints.count == parts.count ? .array(ints.map { .number(Double($0)) }) : .string(t)
    }
}
