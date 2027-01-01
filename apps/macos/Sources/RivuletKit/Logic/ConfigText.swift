import Foundation
import RivuletControl

/// The configuration's history and plans in words, for the config page.
public enum ConfigText {
    /// Where a generation came from: `启动`, `写进配置文件`, `临时修改`.
    public static func source(_ s: HistorySource?) -> String {
        switch s {
        case .startup?: L("启动")
        case .startupChanged?: L("启动时配置变了")
        case .apply?: L("重新读取配置文件")
        case .write?: L("改了配置文件")
        case .rollback?: L("回到以前的版本")
        case .overlayAdded?: TextTable.text(.word, "state_store.overlays")
        case .overlayRemoved?: L("撤销临时修改")
        case .overlayExpired?: L("临时修改到期")
        case .managedUpdate?: L("订阅更新")
        case .takeover?: L("改成自定义")
        case .handBack?: L("改回跟随机场")
        case .followUpdate?: L("跟随更新")
        case .conversion?: L("转换旧格式")
        case .device?: L("本机设置")
        case .profileSwitch?: L("切换配置")
        case let source?: source.rawValue
        case nil: TextTable.text(.event, "config_applied")
        }
    }

    /// JSONC text as a value: comments and trailing commas dropped; nil when it does not
    /// parse.
    public static func parse(_ text: String) -> JSONValue? {
        var out = ""
        var it = Array(text)
        var i = 0
        var inString = false
        while i < it.count {
            let c = it[i]
            if inString {
                out.append(c)
                if c == "\\", i + 1 < it.count { out.append(it[i + 1]); i += 2; continue }
                if c == "\"" { inString = false }
                i += 1
                continue
            }
            if c == "\"" { inString = true; out.append(c); i += 1; continue }
            if c == "/", i + 1 < it.count, it[i + 1] == "/" {
                while i < it.count, it[i] != "\n" { i += 1 }
                continue
            }
            if c == "/", i + 1 < it.count, it[i + 1] == "*" {
                i += 2
                while i + 1 < it.count, !(it[i] == "*" && it[i + 1] == "/") { i += 1 }
                i += 2
                continue
            }
            out.append(c)
            i += 1
        }
        it = Array(out)
        // A comma before a closing bracket.
        var cleaned = ""
        inString = false
        for (j, c) in it.enumerated() {
            if inString {
                cleaned.append(c)
                if c == "\"" && (j == 0 || it[j - 1] != "\\") { inString = false }
                continue
            }
            if c == "\"" { inString = true }
            if c == "," {
                var k = j + 1
                while k < it.count, it[k].isWhitespace { k += 1 }
                if k < it.count, it[k] == "}" || it[k] == "]" { continue }
            }
            cleaned.append(c)
        }
        return try? JSONDecoder().decode(JSONValue.self, from: Data(cleaned.utf8))
    }

    /// What the provider a configuration follows is called everywhere: as it calls itself, else
    /// its host.
    public static func provider(_ m: ManagedStatus) -> String { m.name ?? providerHost(m.source) }

    /// The overview never needs the path, credentials, or query string.
    public static func providerHost(_ address: String) -> String {
        guard let parts = URLComponents(string: address),
              ["http", "https"].contains(parts.scheme?.lowercased() ?? ""),
              let host = parts.host, !host.isEmpty, !host.contains(where: { "/?#@".contains($0) || $0.isWhitespace }) else {
            return L("订阅地址")
        }
        return host
    }

    /// What a configuration holds, counted for its overview.
    public struct Contents: Equatable, Sendable {
        public var sources = 0
        public var nodes = 0
        public var groups = 0
        public var rules = 0
        public var ruleSets = 0
        public var endpoints = 0
        public var dnsServers = 0
        public var managed: String?
    }

    /// `brought` says how many nodes a subscription brought: they are the configuration's as
    /// much as those it lists.
    public static func contents(_ config: JSONValue, catalog: Catalog, brought: (String) -> Int = { _ in 0 }) -> Contents {
        var c = Contents()
        c.managed = config["managed"]?["url"]?.stringValue.map(providerHost)
        c.sources = config["subscriptions"]?.arrayValue?.count ?? 0
        for o in Profile.nodes(config) {
            switch catalog.role(o["type"]?.stringValue ?? "") {
            case .direct, .block: break
            default: c.nodes += 1
            }
        }
        c.nodes += (config["subscriptions"]?.arrayValue ?? []).compactMap(Profile.name).map(brought).reduce(0, +)
        c.groups = Profile.groups(config).count
        c.endpoints = Profile.endpoints(config).count
        c.rules = Profile.rules(config).count
        c.ruleSets = config["rule_sets"]?.arrayValue?.count ?? 0
        c.dnsServers = config["dns"]?["servers"]?.arrayValue?.count ?? 0
        return c
    }

    /// A problem the kernel found in a configuration text: where, and what.
    public struct Problem: Equatable, Sendable, Identifiable {
        public var line: Int?
        public var column: Int?
        public var message: String
        /// The kernel's English words, where they say more.
        public var help: String?
        public var id: String { "\(line ?? 0):\(column ?? 0):\(message)" }
    }

    /// What the kernel found wrong with a text, each with its place.
    @MainActor public static func problems(_ error: any Error) -> [Problem] {
        let found = (error as? RpcError)?.diagnostics ?? []
        guard found.isEmpty else {
            return found.map { Problem(line: Int(clamping: $0.line), column: Int(clamping: $0.column), message: $0.place, help: $0.reasonHelp) }
        }
        return problems(KernelStore.message(error))
    }

    /// The kernel's `file:line:column: path: message` lines as problems; a message without
    /// a position is one problem as it is. The closing count line is left out.
    public static func problems(_ message: String) -> [Problem] {
        var out: [Problem] = []
        for raw in message.split(separator: "\n").map(String.init) {
            let line = raw.trimmingCharacters(in: .whitespaces)
            if line.isEmpty || line.hasSuffix("problems)") || line.hasSuffix("problem)") { continue }
            if let m = line.firstMatch(of: /:(\d+):(\d+): (.*)$/) {
                out.append(Problem(line: Int(m.1), column: Int(m.2), message: String(m.3)))
            } else {
                out.append(Problem(line: nil, column: nil, message: line))
            }
        }
        return out.isEmpty ? [Problem(line: nil, column: nil, message: message)] : out
    }

    /// The kernel folds unchanged generations into the preceding change,
    /// keeping its source under the latest number. Before the first retained
    /// generation there is no way to tell what has been dropped.
    static func made(_ change: ConfigChange, in history: [HistoryEntry]) -> HistoryEntry? {
        guard let first = history.first, first.generation <= change.generation,
              let entry = history.first(where: { $0.generation >= change.generation }) else { return nil }
        // Older kernels supplied only a number. Only an exact match is safe.
        guard let source = change.source else { return entry.generation == change.generation ? entry : nil }
        guard entry.source == source || (entry.source == .handBack && source == .write) else { return nil }
        return entry
    }

    /// Startup and changes to this device say nothing about edits to the configuration.
    static func saysWhatChanged(_ entry: HistoryEntry) -> Bool {
        switch entry.source {
        case .startup, .startupChanged, .device: false
        default: entry.switched == true || changes(entry) != unchanged
        }
    }

    /// Whether a version changed anything the history should show.
    public static func changesSomething(_ e: HistoryEntry) -> Bool {
        handsOver(e) || e.ended?.isEmpty == false || changes(e) != unchanged
    }

    /// Whether a version made the rules the user's own or the provider's again: its source says
    /// that, and more than which of them differ.
    private static func handsOver(_ e: HistoryEntry) -> Bool { e.source == .takeover || e.source == .handBack }

    /// A version in two lines, what says most first: what it changed, then how it was made. Which
    /// configuration came into use, whose the rules became and what a temporary change is for say
    /// more than which parts of it differ.
    public static func version(_ e: HistoryEntry) -> (title: String, detail: String?) {
        let changes = changes(e), source = source(e.source), temporary = TextTable.text(.word, "state_store.overlays")
        func ended(_ key: String) -> String? {
            let notes = (e.ended ?? []).compactMap(\.note)
            return notes.isEmpty ? nil : notes.map { TextTable.text(.message, key, ["note": $0]) }.joined(separator: L("，"))
        }
        if e.switched == true, e.profile != nil { return (changes, e.source == .profileSwitch ? nil : source) }
        if handsOver(e) { return (source, changes == unchanged ? nil : changes) }
        switch e.source {
        case .overlayAdded?: if let note = e.overlays?.last?.note { return (note, temporary) }
        case .overlayRemoved?: if let undone = ended("history_overlay_undone") { return (undone, temporary) }
        case .overlayExpired?: if let expired = ended("history_overlay_expired") { return (expired, temporary) }
        default: break
        }
        return (changes, source)
    }

    /// The versions the history lists: the current one, and those that changed something.
    public static func history(_ entries: [HistoryEntry], current: UInt64?) -> [HistoryEntry] {
        entries.filter { $0.generation == current || changesSomething($0) }
    }

    /// What a version changed in the configuration, then what else it changed (`本机设置变了`).
    public static func changes(_ e: HistoryEntry) -> String {
        if e.switched == true {
            return e.profile.map { TextTable.text(.message, "history_switched", ["profile": $0]) } ?? source(.profileSwitch)
        }
        let layers = (e.changed ?? []).map(layer)
        let text = changes(e.changes)
        guard !layers.isEmpty else { return text }
        // Device settings changed alone: what follows from them is not the configuration's.
        if e.source == .device, e.changed == [.device], text != unchanged { return L("本机设置：%@", text) }
        return ((text == unchanged ? [] : [text]) + layers).joined(separator: L("，"))
    }

    static func layer(_ l: HistoryLayer) -> String {
        switch l {
        case .device: L("本机设置变了")
        case .overlays: L("临时修改变了")
        case .baseDir: L("规则集目录变了")
        case .managed: L("订阅地址变了")
        case .config: L("配置变了")
        case .unknown(let raw): raw
        }
    }

    /// What a plan changes, in a line: `修改 proxy、新增 hk-2；路由规则变了`.
    public static func changes(_ p: Plan) -> String {
        func named(_ change: Change) -> (names: [String], count: Int) {
            let names = p.components.filter { $0.change == change }.map(\.name)
            return (names, names.count)
        }
        return changes(
            added: named(.added), modified: named(.modified), removed: named(.removed), routeRules: p.routeRulesChanged,
            routeSettings: p.routeSettingsChanged, dns: p.dnsRulesChanged || p.dnsSettingsChanged, subscriptions: p.subscriptionsChanged,
            latencyTest: p.latencyTestChanged, control: p.controlChanged)
    }

    /// The same for a version: `加了「远山网络」的 6 个节点，example.com 改走 直连`.
    static func changes(_ c: HistoryChanges) -> String {
        func named(_ change: HistoryVerb) -> (names: [String], count: Int) {
            let items = c.items.filter { $0.change == change && $0.kind != .rule && $0.kind != .subscription }
            return (items.flatMap(\.names), items.reduce(0) { $0 + Int($1.count) })
        }
        let sources = c.items.filter { $0.kind == .subscription }.map(sources)
        var rules = c.items.filter { $0.kind == .rule }.flatMap(rules)
        for note in c.ruleNotes ?? [] {
            let key = note.first == note.last ? "history_rule_note" : note.below == true ? "history_rule_footer" : "history_rule_heading"
            rules.append(TextTable.text(.message, key, ["first": String(note.first + 1), "last": String(note.last + 1)]))
        }
        if c.rulesMoved { rules.append(TextTable.text(.message, "history_rules_moved")) }
        let final = c.final.map { TextTable.text(.message, "history_final", ["outbound": Labels.outbound($0)]) }
        return changes(
            sources: sources, added: named(.added), modified: named(.modified), removed: named(.removed),
            rules: rules + [final].compactMap { $0 }, routeRules: c.routeRulesChanged && rules.isEmpty,
            routeSettings: c.routeSettingsChanged && final == nil, dns: c.dnsRulesChanged || c.dnsSettingsChanged,
            subscriptions: c.subscriptionsChanged && sources.isEmpty, latencyTest: c.latencyTestChanged, control: c.controlChanged)
    }

    /// `加了「远山网络」的 6 个节点`.
    private static func sources(_ c: HistoryChange) -> String {
        let counted = c.nodes != nil || c.change == .modified
        return TextTable.text(
            .message, "history_source_\(c.change.rawValue)\(counted ? "" : "/unknown")",
            ["name": c.names.joined(separator: L("」「")), "count": String(c.nodes ?? 0)])
    }

    /// What became of rules: of a few each, of more how many.
    private static func rules(_ c: HistoryChange) -> [String] {
        guard c.count <= 2, let rules = c.rules, !rules.isEmpty else {
            return [TextTable.text(.message, "history_rules_\(c.change.rawValue)", ["count": String(c.count)])]
        }
        return rules.map { rule($0, c.change) }
    }

    /// `example.com 改走 直连`.
    private static func rule(_ r: HistoryRule, _ change: HistoryVerb) -> String {
        let what = ["what": RuleText.brief(r)]
        guard change == .added || change == .modified else { return TextTable.text(.message, "history_rule_\(change.rawValue)", what) }
        if r.rejects == true || r.to == "block" { return TextTable.text(.message, "history_rule_blocked", what) }
        guard let to = r.to else { return TextTable.text(.message, "history_rule_modified", what) }
        return TextTable.text(.message, "history_rule_to", what.merging(["outbound": Labels.outbound(to)]) { $1 })
    }

    static let unchanged = L("没有实质变化")

    private static func changes(
        sources: [String] = [], added: (names: [String], count: Int), modified: (names: [String], count: Int), removed: (names: [String], count: Int),
        rules: [String] = [], routeRules: Bool, routeSettings: Bool, dns: Bool, subscriptions: Bool, latencyTest: Bool, control: Bool
    ) -> String {
        var parts = sources + [(TextTable.text(.reason, "component.added"), added), (L("修改"), modified), (L("去掉"), removed)].compactMap { verb, what in
            what.count == 0 ? nil : "\(verb) \(what.names.prefix(3).joined(separator: L("、")))\(what.count > 3 ? L(" 等 %@ 个", what.count) : "")"
        }
        parts += rules
        if routeRules { parts.append(L("路由规则变了")) }
        if routeSettings { parts.append(L("路由设置变了")) }
        if dns { parts.append(L("DNS 变了")) }
        if subscriptions { parts.append(L("节点来源变了")) }
        if latencyTest { parts.append(L("测速设置变了")) }
        if control { parts.append(L("控制接口的设置变了")) }
        return parts.isEmpty ? unchanged : parts.joined(separator: L("，"))
    }

    /// Whether the text on disk differs from what the kernel loaded: ignoring only a final
    /// newline that editors add or strip.
    public static func fileChanged(onDisk: String, loaded: String) -> Bool {
        func trim(_ s: String) -> Substring {
            var t = Substring(s)
            while t.last == "\n" || t.last == "\r" { t = t.dropLast() }
            return t
        }
        return trim(onDisk) != trim(loaded)
    }
}
