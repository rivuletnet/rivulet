import Foundation
import RivuletControl

func configMilliseconds(_ text: String?) -> Double? {
    guard let text else { return nil }
    let digits = text.prefix(while: { $0.isNumber })
    let scale = ["ms": 1.0, "s": 1000, "m": 60000, "h": 3600000, "d": 86400000]
    guard let unit = scale[String(text.dropFirst(digits.count))], let value = Double(digits) else { return nil }
    return value * unit
}

/// One ordered subscription member with its own filter.
public struct GroupSource: Equatable, Sendable, Identifiable {
    /// The same subscription can stand in several places, each with other nodes of it.
    public struct ID: Hashable, Sendable {
        public let name: String
        let copy: Int
    }

    public let id: ID
    public var name: String { id.name }
    fileprivate var value: [String: JSONValue]

    fileprivate init(_ value: [String: JSONValue], among rows: [GroupRow]) {
        let name = value["subscription"]?.stringValue ?? ""
        let taken = Set(rows.compactMap { $0.source?.id })
        id = (0...).lazy.map { ID(name: name, copy: $0) }.first { !taken.contains($0) }!
        self.value = value
    }

    public fileprivate(set) var include: String {
        get { value["include"]?.stringValue ?? "" }
        set { value["include"] = newValue.isEmpty ? nil : .string(newValue) }
    }

    public fileprivate(set) var exclude: String {
        get { value["exclude"]?.stringValue ?? "" }
        set { value["exclude"] = newValue.isEmpty ? nil : .string(newValue) }
    }
}

/// One of a group's members, in order: a node, group or endpoint by its name, or what the
/// group takes of a subscription.
public enum GroupRow: Equatable, Sendable, Identifiable {
    public enum ID: Hashable, Sendable { case member(String), source(GroupSource.ID) }

    case member(String)
    case source(GroupSource)

    public var id: ID {
        switch self {
        case .member(let name): .member(name)
        case .source(let source): .source(source.id)
        }
    }

    public var member: String? { if case .member(let name) = self { name } else { nil } }
    public var source: GroupSource? { if case .source(let source) = self { source } else { nil } }
}

/// A single draft. A member reference is distinct from a node definition.
public struct GroupRevision: Equatable, Sendable {
    public let original: String?
    public var name: String
    public var kind: GroupKind
    public private(set) var rows: [GroupRow]
    public var preferred: String?
    public var policy: String
    public var interval: String
    public var tolerance: Double
    public var idle: String
    private let source: [String: JSONValue]

    public init(_ edit: ComponentEditing) {
        original = edit.original
        name = edit.name
        kind = GroupKind(rawValue: edit.type)
        source = edit.value
        rows = []
        for member in edit.value["members"]?.arrayValue ?? [] {
            if let name = member.stringValue { rows.append(.member(name)) }
            else if case .object(let value) = member { rows.append(.source(GroupSource(value, among: rows))) }
        }
        preferred = edit.value["default"]?.stringValue
        policy = edit.value["connection_policy"]?.stringValue ?? ""
        interval = edit.value["interval"]?.stringValue ?? "3m"
        idle = edit.value["idle_timeout"]?.stringValue ?? "30m"
        tolerance = configMilliseconds(edit.value["tolerance"]?.stringValue) ?? 50
    }

    public var tag: String { name.trimmingCharacters(in: .whitespacesAndNewlines) }
    /// The member in use at first; none is named while a subscription's nodes come first.
    public var initial: String? { manual ? preferred ?? rows.first?.member : nil }
    /// The members given by name.
    public var members: [String] { rows.compactMap(\.member) }
    public var sources: [GroupSource] { rows.compactMap(\.source) }
    public var manual: Bool { kind == .selector }
    public var renamed: Bool { original != nil && tag != original }
    public func updating(_ edit: ComponentEditing) -> ComponentEditing {
        var copy = edit
        if case .object(let fields) = value { copy.value = fields }
        return copy
    }

    public mutating func remove(_ member: String) {
        rows.removeAll { $0.id == .member(member) }
        if member == preferred { preferred = nil }
    }

    public mutating func remove(_ source: GroupSource) {
        rows.removeAll { $0.source?.id == source.id }
        // The default was one of its nodes.
        if let preferred, !members.contains(preferred), !sources.contains(where: { $0.name == source.name }),
            sources.isEmpty || preferred.hasPrefix(source.name + "/") { self.preferred = nil }
    }

    public mutating func move(_ row: GroupRow.ID, to index: Int) {
        guard let old = rows.firstIndex(where: { $0.id == row }), rows.indices.contains(index), old != index else { return }
        rows.insert(rows.remove(at: old), at: index)
    }

    /// Moves rows as a list that is edited does: before the row now at `offset`.
    public mutating func move(fromOffsets from: IndexSet, toOffset offset: Int) {
        let moved = from.map { rows[$0] }
        let at = offset - from.count(in: 0..<offset)
        for i in from.reversed() { rows.remove(at: i) }
        rows.insert(contentsOf: moved, at: at)
    }

    private mutating func change(_ source: GroupSource, _ body: (inout GroupSource) -> Void) {
        guard let i = rows.firstIndex(where: { $0.source?.id == source.id }), var next = rows[i].source else { return }
        body(&next)
        rows[i] = .source(next)
    }

    public mutating func filter(_ source: GroupSource, include: String, exclude: String) {
        change(source) { ($0.include, $0.exclude) = (include, exclude) }
    }

    private mutating func append(_ member: String) {
        rows.append(.member(member))
    }

    public var value: JSONValue {
        var group = source
        group["name"] = .string(tag)
        if !manual || source["type"] != nil { group["type"] = .string(kind.rawValue) }
        let own = rows.compactMap { $0.member.map(JSONValue.string) ?? $0.source.map { .object($0.value) } }
        group["members"] = own.isEmpty ? nil : .array(own)
        group["default"] = manual ? preferred.map(JSONValue.string) : nil
        group["connection_policy"] = policy.isEmpty ? nil : .string(policy)
        group["interval"] = manual || (interval == "3m" && source["interval"] == nil) ? nil : .string(interval)
        group["idle_timeout"] = manual || (idle == "30m" && source["idle_timeout"] == nil) ? nil : .string(idle)
        group["tolerance"] = kind == .urltest && (tolerance != 50 || source["tolerance"] != nil) ? .string(String(format: "%.0fms", tolerance)) : nil
        return .object(group)
    }

    public func nameProblem(in config: JSONValue) -> String? {
        if tag.isEmpty { return L("请输入组名") }
        if tag == original { return nil }
        if tag.lowercased() == "direct" || tag.lowercased() == "block" { return L("「%@」是内置出口", tag) }
        let occupied = Profile.names(config).union(Profile.builtins.map(\.name)).subtracting([original].compactMap { $0 })
        if occupied.contains(tag) {
            return L("「%@」已经在使用", tag)
        }
        if tag.contains(where: \.isNewline) { return L("组名不能换行") }
        return nil
    }

    /// Exclude the group itself and all routes that could lead back to it.
    public func excluded(in config: JSONValue) -> Set<String> {
        var found: Set<String> = [tag]
        if let original { found.insert(original) }
        var parents: [String: [String]] = [:]
        for entry in Profile.groups(config) + Profile.nodes(config) + Profile.endpoints(config) {
            guard let name = Profile.name(entry) else { continue }
            var edges = Profile.members(entry)
            if let next = entry["detour"]?.stringValue { edges.append(next) }
            for edge in edges { parents[edge, default: []].append(name) }
        }
        var pending = Array(found)
        while let next = pending.popLast() {
            for parent in parents[next] ?? [] where found.insert(parent).inserted { pending.append(parent) }
        }
        return found
    }

    public func problem(in config: JSONValue) -> String? {
        if let problem = nameProblem(in: config) { return problem }
        if rows.isEmpty { return L("请至少添加一个成员") }
        if !Set(members).isDisjoint(with: excluded(in: config)) { return L("成员会形成循环引用") }
        if let preferred, manual, !members.contains(preferred), sources.isEmpty { return L("请重新选择默认成员") }
        return nil
    }

    /// Where `config` uses the group, in words. Only outbound destinations count: text, rule
    /// names and match terms are never searched.
    public func references(in config: JSONValue) -> [String] {
        guard let original else { return [] }
        let used = JSONValue.string(original)
        var refs = Profile.groups(config).enumerated().compactMap { index, group -> String? in
            guard Profile.name(group) != original, Profile.members(group).contains(original) || group["default"] == used
            else { return nil }
            return L("分组 · ") + (Profile.name(group) ?? "\(index + 1)")
        }
        func find(_ list: JSONValue?, key: String, label: String) {
            for (index, row) in (list?.arrayValue ?? []).enumerated() where row[key] == used {
                refs.append(label + " · " + (Profile.name(row) ?? L("第 %@ 项", index + 1)))
            }
        }
        find(config["rules"], key: "to", label: TextTable.text(.word, "mode.rule"))
        find(config["nodes"], key: "detour", label: TextTable.text(.objectKind, "node"))
        find(config["endpoints"], key: "detour", label: TextTable.text(.objectKind, "endpoint"))
        find(config["subscriptions"], key: "download_detour", label: TextTable.text(.objectKind, "subscription"))
        find(config["rule_sets"], key: "download_detour", label: TextTable.text(.objectKind, "rule_set"))
        find(config["dns"]?["servers"], key: "detour", label: "DNS")
        if config["final"] == used { refs.append(L("默认出口")) }
        return refs
    }
}

extension GroupRevision {
    /// Apply an entire visible range as one edit, keeping existing order and defaults.
    package mutating func setMembers(_ names: [String], selected: Bool) {
        var changed = Set(names)
        if selected {
            changed.subtract(members)
            for name in names where changed.remove(name) != nil { append(name) }
        } else {
            rows.removeAll { $0.member.map(changed.contains) == true }
            if let preferred, changed.contains(preferred) { self.preferred = nil }
        }
    }

    /// The nodes each source gives the group, `nodes` being all a subscription has: what one
    /// before it already gave is not given twice.
    package func included(_ nodes: (String) -> [String]) -> [GroupSource.ID: [String]] {
        var given: [String: Set<String>] = [:]
        var result: [GroupSource.ID: [String]] = [:]
        for source in sources {
            let passing = GroupFilter.passing(nodes(source.name), include: source.include, exclude: source.exclude) ?? []
            result[source.id] = passing.filter { given[source.name, default: []].insert($0).inserted }
        }
        return result
    }

    /// Takes nodes of the subscription `name` in or out, wherever it stands; a new one comes last.
    package mutating func setNodes(
        _ names: [String], of name: String, selected: Bool, nodes: @escaping @Sendable (String) -> [String]
    ) throws {
        var next = self
        func passing(_ source: GroupSource) -> Set<String> {
            Set(GroupFilter.passing(nodes(source.name), include: source.include, exclude: source.exclude) ?? [])
        }
        let theirs = sources.filter { $0.name == name }
        if selected {
            let missing = names.filter { node in !theirs.contains { passing($0).contains(node) } }
            guard !missing.isEmpty else { return }
            if let last = theirs.last {
                try next.pick(missing, of: last, selected: true, nodes: nodes)
            } else {
                let new = GroupSource(["subscription": .string(name)], among: rows)
                next.rows.append(.source(new))
                try next.pick(missing, of: new, new: true, selected: true, nodes: nodes)
            }
        } else {
            for source in theirs {
                let gone = names.filter(passing(source).contains)
                if !gone.isEmpty { try next.pick(gone, of: source, selected: false, nodes: nodes) }
            }
            if let preferred, !members.contains(preferred), names.contains(where: { $0 == preferred || name + "/" + $0 == preferred }) {
                next.preferred = nil
            }
        }
        self = next
    }

    private mutating func pick(
        _ names: [String], of source: GroupSource, new: Bool = false, selected: Bool, nodes: @escaping @Sendable (String) -> [String]
    ) throws {
        let before = GroupPick(sources: new ? [] : [source.name], include: source.include, exclude: source.exclude, nodes: nodes)
        let after = try before.setting(names, in: source.name, selected: selected)
        if after.sources.isEmpty { remove(source) }
        else { filter(source, include: after.include.pattern, exclude: after.exclude.pattern) }
    }
}

extension GroupPick {
    package enum SelectionError: Error, Equatable {
        case excludedByRule, sharedName
    }

    /// The kernel applies a single filter to all attached sources. Rebuild only this
    /// source's exact matches, then check that no other source silently changed.
    package func setting(_ names: [String], in source: String, selected: Bool) throws -> GroupPick {
        let all = nodes(source)
        let known = Set(all)
        let before = Set(passing(source))
        let changes = known.intersection(names)
        let wanted = selected ? before.union(changes) : before.subtracting(changes)
        guard wanted != before else { return self }

        var result = self
        if wanted.isEmpty {
            result.sources.removeAll { $0 == source }
            if result.sources.isEmpty {
                result.include = NamePattern()
                result.exclude = NamePattern()
            } else {
                let retained = Set(result.sources.flatMap(nodes))
                result.include.names.removeAll { known.contains($0) && !retained.contains($0) }
                result.exclude.names.removeAll { known.contains($0) && !retained.contains($0) }
            }
        } else {
            if !sources.contains(source) { result.sources.append(source) }
            result.include.names.removeAll(where: known.contains)
            result.exclude.names.removeAll(where: known.contains)
            // An explicit subset stays an allowlist. For a previously whole source,
            // keep following new arrivals and record only the unchecked exceptions.
            let exact = include.custom.isEmpty && (sources.isEmpty || !include.isEmpty)
                && !(wanted == known && result.include.isEmpty)
            let covered = exact ? Set<String>() : Set(GroupFilter.passing(
                all, include: include.custom, exclude: exclude.custom) ?? [])
            for name in all {
                if !covered.contains(name) && wanted.contains(name) { result.include.names.append(name) }
                if covered.contains(name) && !wanted.contains(name) { result.exclude.names.append(name) }
            }
        }
        guard Set(result.passing(source)) == wanted else { throw SelectionError.excludedByRule }
        for other in sources where other != source {
            guard result.passing(other) == passing(other) else { throw SelectionError.sharedName }
        }
        return result
    }
}
