import RivuletControl

/// Compares what configurations hold, never device state.
/// The result deliberately contains names alone: no URLs, rule bodies or credentials.
public struct ProfileDifference: Equatable, Sendable {
    public enum Section: String, CaseIterable, Sendable {
        case nodes, groups, subscriptions, rules, ruleSets = "rule_sets", final, dns, endpoints, managed, other

        var named: Bool {
            switch self {
            case .nodes, .groups, .subscriptions, .ruleSets, .endpoints: true
            default: false
            }
        }
    }

    public enum Hands: Sendable { case provider, own }

    public struct Change: Equatable, Identifiable, Sendable {
        public let id: Section
        /// Whose the rules became, where that changed.
        public var hands: Hands?
        /// The names only the destination has, only the source has, and of what both have otherwise.
        public var added: [String] = []
        public var removed: [String] = []
        public var edited: [String] = []
        public var reordered = false
        /// The default's two outbounds.
        public var moved: [String] = []

        /// What it has more, less and otherwise, a line each; the names it leaves out are in `all`.
        public func lines(all: Bool = false) -> [String] {
            if let hands {
                let own = TextTable.text(.message, "profile_own"), provider = L("跟随机场")
                return [hands == .own ? "\(provider) → \(own)" : "\(own) → \(provider)"]
            }
            if moved.count == 2 { return [moved.map(Labels.outbound).joined(separator: " → ")] }
            var lines = [("compare_more", added), ("compare_less", removed), ("compare_other", edited)].compactMap { key, names in
                names.isEmpty ? nil : TextTable.text(.message, key, ["names": all ? names.joined(separator: L("、")) : Explanation.short(names, max: 3)])
            }
            if lines.isEmpty { lines = [TextTable.text(.message, reordered ? "compare_order" : "compare_differs")] }
            return lines
        }

        var differs: Bool { !(added.isEmpty && removed.isEmpty && edited.isEmpty) || reordered }
    }

    public let changes: [Change]

    /// - Parameter versions: The two are versions of one configuration. When it became the user's
    ///   own or the provider's again between them, its nodes and groups are what they were, only
    ///   listed in another form.
    public init?(from source: JSONValue, to destination: JSONValue, versions: Bool = false) {
        guard case .object(var before) = source, case .object(var after) = destination else { return nil }
        var changes: [Change] = []
        let hands: Hands? = versions && (before["managed"] == nil) != (after["managed"] == nil) ? (after["managed"] == nil ? .own : .provider) : nil
        let sources = versions ? [] : Self.sources(&before, &after)
        for key in Section.allCases where key != .other {
            // Removing the last entry leaves an empty list behind, which says as little as none.
            func said(_ v: JSONValue?) -> JSONValue? { v == .array([]) ? nil : v }
            let left = said(before.removeValue(forKey: key.rawValue))
            let right = said(after.removeValue(forKey: key.rawValue))
            if let hands, [.nodes, .groups, .subscriptions, .rules, .managed].contains(key) {
                if key == .rules { changes.append(Change(id: key, hands: hands)) }
                continue
            }
            guard left != right else { continue }
            var change = Change(id: key)
            if key == .final, let a = left?.stringValue, let b = right?.stringValue { change.moved = [a, b] }
            if key == .rules {
                let old = left?.arrayValue ?? [], new = right?.arrayValue ?? []
                (change.added, change.removed, change.edited) = Self.rules(old, new)
                change.reordered = !change.differs
            } else if key.named, let a = Self.index(left), let b = Self.index(right) {
                change.added = b.names.filter { a.map[$0] == nil }
                change.removed = a.names.filter { b.map[$0] == nil }
                let common = a.names.filter { b.map[$0] != nil }
                change.edited = common.filter { name in
                    guard let old = a.map[name], let new = b.map[name] else { return false }
                    return old != new && old.stringValue == nil && new.stringValue == nil
                }
                change.reordered = common != b.names.filter { a.map[$0] != nil }
                if key == .subscriptions, !sources.isEmpty {
                    change.added.removeAll(where: sources.contains)
                    change.removed.removeAll(where: sources.contains)
                    if !change.differs { continue }
                }
                // The same nodes, listed by one and brought by the other.
                if key == .nodes, !change.differs { continue }
            }
            changes.append(change)
        }
        if before != after { changes.append(Change(id: .other)) }
        self.changes = changes
    }

    /// The address a followed configuration follows is one of its node sources: put with them,
    /// by its host. Returns the names in both that are one address, followed here and a
    /// subscription there. (The kernel hides the query, with which addresses can differ.)
    private static func sources(_ before: inout [String: JSONValue], _ after: inout [String: JSONValue]) -> Set<String> {
        let left = before.removeValue(forKey: Section.managed.rawValue)?["url"]?.stringValue
        let right = after.removeValue(forKey: Section.managed.rawValue)?["url"]?.stringValue
        guard left != right else { return [] }
        var one: Set<String> = []
        func add(_ url: String?, to config: inout [String: JSONValue], besides other: [String: JSONValue]) {
            guard let url else { return }
            let known = (other[Section.subscriptions.rawValue]?.arrayValue ?? []).first { $0["url"]?.stringValue == url }
            if let name = known.flatMap(Profile.name) { one.insert(name); return }
            let own = config[Section.subscriptions.rawValue]?.arrayValue ?? []
            config[Section.subscriptions.rawValue] = .array([.object(["name": .string(ConfigText.providerHost(url)), "url": .string(url)])] + own)
        }
        let (a, b) = (before, after)
        add(left, to: &before, besides: b)
        add(right, to: &after, besides: a)
        return one
    }

    /// Rules have no identity but what they say: those of one alone, by their names in the page of
    /// rules. One of the same name in both is another version of it.
    private static func rules(_ old: [JSONValue], _ new: [JSONValue]) -> (added: [String], removed: [String], edited: [String]) {
        func names(_ rules: [JSONValue], without other: [JSONValue]) -> [String] {
            let there = Set(other)
            return rules.enumerated().filter { !there.contains($0.element) }.map { RuleText.title($0.element, index: $0.offset) }
        }
        let added = names(new, without: old), removed = names(old, without: new)
        let both = Set(added).intersection(removed)
        return (added.filter { !both.contains($0) }, removed.filter { !both.contains($0) }, added.filter(both.contains))
    }

    /// Ambiguous names still count as a changed section, without guessing identities.
    private static func index(_ value: JSONValue?) -> (names: [String], map: [String: JSONValue])? {
        guard let items = (value ?? .array([])).arrayValue else { return nil }
        var map = [String: JSONValue]()
        var names = [String]()
        for item in items {
            // A subscription's node is known by its name alone.
            guard let name = item.stringValue ?? Profile.name(item), !name.isEmpty, map[name] == nil else { return nil }
            map[name] = item
            names.append(name)
        }
        return (names, map)
    }
}

/// What a configuration has, as its page counts it: the nodes its subscriptions bring too.
public struct ProfileContents: Equatable, Sendable {
    let config: JSONValue
    /// The nodes each subscription brings, by its name.
    let brought: [String: [String]]

    init(_ config: JSONValue, brought: [String: [String]] = [:]) {
        self.config = config
        self.brought = brought
    }

    @MainActor init?(_ config: JSONValue?, of store: KernelStore) {
        guard case .object? = config, let config else { return nil }
        // A subscription that a group is named after is listed as that group.
        let sources = (config["subscriptions"]?.arrayValue ?? []).compactMap(Profile.name)
        self.init(config, brought: Dictionary(sources.map { ($0, store.members($0)) }, uniquingKeysWith: { first, _ in first }))
    }

    /// The configuration with the nodes brought among its own, by name alone, and in the groups
    /// that take all of a subscription's: a provider's configuration lists the same ones itself.
    var written: JSONValue {
        guard case .object(var out) = config else { return config }
        var names: [String: [JSONValue]] = [:]
        // Of two sources with a node of one name, the second's is called in full.
        var taken = Set(Profile.nodes(config).compactMap(Profile.name))
        for source in config["subscriptions"]?.arrayValue ?? [] {
            guard let name = Profile.name(source), let nodes = brought[name] else { continue }
            names[name] = nodes.map { tag in
                let short = NodeName.short(tag, source: name)
                return .string(taken.insert(short).inserted ? short : tag)
            }
        }
        guard !names.isEmpty else { return config }
        out["nodes"] = .array((config["nodes"]?.arrayValue ?? []) + names.sorted { $0.key < $1.key }.flatMap(\.value))
        out["groups"] = config["groups"]?.arrayValue.map { groups in
            .array(groups.map { group in
                guard case .object(var value) = group, let members = value["members"]?.arrayValue else { return group }
                value["members"] = .array(members.flatMap { member -> [JSONValue] in
                    guard case .object(let taken) = member, taken.count == 1, let source = taken["subscription"]?.stringValue else { return [member] }
                    return names[source] ?? [member]
                })
                return .object(value)
            })
        }
        return .object(out)
    }
}

/// The view uses this immutable pair as its task identity to discard stale work.
public struct ProfileComparison: Equatable, Sendable {
    let current: ProfileContents?
    let selected: ProfileContents?

    @concurrent public func read() async -> ProfileDifference? {
        guard !Task.isCancelled, let current, let selected else { return nil }
        return ProfileDifference(from: current.written, to: selected.written)
    }
}
