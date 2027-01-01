import Foundation
import RivuletControl

/// How a latency result is shown. Same thresholds as the panel (`panel/src/lib/nodes.ts`):
/// only the dot is coloured; below 300 ms fast, below 800 ms usable, from 800 ms or on
/// failure slow.
public enum LatencyTone: Equatable, Sendable {
    case none, fast, usable, slow

    /// On the unified latency, one round trip. Most proxies sit a border or an ocean away,
    /// so 300 ms is still good; past 800 ms browsing feels it.
    public static let fastBelowMs: UInt64 = 300
    public static let slowFromMs: UInt64 = 800

    public init(_ r: LatencyResult?) {
        guard let r else {
            self = .none
            return
        }
        guard let ms = LatencyText.ms(r) else {
            self = .slow
            return
        }
        self = ms < Self.fastBelowMs ? .fast : ms < Self.slowFromMs ? .usable : .slow
    }
}

public enum LatencyText {
    public static var testAction: String { L("测速操作") }

    /// `8.4 ms`, `42 ms`, `<1 ms`, or the failure in a word or two: `连接超时`, `状态码 503`.
    public static func short(_ r: LatencyResult?) -> String {
        guard let r else { return "—" }
        if let e = r.error {
            // The stage that ran out of time, without the limit, to stay short.
            if e.code == .latencyTimeout {
                return timeout(e.params?["stage"]?.stringValue, language: .current)
            }
            if let code = e.code, let phrase = ReasonText.phrase(code, e.params ?? [:]) { return phrase }
            if e.kind == .status, let s = r.status { return TextTable.text(.reason, "latency.status", ["status": "\(s)"]) }
            return label(e.kind)
        }
        return figure(r).map { $0 + " " + Format.msUnit } ?? "—"
    }

    /// Stage names need different grammatical forms here and in the timing breakdown.
    package static func timeout(_ stage: String?, language: RivuletLanguage) -> String {
        switch stage {
        case "connect": language.localized("建连超时")
        case "resolve": language.localized("解析超时")
        case "tls": language.localized("握手超时")
        case "http": language.localized("请求超时")
        default: language.localized("超时短标题")
        }
    }

    /// The figure shown, in whole milliseconds for the colour: the unified latency (a second
    /// request on the same connection), or the new connection's when the second request did
    /// not succeed; nothing for a failed test.
    public static func ms(_ r: LatencyResult) -> UInt64? {
        r.error == nil ? r.unifiedMs ?? r.coldMs : nil
    }

    /// The same as a number without the unit: one decimal below 10 ms when the kernel
    /// reports microseconds (`8.4`, `42`), whole milliseconds when it does not (`8`, `<1`).
    public static func figure(_ r: LatencyResult) -> String? {
        guard r.error == nil else { return nil }
        if let u = r.unifiedMs { return Format.msFigure(us: r.unifiedUs, ms: u) }
        return r.coldMs.map { Format.msFigure(us: r.coldUs, ms: $0) }
    }

    /// The figure as a value for a gauge, in milliseconds.
    public static func value(_ r: LatencyResult) -> Double? {
        guard r.error == nil else { return nil }
        if let u = r.unifiedMs { return r.unifiedUs.map { Double($0) / 1000 } ?? Double(u) }
        return r.coldMs.map { ms in r.coldUs.map { Double($0) / 1000 } ?? Double(ms) }
    }

    /// `统一延迟 71 ms · 新建连接 213 ms`, or the new connection's alone when the second
    /// request failed; nil for a failed test.
    public static func figures(_ r: LatencyResult) -> String? {
        guard r.error == nil, let cold = r.coldMs else { return nil }
        let coldText = Format.ms(us: r.coldUs, ms: cold)
        return r.unifiedMs.map { L("统一延迟 %@ · 新建连接 %@", Format.ms(us: r.unifiedUs, ms: $0), coldText) }
            ?? L("新建连接 %@（第二个请求没有成功，没有统一延迟）", coldText)
    }

    /// `解析 0.4 · 连接 202 · 握手 61 · 请求 61 ms`: the new connection's stages that
    /// completed, or nil.
    public static func stages(_ r: LatencyResult) -> String? {
        guard let s = r.segments else { return nil }
        let parts = segments(s).map { "\($0.label) \($0.us == nil ? "\($0.ms)" : Format.msFigure(us: $0.us, ms: $0.ms))" }
        return parts.isEmpty ? nil : parts.joined(separator: " · ") + " " + Format.msUnit
    }

    /// The stages that completed, in order, with both of the kernel's figures.
    public static func segments(_ s: LatencySegments) -> [(label: String, ms: UInt64, us: UInt64?)] {
        let all: [(String, UInt64?, UInt64?)] = [
            (TextTable.text(.stage, "resolve"), s.resolveMs, s.resolveUs), (L("连接"), s.connectMs, s.connectUs), (TextTable.text(.stage, "tls"), s.handshakeMs, s.handshakeUs),
            (TextTable.text(.word, "latency_stage.http"), s.requestMs, s.requestUs),
        ]
        return all.compactMap { label, ms, us in ms.map { (label, $0, us) } }
    }

    public static func label(_ k: LatencyErrorKind) -> String {
        switch k {
        case .timeout: TextTable.text(.word, "io_kind.timed out")
        case .connect: TextTable.text(.reason, "latency.connect")
        case .tls: TextTable.text(.reason, "latency.tls")
        case .http: TextTable.text(.reason, "latency.http")
        case .status: TextTable.text(.reason, "latency.status/unknown")
        case .blocked: TextTable.text(.reason, "latency.blocked")
        case .unknown(let v): v
        }
    }

    /// The details, as the panel's tooltip: when, the unified and the new connection's
    /// latency, the new connection's stages, against what, and the error.
    public static func detail(_ r: LatencyResult?, now: Date) -> String {
        guard let r else { return L("还没有测过") }
        var lines = [L("测于 %@（%@）", Format.clock(r.testedAtMs), Format.ago(r.testedAtMs, now: now))]
        if let f = figures(r) { lines.append(f) }
        if let s = stages(r) { lines.append(L("新建连接各段：%@", s)) }
        var target = r.url
        if let st = r.status, r.error == nil { target += L("，状态码 %@", st) }
        lines.append(target)
        if let e = r.error {
            lines.append(e.code == nil ? label(e.kind) : e.reasonText)
            if let english = e.reasonHelp { lines.append(english) }
        }
        return lines.joined(separator: "\n")
    }
}

/// What the app keeps from the configuration: its nodes, groups and endpoints, their roles
/// from the schema's catalog, and the order of the groups.
public struct ConfigSummary: Equatable, Sendable {
    /// A node, group or endpoint as configured, or a built-in one.
    public struct Component: Equatable, Sendable, Identifiable {
        public var name: String
        public var type: String
        public var kind: Catalog.TypeSpec.Kind
        public var value: JSONValue
        /// Built in (`direct`, `block`) rather than declared.
        public var builtin = false
        public var id: String { name }
    }

    public var groups: [String] = []
    public var types: [String: String] = [:]
    public var roles: [String: Catalog.Role] = [:]
    /// Nodes, groups, then endpoints, in configuration order; then the built-in ones not
    /// declared.
    public private(set) var components: [Component] = []
    /// Modes named by rules.
    public var ruleModes: Set<String> = []
    /// Mixed and HTTP inbounds, which the system proxy can point at.
    public var proxyInbounds: [String] = []
    /// Node sources (`subscriptions`), in configuration order. Each has a group of its own,
    /// by the same name.
    public var subscriptions: [String] = []
    /// Where what no rule matches goes, and where a mode's own rule sends everything.
    private var final: String?
    private var modeExits: [String: String] = [:]
    /// Where each name is in ``components``.
    private var positions: [String: Int] = [:]

    public init(groups: [String] = [], types: [String: String] = [:], roles: [String: Catalog.Role] = [:], ruleModes: Set<String> = []) {
        self.groups = groups
        self.types = types
        self.roles = roles
        self.ruleModes = ruleModes
    }

    /// The summary of `config`, with the inbounds the device settings declare.
    public init(config: JSONValue, device: JSONValue = .null, catalog: Catalog) {
        for kind in Catalog.TypeSpec.Kind.allCases {
            for o in config[kind.section]?.arrayValue ?? [] {
                // A group may leave out its type: it is then a manual selector.
                guard let name = Profile.name(o), let type = o["type"]?.stringValue ?? (kind == .group ? "selector" : nil) else { continue }
                types[name] = type
                let role: Catalog.Role = switch kind {
                case .group: .group
                case .endpoint: .endpoint
                case .node: catalog.role(type)
                }
                roles[name] = role
                if role == .group { groups.append(name) }
                if positions[name] == nil { positions[name] = components.count }
                components.append(Component(name: name, type: type, kind: kind, value: o))
            }
        }
        for (name, role) in Profile.builtins where positions[name] == nil {
            types[name] = name
            roles[name] = role
            positions[name] = components.count
            components.append(Component(name: name, type: name, kind: .node, value: .object(["name": .string(name), "type": .string(name)]), builtin: true))
        }
        func visit(_ c: JSONValue?) {
            guard let c else { return }
            switch c["mode"] {
            case .string(let m)?: ruleModes.insert(m)
            case .array(let a)?: for m in a { if let s = m.stringValue { ruleModes.insert(s) } }
            default: break
            }
            for k in ["any", "all"] { for sub in c[k]?.arrayValue ?? [] { visit(sub) } }
            visit(c["not"])
        }
        for r in Profile.rules(config) { visit(r) }
        for rule in Profile.rules(config) {
            // One with another condition takes only a part.
            guard let to = rule["to"]?.stringValue, let keys = rule.objectValue?.keys,
                  Set(keys).isSubset(of: ["name", "mode", "to"]) else { continue }
            let names = rule["mode"]?.stringValue.map { [$0] } ?? rule["mode"]?.arrayValue?.compactMap(\.stringValue) ?? []
            for name in names where modeExits[name] == nil { modeExits[name] = to }
        }
        final = Profile.final(config)
        subscriptions = (config["subscriptions"]?.arrayValue ?? []).compactMap(Profile.name)
        proxyInbounds = DeviceShape.proxyInbounds(device)
    }

    /// The node, group or endpoint with this name.
    public func component(_ name: String) -> Component? {
        positions[name].map { components[$0] }
    }

    /// Where most of the traffic goes in `mode`.
    func exit(in mode: String?) -> String? { mode.flatMap { modeExits[$0] } ?? final }

    /// The modes to offer: always `rule` (the kernel's default, which rules rarely name),
    /// then `global` and `direct` when known, then the rest by name; the current mode is
    /// always included.
    public func modes(current: String?) -> [String] {
        var found = ruleModes
        found.insert("rule")
        if let current { found.insert(current) }
        let preferred = ["rule", "global", "direct"]
        return preferred.filter(found.contains) + found.subtracting(preferred).sorted()
    }
}

/// Keeps a copy of an endpoint's Tailscale status current from `tailscale_status` events,
/// as the schema describes: top-level fields as they come; the whole peer list when
/// `complete`, otherwise peers replaced or added by `id` and the `removed` ones dropped.
public enum TailscaleMerge {
    public static func apply(_ update: TailscaleStatusUpdate, to current: TailscaleStatus?) -> TailscaleStatus {
        var peers: [TailscalePeer]
        if update.complete == true || current == nil {
            peers = update.peers
        } else {
            peers = current!.peers
            let removed = Set(update.removed ?? [])
            peers.removeAll { removed.contains($0.id) }
            for p in update.peers {
                if let i = peers.firstIndex(where: { $0.id == p.id }) { peers[i] = p } else { peers.append(p) }
            }
            peers.sort { $0.name < $1.name }
        }
        return TailscaleStatus(
            configuredExitNode: update.configuredExitNode, error: update.error, exitNode: update.exitNode, exitNodeOff: update.exitNodeOff, homeRelay: update.homeRelay, homeRelayName: update.homeRelayName,
            loginLapsed: update.loginLapsed, loginUrl: update.loginUrl, magicDnsSuffix: update.magicDnsSuffix, name: update.name, node: update.node, peers: peers,
            portMapping: update.portMapping, state: update.state, taildrop: update.taildrop, wakeRelay: update.wakeRelay)
    }
}

/// The nodes page's orders.
public enum NodeMarks {
    public enum Order: String, CaseIterable, Sendable {
        case config, latency, name

        public var label: String {
            switch self {
            case .config: L("原顺序")
            case .latency: L("延迟")
            case .name: L("名称")
            }
        }
    }

    /// `tags` filtered by `search` (case-insensitive, on the name) and put in `order`. By
    /// latency, tested ones come first from fastest; failed and untested keep their order
    /// after them.
    public static func arrange(
        _ tags: [String], search: String, order: Order, latency: (String) -> LatencyResult?
    ) -> [String] {
        let q = search.trimmingCharacters(in: .whitespaces)
        let found = q.isEmpty ? tags : tags.filter { $0.localizedCaseInsensitiveContains(q) }
        switch order {
        case .config:
            return found
        case .name:
            return found.sorted { $0.localizedStandardCompare($1) == .orderedAscending }
        case .latency:
            let indexed = found.enumerated().map { ($0.offset, $0.element, latency($0.element).flatMap(LatencyText.value)) }
            return indexed.sorted { a, b in
                switch (a.2, b.2) {
                case let (x?, y?): return x != y ? x < y : a.0 < b.0
                case (_?, nil): return true
                case (nil, _?): return false
                case (nil, nil): return a.0 < b.0
                }
            }.map(\.1)
        }
    }
}

/// A group's name filters over a source's nodes, as the kernel applies them: kept when the
/// name matches `include` (or it is empty) and does not match `exclude`.
public enum GroupFilter {
    /// The names that pass, or nil when a pattern is not a valid regular expression.
    public static func passing(_ names: [String], include: String, exclude: String) -> [String]? {
        func regex(_ p: String) -> NSRegularExpression?? {
            p.isEmpty ? .some(nil) : (try? NSRegularExpression(pattern: p)).map { .some($0) }
        }
        guard let inc = regex(include), let exc = regex(exclude) else { return nil }
        func hit(_ r: NSRegularExpression?, _ s: String) -> Bool {
            guard let r else { return false }
            return r.firstMatch(in: s, range: NSRange(s.startIndex..., in: s)) != nil
        }
        return names.filter { (inc == nil || hit(inc, $0)) && !hit(exc, $0) }
    }
}

/// A source's nodes are named `<source>/<name>` in effect; inside the source the prefix
/// says nothing, and on a narrow tile it pushed the name out.
public enum NodeName {
    public static func short(_ tag: String, source: String) -> String {
        let prefix = source + "/"
        return tag.hasPrefix(prefix) ? String(tag.dropFirst(prefix.count)) : tag
    }

    /// Without any of the sources' prefixes.
    public static func short(_ tag: String, sources: [String]) -> String {
        for s in sources where tag.hasPrefix(s + "/") { return String(tag.dropFirst(s.count + 1)) }
        return Labels.outbound(tag)
    }
}


/// A group's name filter split in two: what the user wrote, and the exact names picked one
/// at a time, kept at the end as `^(?:a|b)$` so the kernel still gets one regex.
public struct NamePattern: Equatable, Sendable {
    public var custom: String
    public var names: [String]

    public init(custom: String = "", names: [String] = []) {
        self.custom = custom
        self.names = names
    }

    public init(_ pattern: String) {
        self.init(custom: pattern)
        var start = pattern.startIndex
        while let r = pattern.range(of: "^(?:", range: start..<pattern.endIndex) {
            let atTop = r.lowerBound == pattern.startIndex || pattern[pattern.index(before: r.lowerBound)] == "|"
            if atTop, pattern.hasSuffix(")$"), let list = Self.split(pattern[r.upperBound..<pattern.index(pattern.endIndex, offsetBy: -2)]) {
                custom = r.lowerBound == pattern.startIndex ? "" : String(pattern[..<pattern.index(before: r.lowerBound)])
                names = list
                return
            }
            start = r.upperBound
        }
    }

    public var isEmpty: Bool { custom.isEmpty && names.isEmpty }

    public var pattern: String {
        let exact = names.isEmpty ? nil : "^(?:" + names.map(Self.escape).joined(separator: "|") + ")$"
        return [custom.isEmpty ? nil : custom, exact].compactMap { $0 }.joined(separator: "|")
    }

    private static let meta = Set("\\.+*?()|[]{}^$")
    /// The kernel also escapes these, which need none.
    private static let escaped = meta.union("#&-~")

    static func escape(_ s: String) -> String {
        String(s.flatMap { meta.contains($0) ? ["\\", $0] : [$0] })
    }

    /// Escaped names separated by bare `|`; nil when something else is in there.
    private static func split(_ body: Substring) -> [String]? {
        var out: [String] = []
        var cur = ""
        var escaped = false
        for c in body {
            if escaped {
                guard Self.escaped.contains(c) else { return nil }
                cur.append(c)
                escaped = false
            }
            else if c == "\\" { escaped = true }
            else if c == "|" { out.append(cur); cur = "" }
            else if meta.contains(c) { return nil }
            else { cur.append(c) }
        }
        if escaped { return nil }
        out.append(cur)
        return out.contains("") ? nil : out
    }
}

/// Which source nodes a group takes. The kernel takes sources whole and narrows them by
/// one include and one exclude pattern shared by all of the group's sources; picking a
/// single node is spelled as exact names in those patterns.
public struct GroupPick: Sendable {
    public enum State: Sendable { case none, some, all }

    public var sources: [String]
    public var include: NamePattern
    public var exclude: NamePattern
    /// Each source's node names, as the filters see them.
    public let nodes: @Sendable (String) -> [String]

    public init(sources: [String], include: String, exclude: String, nodes: @escaping @Sendable (String) -> [String]) {
        self.sources = sources
        self.include = NamePattern(include)
        self.exclude = NamePattern(exclude)
        self.nodes = nodes
    }

    public func passing(_ src: String) -> [String] {
        sources.contains(src) ? GroupFilter.passing(nodes(src), include: include.pattern, exclude: exclude.pattern) ?? [] : []
    }

    public func state(_ src: String) -> State {
        let n = passing(src).count
        return n == 0 ? .none : n == nodes(src).count ? .all : .some
    }

    public func takes(_ src: String, _ name: String) -> Bool { passing(src).contains(name) }

    /// The source whole, or none of it.
    public mutating func toggle(_ src: String) {
        if state(src) == .all {
            sources.removeAll { $0 == src }
        } else {
            let all = nodes(src)
            if !sources.contains(src) { sources.append(src) }
            exclude.names.removeAll { all.contains($0) }
            if !include.isEmpty {
                if include.custom.isEmpty {
                    // Spell the other sources' picks as what they leave out, so the
                    // include can go and this source passes whole.
                    for s in sources where s != src {
                        let kept = passing(s)
                        add(nodes(s).filter { !kept.contains($0) }, to: \.exclude)
                    }
                    include = NamePattern()
                } else {
                    add(all, to: \.include)
                }
            }
        }
        tidy()
    }

    /// One node in or out.
    public mutating func toggle(_ src: String, _ name: String) {
        if takes(src, name) {
            include.names.removeAll { $0 == name }
            if takes(src, name) { add([name], to: \.exclude) }
        } else if !sources.contains(src) {
            let alone = sources.isEmpty
            sources.append(src)
            exclude.names.removeAll { $0 == name }
            if include.isEmpty && alone {
                include.names = [name]
            } else {
                if !include.isEmpty { add([name], to: \.include) }
                add(passing(src).filter { $0 != name }, to: \.exclude)
            }
        } else {
            exclude.names.removeAll { $0 == name }
            if !takes(src, name) && !include.isEmpty { add([name], to: \.include) }
        }
        tidy()
    }

    private mutating func add(_ names: [String], to key: WritableKeyPath<GroupPick, NamePattern>) {
        for n in names where !self[keyPath: key].names.contains(n) { self[keyPath: key].names.append(n) }
    }

    /// Drop sources left with nothing, names no taken source has, and an include that no
    /// longer narrows anything.
    private mutating func tidy() {
        let current = self
        sources.removeAll { current.passing($0).isEmpty }
        let known = Set(sources.flatMap(nodes))
        include.names.removeAll { !known.contains($0) }
        exclude.names.removeAll { !known.contains($0) }
        if include.custom.isEmpty, !include.names.isEmpty {
            let without = GroupPick(sources: sources, include: "", exclude: exclude.pattern, nodes: nodes)
            if sources.allSatisfy({ without.passing($0) == passing($0) }) { include.names = [] }
        }
    }
}
