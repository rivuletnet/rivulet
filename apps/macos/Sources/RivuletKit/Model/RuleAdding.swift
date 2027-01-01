import Foundation
import RivuletControl

/// A rule put together: what it is about, picked or typed, and where that goes.
public struct RuleAdding: Equatable, Sendable {
    public enum What: CaseIterable, Sendable {
        case site, app, ruleSet, proto
        /// Any conditions at all.
        case other

        /// The usual ones.
        public static let allCases: [What] = [.site, .app, .ruleSet, .proto]

        public var label: String {
            switch self {
            case .site: TextTable.text(.objectKind, "site")
            case .app: TextTable.text(.objectKind, "app")
            case .ruleSet: TextTable.text(.objectKind, "rule_set")
            case .proto: L("协议")
            case .other: ""
            }
        }
    }

    /// Something lately connected, to choose instead of typing it.
    public struct Choice: Identifiable, Equatable, Sendable {
        public let title: String
        /// What the condition says of it, when that is not the title.
        public let detail: String?
        package let point: LinkPoint
        let field: String
        public let value: String
        /// The first rule its connections took; nil for the default.
        let taken: Int?
        public var id: String { field + value }
        /// What this device can show a picture of.
        public var app: String? { if case .source(_, let app) = point.id { app } else { nil } }
        public var site: String? { if case .site(let site) = point.id { site } else { nil } }
    }

    /// A kind of connection people ask for by name. What the kernel cannot tell a connection
    /// to be goes by its port, and says so.
    public struct Known: Identifiable, Equatable, Sendable {
        public let id: String
        public let title: String
        let row: RuleDraft.Row
        /// `端口 22`.
        public var detail: String? { row.field == "port" ? L("端口 %@", row.values.joined(separator: L("、"))) : nil }

        private static func read(_ field: String, _ name: String) -> Known {
            Known(id: name, title: name == "icmp" ? "ping" : RuleText.shown(field, name), row: .init(field: field, text: name))
        }

        private static func port(_ title: String, _ ports: String) -> Known { Known(id: title, title: title, row: .init(field: "port", text: ports)) }

        public static let all: [[Known]] = [
            RuleText.protocols.map { read("protocol", $0) },
            RuleText.networks.map { read("network", $0) },
            [port("SSH", "22"), port(L("远程桌面"), "3389"), port(L("邮件"), "25, 110, 143, 465, 587, 993, 995")],
        ]
    }

    public init() {}

    public var what = What.site
    public var typed = ""
    /// The connection that filled this field, until the field is cleared.
    public internal(set) var chosen: Choice?
    /// A selection fills the field and makes room for the route and position.
    package var suggestions: [Choice] {
        guard chosen == nil else { return [] }
        let listed = (what == .site ? sites : apps) ?? []
        let query = typed.trimmingCharacters(in: .whitespaces).lowercased()
        return Array(listed.lazy.filter {
            query.isEmpty || "\($0.title) \($0.detail ?? "")".lowercased().contains(query)
        }.prefix(5))
    }

    /// It goes before the rule that takes the connections now, wherever that is.
    public internal(set) var follows = true
    /// It joins the rules above that place and not the ones under it.
    public internal(set) var under = false
    /// The place that changes nothing else, when it is known; past the end, after all rules.
    public internal(set) var natural: Int?
    public internal(set) var sites: [Choice]?
    public internal(set) var apps: [Choice]?
}

extension RulesModel {
    /// Opens an empty rule beside the list: at `at`, or before the rule it takes over from.
    public func add(at: Int? = nil, under: Bool = false) {
        leave { model in
            model.start(RuleDraft(), at: at)
            model.adding?.follows = at == nil
            model.adding?.under = under
            model.suggest()
        }
    }

    /// Opens one for what the search looked up, which only lacks where it goes.
    public func addDestination() {
        guard let destination, explanation != nil else { return }
        leave { model in
            let host = HostPort.split(destination).host
            var draft = RuleDraft()
            draft.rows = [Reroute.isIP(host) ? .init(field: "ip_cidr", text: Reroute.single(host)) : .init(field: "domain", text: host)]
            let taker = model.explanation?.taker
            model.start(draft, at: taker)
            model.adding?.natural = taker ?? model.list.count
            model.adding?.what = .other
            model.lookup = destination
        }
    }

    private func start(_ draft: RuleDraft, at: Int?) {
        tab = .rules
        selection = []
        opened = nil
        var e = RuleEditing(kind: .new(at: min(at ?? list.count, list.count)), draft: draft, baseline: "", mode: mode())
        e.inPlace = true
        editing = e
        adding = RuleAdding()
        recent = nil
    }

    /// Whether what is chosen or typed makes a condition.
    public var addable: Bool {
        guard adding != nil, let rows = editing?.draft.rows else { return false }
        return !rows.isEmpty && rows.allSatisfy { !$0.values.isEmpty }
    }

    /// Hosts as they are pasted, addresses of pages included.
    static func hosts(_ text: String) -> [String] {
        text.split { $0 == "," || $0 == "，" || $0 == "、" || $0.isWhitespace }.compactMap { part in
            var t = part.lowercased()
            if let scheme = t.range(of: "://") { t = String(t[scheme.upperBound...]) }
            if t.range(of: #"^[\d.:a-f]+/\d+$"#, options: .regularExpression) != nil { return t }
            if let slash = t.firstIndex(of: "/") { t = String(t[..<slash]) }
            t = HostPort.split(t).host.trimmingCharacters(in: CharacterSet(charactersIn: ".*"))
            return t.contains(".") || t.contains(":") ? t : nil
        }
    }

    /// Takes what is typed for what the rule is about.
    public func type(_ text: String) {
        guard let adding, !saving, adding.typed != text else { return }
        self.adding?.typed = text
        if text.trimmingCharacters(in: .whitespaces).isEmpty { self.adding?.chosen = nil }
        about(Self.rows(adding.what, text))
    }

    /// Takes something lately connected.
    public func choose(_ choice: RuleAdding.Choice) {
        guard adding != nil, !saving else { return }
        adding?.typed = choice.value
        adding?.chosen = choice
        about([.init(field: choice.field, text: choice.value)], taken: .some(choice.taken))
    }

    public func choose(_ known: RuleAdding.Known) {
        guard adding != nil, !saving else { return }
        adding?.typed = known.id
        about([known.row])
    }

    private func about(_ rows: [RuleDraft.Row], taken: Int?? = nil) {
        guard var e = editing else { return }
        // These rows are choices from one input, never independent requirements.
        e.draft.rows = rows
        e.draft.either = rows.count > 1
        editing = e
        place(e, taken: taken)
    }

    private static func rows(_ what: RuleAdding.What, _ text: String) -> [RuleDraft.Row] {
        let trimmed = text.trimmingCharacters(in: .whitespaces)
        switch what {
        case .site: return RuleDraft.siteRows(hosts(text))
        case .app: return trimmed.isEmpty ? [] : [.init(field: "process_name", text: trimmed)]
        case .ruleSet: return trimmed.isEmpty ? [] : [.init(field: "rule_set", text: trimmed)]
        case .proto, .other: return []
        }
    }

    public func choose(_ what: RuleAdding.What) {
        guard adding != nil, adding?.what != what else { return }
        adding?.what = what
        adding?.typed = ""
        adding?.chosen = nil
        editing?.draft.rows = what == .other ? [RuleDraft.Row()] : []
        editing?.draft.either = false
        placing?.cancel()
        if adding?.follows == true { put(before: nil) }
    }

    /// Where it goes to change nothing but what it is about: before the rule that has it now.
    private func place(_ e: RuleEditing, taken: Int??) {
        placing?.cancel()
        guard adding?.follows == true else { return }
        if let taken { return put(before: taken) }
        put(before: nil)
        guard store.runs, let row = e.draft.rows.first, ["domain_suffix", "ip_cidr"].contains(row.field), let host = row.values.first else { return }
        let target = host.split(separator: "/").first.map(String.init) ?? host
        let destination = target.contains(":") ? "[\(target)]:443" : "\(target):443"
        let connection = store.calls
        placing = Task { [weak self] in
            // Typed letter by letter, it is asked for once.
            try? await Task.sleep(for: .milliseconds(250))
            guard !Task.isCancelled, let record = try? await connection.call(Methods.routeExplain, Explain(variant: .destination(destination))),
                  let self, !Task.isCancelled, self.adding?.follows == true, self.editing?.id == e.id else { return }
            self.put(before: Explanation(record: record, rules: self.list.map(\.rule)).taker)
        }
    }

    private func put(before index: Int?) {
        guard editing?.isNew == true else { return }
        let at = min(index ?? list.count, list.count)
        if adding?.follows == true { adding?.natural = at }
        if index != nil || adding?.follows == true { adding?.under = false }
        editing?.kind = .new(at: at)
        schedulePreview()
    }

    /// Puts it somewhere on purpose.
    public func place(at index: Int) {
        adding?.follows = false
        put(before: index)
    }

    /// `第 4 条「cn sites」前面`, `最后`.
    public func placeText(_ at: Int) -> String {
        guard let o = list[safe: at] else { return L("最后") }
        return L("第 %@ 条「%@」前面", at + 1, RuleText.title(o.rule))
    }

    /// The sites and apps connected lately, the latest first.
    private func suggest() {
        guard store.runs, store.status.isOpen, let id = editing?.id else { return }
        let connection = store.connection
        Task { @MainActor [weak self] in
            let rows = await RuleFlows.read(connection)
            guard let self, self.editing?.id == id else { return }
            let (list, generation) = (self.list, self.generation ?? 0)
            var taken: [String: Int?] = [:]
            func see(_ key: String, _ row: FlowRow) -> Bool {
                let index = list.first { RuleFlows.took(row, $0, generation: generation) }?.index
                guard let had = taken[key] else { taken[key] = .some(index); return true }
                // The first of the rules that take them: before that one it takes them all.
                if let index { taken[key] = .some(min(had ?? index, index)) }
                return false
            }
            var sites: [(String, FlowRow)] = [], apps: [(Reroute.App, FlowRow)] = []
            for row in rows {
                if row.domain != nil, !Reroute.isIP(row.host) {
                    let name = row.registrable ?? row.host
                    if see("s" + name, row) { sites.append((name, row)) }
                }
                if let app = Reroute.App(row), see("a" + app.value, row) { apps.append((app, row)) }
            }
            self.adding?.sites = sites.prefix(30).map { name, row in
                let title = row.target?.site.flatMap { $0.key == name ? $0.name : nil } ?? name
                return .init(title: title, detail: title == name ? nil : name, point: LinkPoint(.site(name), title), field: "domain_suffix", value: name, taken: taken["s" + name] ?? nil)
            }
            self.adding?.apps = apps.prefix(40).map { app, row in
                .init(title: app.name, detail: app.name == app.value ? nil : app.value, point: LinkPoint(.source("app", app.value), app.name), field: app.field, value: app.value, taken: taken["a" + app.value] ?? nil)
            }
        }
    }
}
