import Foundation
import RivuletControl

/// A change to the configuration file as patch operations (`config.write` with `patch`),
/// which the kernel applies to the file's text in place: comments and key order stay.
/// The import, managed and cleaning changes are worked out on the file as a value; this
/// turns the result into the operations that get there.
public enum ConfigPatch {
    /// Sections whose entries the operations address by name.
    static let named = ["nodes", "groups", "endpoints", "subscriptions"]

    /// Sections replaced whole.
    static let whole = ["rules", "final", "rule_sets", "dns"]

    /// The operations that turn the file `from` into `to`, for the sections these changes
    /// touch: `managed`, the nodes, groups, endpoints and node sources, the rules and `dns`.
    /// Switching to a provider (`managed` new or changed) replaces the local sections the
    /// provider supplies, which `to` then has none of.
    public static func ops(from: JSONValue, to: JSONValue) -> [JSONValue] {
        var ops: [JSONValue] = []
        let managed = present(to["managed"])
        if let managed {
            if managed != present(from["managed"]) {
                ops.append(.object(["op": .string("set_managed"), "value": managed, "replace_sections": .bool(true)]))
            }
            return ops
        }
        if present(from["managed"]) != nil { ops.append(.object(["op": .string("remove_managed")])) }
        for section in named {
            ops += Self.named(from[section], to[section]) { op, name, value in
                var o: [String: JSONValue] = ["op": .string(op), "section": .string(section), "name": .string(name)]
                if let value { o["value"] = value }
                return .object(o)
            }
        }
        for section in whole where present(from[section]) != present(to[section]) {
            if section == "rules", let before = from[section]?.arrayValue, !before.isEmpty,
               let after = to[section]?.arrayValue, after.count == before.count + 1, Array(after.dropFirst()) == before {
                ops.append(.object(["op": .string("insert_rule"), "section": .string(section), "before": .number(0), "value": after[0]]))
                continue
            }
            if let value = present(to[section]) {
                ops.append(.object(["op": .string("set"), "section": .string(section), "value": value]))
            } else {
                ops.append(.object(["op": .string(RemoveSectionOp.removeSection.rawValue), "section": .string(section)]))
            }
        }
        return ops
    }

    /// Removals for the names `to` no longer has, then an upsert for each entry that is new
    /// or changed, in `to`'s order. Entries without a name cannot be addressed and are left.
    static func named(
        _ from: JSONValue?, _ to: JSONValue?, op: (String, String, JSONValue?) -> JSONValue
    ) -> [JSONValue] {
        let before = from?.arrayValue ?? []
        let after = to?.arrayValue ?? []
        let old = Dictionary(before.compactMap { v in Profile.name(v).map { ($0, v) } }, uniquingKeysWith: { a, _ in a })
        let kept = Set(after.compactMap(Profile.name))
        var out: [JSONValue] = []
        for v in before {
            if let name = Profile.name(v), !kept.contains(name) { out.append(op("remove", name, nil)) }
        }
        for v in after {
            if let name = Profile.name(v), old[name] != v { out.append(op("upsert", name, v)) }
        }
        return out
    }

    static func present(_ v: JSONValue?) -> JSONValue? {
        guard let v, v != .null else { return nil }
        return v
    }
}

/// What an import preview holds, counted for the preview card, and how its result goes into
/// the configuration file. The conversion itself is the kernel's (`config.import`,
/// `subscription.parse`); this only places the converted sections.
public enum ImportPlan {
    /// The sections a provider supplies; a managed file must not have them.
    public static let providerSections = Profile.providerSections

    public struct Counts: Equatable, Sendable {
        public var nodes = 0
        public var groups = 0
        public var sources = 0
        public var rules = 0
        public var skipped = 0
    }

    /// Nodes, groups, node sources, rules and skipped items of a converted configuration.
    public static func counts(_ p: ConfigImportPreview, catalog: Catalog) -> Counts {
        var c = Counts()
        for o in p.fragment.nodes {
            switch catalog.role(o["type"]?.stringValue ?? "") {
            case .direct, .block: break
            default: c.nodes += 1
            }
        }
        c.groups = p.fragment.groups.count
        c.sources = p.fragment.subscriptions.count
        c.rules = p.fragment.rules.count
        c.skipped = skippedItems(p).count + p.report.geoRules.count
        return c
    }

    /// A configuration with only nodes: nothing decides where traffic goes, so the user
    /// picks the group instead of choosing between managing and importing.
    public static func nodesOnly(_ c: Counts) -> Bool { c.rules == 0 && c.groups == 0 && (c.nodes > 0 || c.sources > 0) }

    /// A skipped item: its name, or where it is in the source without one; what it is, why in
    /// words, and the kernel's words for the tooltip.
    public struct SkippedLine: Equatable, Sendable {
        public var name: String
        public var kind: String
        public var reason: String
        public var help: String?
    }

    /// Skipped report items, without the ones the kernel also lists as geographic rules:
    /// those rules appear in both `items` and `geoRules`, and `geoRules` carries more.
    static func skippedItems(_ p: ConfigImportPreview) -> [ConfigImportItem] {
        let geo = Set(p.report.geoRules.map(\.location))
        return p.report.items.filter { $0.status == .skipped && !geo.contains($0.location) }
    }

    /// What the kernel calls the file it is started with while that has no name.
    public static let startupProfile = "默认"

    /// A configuration's name from a file's: no extension, none of / \\ : or a leading
    /// dot, at most 100 bytes, and not one of `taken`.
    public static func profileName(for file: URL, taken: Set<String>) -> String {
        profileName(file.deletingPathExtension().lastPathComponent, taken: taken)
    }

    /// Skipped items with their reasons, geographic rules included once; `nodesOnly` leaves out
    /// what is no node, where only those are asked for.
    public static func skippedLines(_ p: ConfigImportPreview, nodesOnly: Bool = false) -> [SkippedLine] {
        let items = skippedItems(p).filter { !nodesOnly || $0.kind == "node" }.map {
            SkippedLine(name: $0.name ?? $0.location, kind: kindLabel($0.kind), reason: $0.reasonText, help: $0.reasonHelp)
        }
        return nodesOnly ? items : items
            + p.report.geoRules.map { SkippedLine(name: $0.location, kind: $0.rule, reason: $0.reasonText, help: $0.reasonHelp) }
    }

    /// Nodes a list or a source could not take: their names or the line numbers, and why.
    public static func skippedLines(_ skipped: [Skip]) -> [SkippedLine] {
        skipped.map { SkippedLine(name: $0.name ?? "#\($0.index)", kind: kindLabel("node"), reason: $0.reasonText, help: $0.example) }
    }

    /// An import item's kind as the source names it: `node`, `group`, `rule`.
    static func kindLabel(_ kind: String) -> String {
        switch kind {
        case "node": TextTable.text(.objectKind, "node")
        case "group": L("组")
        case "rule": L("单条规则")
        case "subscription": L("节点来源")
        case "setting": L("设置")
        case "rule_set", "rule-provider": TextTable.text(.objectKind, "rule_set")
        case "dns": "DNS"
        default: kind
        }
    }

    /// A new, empty configuration: the endpoints and latency settings of `file` and
    /// nothing that decides where traffic goes, which goes direct; as JSON text.
    public static func blankProfile(from file: JSONValue) -> String {
        text(own(file).merging(["final": .string("direct")]) { $1 })
    }

    /// The configuration in effect of a profile that follows another device, as one that
    /// works where that device is unknown; as JSON text.
    public static func standalone(_ effective: JSONValue) -> String {
        var o = effective.objectValue ?? [:]
        o["follow"] = nil
        return text(o)
    }

    /// What a new configuration keeps of `file`: what no provider supplies.
    private static func own(_ file: JSONValue) -> [String: JSONValue] {
        var o = file.objectValue ?? [:]
        for k in providerSections + ["managed", "follow", "$schema"] { o[k] = nil }
        return o
    }

    private static func text(_ o: [String: JSONValue]) -> String {
        let enc = JSONEncoder()
        enc.outputFormatting = [.prettyPrinted, .sortedKeys, .withoutEscapingSlashes]
        let text = (try? enc.encode(JSONValue.object(o))).flatMap { String(data: $0, encoding: .utf8) } ?? "{}"
        return text + "\n"
    }

    /// A new configuration with the converted sections, and the endpoints and latency
    /// settings of `file`; as JSON text.
    static func profile(_ fragment: ConfigImportFragment, beside file: JSONValue) -> String {
        var o = own(file)
        func list(_ a: [JSONValue]) -> JSONValue? { a.isEmpty ? nil : .array(a) }
        o["nodes"] = list(fragment.nodes)
        o["groups"] = list(fragment.groups)
        o["subscriptions"] = list(fragment.subscriptions)
        o["rules"] = list(fragment.rules)
        o["rule_sets"] = list(fragment.ruleSets)
        o["final"] = .string(fragment.final)
        o["dns"] = fragment.dns.flatMap { $0 == .null ? nil : $0 }
        return text(o)
    }

    /// Where the nodes come from in a nodes-only import.
    public enum Nodes: Equatable, Sendable {
        /// A node source to download (`subscriptions`, type `remote`).
        case source(name: String, url: String)
        /// Nodes converted from text, added to `nodes`.
        case list([JSONValue])
    }

    /// The name of a new group that takes nodes from text.
    public static let newGroup = "导入的节点"

    /// A name for a node source not taken by anything else: what its provider calls it
    /// (`called`), or from its address the host's main label (`airport` for
    /// `sub.airport.example`) or the IP address.
    public static func sourceName(_ url: String, called: String? = nil, taken: Set<String>) -> String {
        if var called, !called.isEmpty {
            // The kernel's names have 64 bytes at most.
            while called.utf8.count > 60 { called.removeLast() }
            return numbered(called, taken: taken)
        }
        let host = URL(string: url)?.host() ?? ""
        let labels = host.split(separator: ".").map(String.init)
        let address = host.contains(":") || labels.last?.allSatisfy(\.isNumber) == true
        let base = address ? host : labels.count >= 2 ? labels[labels.count - 2] : (labels.first ?? "source")
        return numbered(base.isEmpty ? "source" : base, taken: taken)
    }

    /// As the kernel numbers a subscription whose name is taken.
    private static func numbered(_ base: String, taken: Set<String>) -> String {
        taken.contains(base) ? "\(base) (\((2...).first { !taken.contains("\(base) (\($0))") }!))" : base
    }

    static func unique(_ base: String, taken: Set<String>) -> String {
        if !taken.contains(base) { return base }
        var i = 2
        while taken.contains("\(base)-\(i)") { i += 1 }
        return "\(base)-\(i)"
    }

    /// Whether the configuration of `file` follows the one at the address `url` as a whole.
    public static func follows(_ url: String, in file: JSONValue) -> Bool { file["managed"]?["url"]?.stringValue == url }

    /// What the nodes from the address `url` are called where they are in the configuration of
    /// `view` already, from the `provider` it follows as a whole or a subscription.
    static func present(_ url: String, in view: ConfigView, provider: ManagedStatus?) -> String? {
        if follows(url, in: view.file.config) { return provider.map(ConfigText.provider) ?? ConfigText.providerHost(url) }
        return source(from: url, in: ChangeBase(view).config) ?? source(from: url, in: view.config)
    }

    /// The subscription that is from the address `url` already.
    public static func source(from url: String, in config: JSONValue) -> String? {
        (config["subscriptions"]?.arrayValue ?? []).first { $0["url"]?.stringValue == url }.flatMap(Profile.name)
    }

    /// Every name in a configuration's nodes, groups, endpoints and node sources.
    public static func names(_ config: JSONValue) -> Set<String> { Profile.names(config) }

    /// A configuration's name from `base`: none of / \\ : or a leading dot, short enough for
    /// a file, and not one of `taken`. 默认, or nothing left, becomes `fallback`.
    public static func profileName(_ base: String, taken: Set<String>, fallback: String = "") -> String {
        func clean(_ s: String) -> String {
            var s = s.filter { !"/\\:".contains($0) && !$0.isNewline }.trimmingCharacters(in: .whitespaces)
            while s.hasPrefix(".") { s.removeFirst() }
            while s.utf8.count > 90 { s.removeLast() }
            return s == "默认" ? "" : s
        }
        let base = [clean(base), clean(fallback)].first { !$0.isEmpty } ?? "导入的配置"
        var name = base
        var n = 2
        while taken.contains(name) {
            name = "\(base) \(n)"
            n += 1
        }
        return name
    }

    /// Keep names from links intact. Reserve the new group before numbering duplicate nodes.
    private static func groupName(_ name: String, for added: [JSONValue], taken: Set<String>) -> String {
        unique(name, taken: taken.union(added.compactMap(Profile.name)))
    }

    /// Adds nodes to `base` (the file, or the configuration in effect when it is managed):
    /// the nodes go into `group` (an existing group, the new source's own group, or a new
    /// one), all traffic goes to it, and private addresses go direct (they can never be
    /// reached through a remote proxy), the rule shown like any other. Unless it `routes`, where
    /// traffic goes stays as it is.
    public static func addNodes(_ base: JSONValue, nodes: Nodes, group: String, catalog: Catalog, routes: Bool = true) -> JSONValue {
        var o = base.objectValue ?? [:]
        o["managed"] = nil
        var list = Profile.nodes(base)
        var groups = Profile.groups(base)
        var subscriptions = base["subscriptions"]?.arrayValue ?? []
        var taken = names(base)
        var group = group
        var memberNames: [String] = []
        switch nodes {
        case .source(let name, let url):
            subscriptions.append(.object(["type": .string("remote"), "name": .string(name), "url": .string(url)]))
            taken.insert(name)
        case .list(let added):
            if Profile.group(group, in: base) == nil {
                group = groupName(group, for: added, taken: taken)
                taken.insert(group)
            }
            for case .object(var n) in added {
                let name = unique(n["name"]?.stringValue ?? "node", taken: taken)
                taken.insert(name)
                n["name"] = .string(name)
                list.append(.object(n))
                memberNames.append(name)
            }
        }
        if let i = groups.firstIndex(where: { Profile.name($0) == group }), case .object(var g) = groups[i] {
            // An existing group takes the new nodes as members, or the source.
            switch nodes {
            case .source(let name, _):
                g["members"] = .array((g["members"]?.arrayValue ?? []) + [.object(["subscription": .string(name)])])
            case .list:
                g["members"] = .array((g["members"]?.arrayValue ?? []) + memberNames.map(JSONValue.string))
            }
            groups[i] = .object(g)
        } else if case .list = nodes {
            // A group without `type` is a manual selector, as a new group on the nodes page.
            groups.append(.object(["name": .string(group), "members": .array(memberNames.map(JSONValue.string))]))
        }
        o["nodes"] = list.isEmpty ? nil : .array(list)
        o["groups"] = groups.isEmpty ? nil : .array(groups)
        o["subscriptions"] = subscriptions.isEmpty ? nil : .array(subscriptions)
        if !routes { return .object(o) }
        // `direct` is built in unless something else took the name.
        let direct = list.first { catalog.role($0["type"]?.stringValue ?? "") == .direct }.flatMap(Profile.name)
            ?? (taken.contains("direct") ? nil : "direct")
        var rules = Profile.rules(base)
        if let direct, !rules.contains(where: { $0["ip_is_private"] == .bool(true) }) {
            rules.insert(.object(["name": .string(privateRule), "ip_is_private": .bool(true), "to": .string(direct)]), at: 0)
        }
        o["rules"] = rules.isEmpty ? nil : .array(rules)
        o["final"] = .string(group)
        return .object(o)
    }

    /// Source membership and a source's own selector are independent. Preserve the
    /// default for existing callers and omit the flag on older configurations.
    public static func addSource(
        _ file: JSONValue, name: String, url: String, into group: String?, createGroup: Bool = true
    ) -> JSONValue {
        var o = file.objectValue ?? [:]
        var subscriptions = o["subscriptions"]?.arrayValue ?? []
        var source: [String: JSONValue] = ["type": .string("remote"), "name": .string(name), "url": .string(url)]
        if !createGroup { source["create_group"] = .bool(false) }
        subscriptions.append(.object(source))
        o["subscriptions"] = .array(subscriptions)
        if let group, var groups = o["groups"]?.arrayValue,
            let i = groups.firstIndex(where: { Profile.name($0) == group }), case .object(var g) = groups[i]
        {
            g["members"] = .array((g["members"]?.arrayValue ?? []) + [.object(["subscription": .string(name)])])
            groups[i] = .object(g)
            o["groups"] = .array(groups)
        }
        return .object(o)
    }

    /// The name of the rule that sends private addresses direct.
    public static let privateRule = "私有地址"

    /// The groups nodes can go into: the new source's own group first (or a new group for
    /// nodes from text), then the existing ones.
    public static func groupChoices(nodes: Nodes, existing: [String], taken: Set<String>) -> [String] {
        switch nodes {
        case .source(let name, _): [name] + existing.filter { $0 != name }
        case .list(let added): [groupName(newGroup, for: added, taken: taken.union(existing))] + existing
        }
    }
}
