import Foundation
import RivuletControl

/// Route rules as the rules page shows them: conditions in words, where each rule in effect
/// comes from (the file or a temporary modification) and how a rule set is doing. The same
/// reading as the panel (`panel/src/lib/rule-edit.ts`, `rulesets.ts`).
public enum RuleText {
    package static func ui(_ key: String, _ args: [String: String] = [:]) -> String {
        TextTable.text(.message, "rule." + key, args)
    }

    public enum Kind: Sendable { case text, bool, port, network, networkType, ref }

    /// Condition fields and their names, in the order the panel's field menu lists them.
    public static let fields: [(key: String, label: String, kind: Kind)] = [
        ("domain_suffix", L("域名后缀"), .text), ("domain", L("域名"), .text), ("domain_keyword", L("域名关键字"), .text),
        ("domain_wildcard", L("域名通配"), .text), ("domain_regex", L("域名正则"), .text), ("rule_set", TextTable.text(.objectKind, "rule_set"), .ref),
        ("ip_cidr", L("IP 段"), .text), ("ip_is_private", L("私有地址"), .bool), ("port", L("端口"), .port),
        ("port_range", L("端口范围"), .text), ("network", L("协议"), .network), ("ip_protocol", L("IP 协议"), .text),
        ("process_name", L("进程名"), .text), ("process_path", L("进程路径"), .text), ("package_name", L("应用标识"), .text),
        ("protocol", L("应用协议"), .text), ("inbound", L("入站"), .ref),
        ("mode", L("模式"), .ref), ("preferred_by", L("属于"), .ref), ("source_ip_cidr", L("来源 IP 段"), .text),
        ("source_ip_is_private", L("来源是私有地址"), .bool), ("source_port", L("来源端口"), .port),
        ("source_port_range", L("来源端口范围"), .text), ("auth_user", L("认证用户"), .text),
        ("network_type", L("网络类型"), .networkType), ("wifi_ssid", L("Wi-Fi 名"), .text),
    ]
    public static let fieldIndex = Dictionary(uniqueKeysWithValues: fields.enumerated().map { ($1.key, $0) })
    /// Fields whose values can hold commas and spaces: the editor takes one a line.
    public static let linewise: Set<String> = ["process_name", "process_path", "wifi_ssid"]
    /// Rule fields that are not conditions.
    static let ruleFields: Set<String> = ["name", "disabled", "resolve", "action", "to", "method"]

    /// What a rule in the history is about: its name, else what its telling condition holds.
    static func brief(_ r: HistoryRule) -> String {
        if let name = r.name, !name.isEmpty { return name.hasPrefix(Reroute.prefix) ? String(name.dropFirst(Reroute.prefix.count)) : name }
        guard let field = r.field, let values = r.values, !values.isEmpty else { return TextTable.text(.message, "history_rule_some") }
        // A domain, an app or a rule set says itself what it is.
        let plain = field.hasPrefix("domain") || ["rule_set", "ip_cidr", "process_name", "process_path", "package_name"].contains(field)
        let label = plain ? "" : "\(fieldIndex[field].map { fields[$0].label } ?? field) "
        return "\(label)\(values.joined(separator: L("、")))\(Int(r.count) > values.count ? L(" 等 %@ 个", r.count) : "")"
    }

    struct Row {
        var negate: Bool
        var field: String
        public var values: [String]
    }

    public static func values(_ v: JSONValue) -> [String] {
        switch v {
        case .array(let a): a.map(text)
        default: [text(v)]
        }
    }

    public static func text(_ v: JSONValue) -> String {
        switch v {
        case .string(let s): s
        case .number(let n): n == n.rounded() ? String(Int(n)) : String(n)
        case .bool(let b): b ? "true" : "false"
        default: v.description
        }
    }

    /// Values as people read them: modes and kinds of network by their names.
    static func shown(_ field: String, _ values: [String]) -> [String] {
        switch field {
        case "mode": values.map(Labels.mode)
        case "network": values.map { ["tcp": "TCP", "udp": "UDP", "icmp": "ICMP"][$0] ?? $0 }
        case "protocol": values.map(protocolName)
        case "network_type": values.map(NetworkNames.type)
        default: values
        }
    }

    /// What the kernel can tell a connection to be, the likeliest wanted first.
    public static let protocols = ["quic", "bittorrent", "http", "tls", "dns", "stun"]
    public static let networks = ["udp", "tcp", "icmp"]

    /// `QUIC`, `BT 下载`.
    public static func protocolName(_ name: String) -> String {
        protocols.contains(name) ? TextTable.text(.word, "protocol.\(name)") : name
    }

    /// A choice of a field as people read it.
    public static func shown(_ field: String, _ value: String) -> String { shown(field, [value])[0] }

    /// Fields whose values say themselves what they are.
    private static let plain: Set<String> = ["network", "protocol"]

    static func single(_ v: JSONValue) -> (String, JSONValue)? {
        guard case .object(let o) = v, o.count == 1, let (k, value) = o.first, !["any", "all", "not"].contains(k) else {
            return nil
        }
        return (k, value)
    }

    /// The rule's conditions as rows, and the condition keys rows cannot show.
    static func rows(_ rule: JSONValue) -> (rows: [Row], extra: [String]) {
        guard case .object(let o) = rule else { return ([], []) }
        var rows: [Row] = []
        var extra: [String] = []
        for k in o.keys.sorted(by: { (fieldIndex[$0] ?? 99, $0) < (fieldIndex[$1] ?? 99, $1) }) {
            let v = o[k]!
            if ruleFields.contains(k) { continue }
            if k == "not" {
                if let (f, value) = single(v) {
                    rows.append(Row(negate: true, field: f, values: values(value)))
                } else if case .object(let n) = v, n.count == 1, let any = n["any"]?.arrayValue, any.allSatisfy({ single($0) != nil }) {
                    for c in any {
                        let (f, value) = single(c)!
                        rows.append(Row(negate: true, field: f, values: values(value)))
                    }
                } else {
                    extra.append(k)
                }
                continue
            }
            if fieldIndex[k] == nil {
                extra.append(k)
                continue
            }
            rows.append(Row(negate: false, field: k, values: values(v)))
        }
        return (rows, extra)
    }

    /// The conditions of a rule that asks for any one of them and for nothing else, a condition
    /// each; nil for any other.
    static func alternatives(_ rule: JSONValue) -> [Row]? { listed(rule, "any") }

    /// The same of one that lists what must hold together, each about something else.
    static func together(_ rule: JSONValue) -> [Row]? {
        listed(rule, "all").flatMap { rows in Set(rows.filter { !$0.negate }.map(\.field)).count == rows.filter { !$0.negate }.count ? rows : nil }
    }

    private static func listed(_ rule: JSONValue, _ key: String) -> [Row]? {
        guard case .object(let o) = rule, let list = o[key]?.arrayValue, !list.isEmpty,
              o.keys.allSatisfy({ $0 == key || ruleFields.contains($0) }) else { return nil }
        let rows = list.compactMap { part -> Row? in
            if let (field, value) = single(part), fieldIndex[field] != nil { return Row(negate: false, field: field, values: values(value)) }
            guard case .object(let o) = part, o.count == 1, let not = o["not"], let (field, value) = single(not), fieldIndex[field] != nil else { return nil }
            return Row(negate: true, field: field, values: values(value))
        }
        return rows.count == list.count ? rows : nil
    }

    static func rowText(_ row: Row) -> String {
        let field = fieldIndex[row.field].map { fields[$0] }
        let label = field?.label ?? row.field
        if field?.kind == .bool {
            return row.values.first == "false" ? L("非%@", label) : label
        }
        let values = shown(row.field, row.values).joined(separator: L("、"))
        return plain.contains(row.field) ? values : "\(label) \(values)"
    }

    /// One line for a rule's conditions: `域名后缀 claude.ai`, `UDP，端口 443`, `所有连接`.
    public static func conditions(_ rule: JSONValue) -> String {
        let (rows, extra) = rows(rule)
        var parts = rows.filter { !$0.negate }.map(rowText)
        let negative = rows.filter(\.negate)
        if !negative.isEmpty { parts.append(L("不含") + negative.map(rowText).joined(separator: L("、"))) }
        parts += extra.map { combo($0, rule[$0]) }
        return parts.isEmpty ? L("所有连接") : parts.joined(separator: L("，"))
    }

    /// What to call a rule in one line: its name, or else its conditions. With `index`, its
    /// number (from 1) goes before the conditions, where no badge shows it.
    public static func title(_ rule: JSONValue, index: Int? = nil) -> String {
        if let name = rule["name"]?.stringValue, !name.isEmpty { return name }
        let conditions = tokens(rule).joined(separator: " · ")
        return index.map { L("规则 %@ · ", $0 + 1) + conditions } ?? conditions
    }

    /// The rule's conditions as short tokens for capsules: `域名后缀 example.com`,
    /// `UDP`, `端口 ≠ 53`, `非私有地址`; `所有连接` when it has none.
    public static func tokens(_ rule: JSONValue, maxValues: Int = 2) -> [String] {
        let (rows, extra) = rows(rule)
        func values(_ row: Row) -> String {
            let shown = shown(row.field, row.values)
            return shown.count <= maxValues
                ? shown.joined(separator: L("、")) : shown.prefix(maxValues).joined(separator: L("、")) + L(" 等 %@ 个", shown.count)
        }
        func token(_ row: Row) -> String {
            let field = fieldIndex[row.field].map { fields[$0] }
            if field?.kind == .bool {
                let yes = (row.values.first != "false") != row.negate
                return yes ? (field?.label ?? row.field) : L("非%@", field?.label ?? row.field)
            }
            if plain.contains(row.field) {
                let v = shown(row.field, row.values).joined(separator: L("、"))
                return row.negate ? "≠ \(v)" : v
            }
            return "\(field?.label ?? row.field) \(row.negate ? "≠ " : "")\(values(row))"
        }
        if let either = alternatives(rule) { return [either.map(token).joined(separator: L(" 或 "))] }
        var out = rows.map(token)
        out += extra.map { combo($0, rule[$0]) }
        return out.isEmpty ? [L("所有连接")] : out
    }

    /// The rule sets a rule asks for.
    static func ruleSets(_ rule: JSONValue) -> [String] {
        (rows(rule).rows + (alternatives(rule) ?? [])).filter { $0.field == "rule_set" && !$0.negate }.flatMap(\.values)
    }

    /// The grey line under a rule: what it asks for when its name is over it, else what is
    /// written beside it, else what its rule sets are.
    public static func second(_ rule: JSONValue, comment: String?, sets: [RuleSetStatus]) -> String? {
        if let name = rule["name"]?.stringValue, !name.isEmpty { return tokens(rule).joined(separator: " · ") }
        if let first = comment?.split(separator: "\n").lazy.map({ $0.trimmingCharacters(in: .whitespaces) }).first(where: { !$0.isEmpty }) { return first }
        let names = ruleSets(rule)
        return RuleSetText.kind(sets.filter { names.contains($0.name) })
    }

    /// A combined condition in a few words: `任一：私有地址、IP 段 10.0.0.0/8`,
    /// `同时：UDP、端口 443`, `不满足：…`; the first two parts, then how many more.
    public static func combo(_ key: String, _ value: JSONValue?) -> String {
        let parts: [String]
        switch value {
        case .array(let list)?: parts = list.map { conditions($0) }
        case let v?: parts = [conditions(v)]
        case nil: parts = []
        }
        let shown = parts.count <= 2 ? parts.joined(separator: L("、")) : parts.prefix(2).joined(separator: L("、")) + L(" 等 %@ 项", parts.count)
        switch key {
        case "any": return L("任一：") + shown
        case "all": return L("同时：") + shown
        case "not": return L("不满足：") + shown
        default: return shown.isEmpty ? key : L("%@：%@", key, shown)
        }
    }

    /// Where the rule sends a connection: the outbound, `拦截` or `丢弃`.
    public static func target(_ rule: JSONValue) -> String {
        if rule["action"]?.stringValue == "reject" { return rule["method"]?.stringValue == "drop" ? L("丢弃") : L("拦截") }
        return rule["to"]?.stringValue ?? "—"
    }

    public static func isReject(_ rule: JSONValue) -> Bool { rule["action"]?.stringValue == "reject" }

    /// A form of a JSON value that equal values share, to compare rules.
    public static func canonical(_ v: JSONValue) -> String {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys]
        return (try? encoder.encode(v)).flatMap { String(data: $0, encoding: .utf8) } ?? ""
    }

    /// What the search field holds as a destination: `example.com` → `example.com:443`; nil
    /// for text that is not a host (it filters the list instead).
    public static func destination(_ text: String) -> String? {
        var t = text.trimmingCharacters(in: .whitespaces)
        guard !t.isEmpty, !t.contains(" ") else { return nil }
        let http = t.lowercased().hasPrefix("http://")
        if let r = t.range(of: "://") { t = String(t[r.upperBound...]) }
        if let slash = t.firstIndex(of: "/") { t = String(t[..<slash]) }
        let (host, port) = HostPort.split(t)
        let isName = host.range(of: #"^[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)+$"#, options: .regularExpression) != nil
        let isV4 = host.range(of: #"^\d+\.\d+\.\d+\.\d+$"#, options: .regularExpression) != nil
        guard isName || isV4 || host.contains(":") else { return nil }
        // A name needs a letter somewhere outside its last label to be more than a version number.
        if isName, !isV4, host.allSatisfy({ $0.isNumber || $0 == "." }) { return nil }
        let p = port ?? (http ? "80" : "443")
        return host.contains(":") ? "[\(host)]:\(p)" : "\(host):\(p)"
    }
}

/// A rule in effect and where it comes from.
public struct RuleOrigin: Equatable, Sendable, Identifiable {
    /// Position in the effective `route.rules`.
    public var index: Int
    public var rule: JSONValue
    /// Position in the file's `rules`, if the file has this rule.
    public var fileIndex: Int?
    /// The temporary modification that put it there.
    public var overlay: Overlay?
    /// Start of the titled block this file rule belongs to, even after another rule is taken out.
    var heading: Int? = nil
    public var id: Int { index }

    public var name: String? { rule["name"]?.stringValue }
    public var disabled: Bool { rule["disabled"] == .bool(true) }

    /// Where each rule in effect comes from: the newest temporary modification that inserted
    /// or replaced exactly this rule, else the file's rule it equals (in order).
    public static func list(effective: JSONValue, file: JSONValue, overlays: [Overlay], blocks: [RuleBlock] = []) -> [RuleOrigin] {
        func rules(_ c: JSONValue) -> [JSONValue] { Profile.rules(c) }
        let fileKeys = rules(file).map(RuleText.canonical)
        let byOverlay = overlays.map { o in
            (o, (o.ops.arrayValue ?? []).filter {
                ($0["op"]?.stringValue == "insert_rule" || $0["op"]?.stringValue == "replace_rule")
                    && $0["section"]?.stringValue == "rules"
            }.compactMap { $0["value"] }.map(RuleText.canonical))
        }
        var next = 0
        var starts = blocks[...]
        var heading: Int?
        return rules(effective).enumerated().map { index, rule in
            if starts.first?.first == UInt64(index) {
                heading = starts.removeFirst().above == nil ? nil : index
            }
            let key = RuleText.canonical(rule)
            if let from = byOverlay.last(where: { $0.1.contains(key) }) {
                return RuleOrigin(index: index, rule: rule, fileIndex: nil, overlay: from.0)
            }
            var at: Int?
            if next < fileKeys.count, let i = fileKeys[next...].firstIndex(of: key) {
                at = i
                next = i + 1
            }
            return RuleOrigin(index: index, rule: rule, fileIndex: at, overlay: nil, heading: at == nil ? nil : heading)
        }
    }
}

extension RuleSetText {
    public enum Tone: Sendable { case ok, danger, muted }

    public struct View: Equatable, Sendable {
        /// `本地` or `远程`.
        public var kind: String
        public var entries: String
        /// The last change or check, and how it went, in full.
        public var status: String
        public var tone: Tone
        /// When it is checked next (remote only).
        public var next: String?
        /// The status in a few words for a row: `更新失败：连不上`.
        public var short: String
        /// What it runs on meanwhile, for a failure: `仍在用 2 天前下载的内容`.
        public var detail: String?

        init(kind: String, entries: String, status: String, tone: Tone, next: String?, short: String? = nil, detail: String? = nil) {
            self.kind = kind
            self.entries = entries
            self.status = status
            self.tone = tone
            self.next = next
            self.short = short ?? status
            self.detail = detail
        }
    }

    /// A download failure in a few words for a row: the reason code's phrase, else the
    /// failure's kind, else the kernel's words cut short.
    public static func shortError(_ r: RuleSetStatus, kind: RuleSetErrorKind? = nil) -> String {
        let why = failure(r, category: r.category ?? kind)
        return why.count <= 16 ? why : String(why.prefix(16)) + "…"
    }

    /// What rule sets are: `远程 · 域名`, `本地 · IP`, `远程 · 域名和 IP`; nil for none.
    public static func kind(_ sets: [RuleSetStatus]) -> String? {
        guard !sets.isEmpty else { return nil }
        let remote = sets.contains { $0.type != .local }, local = sets.contains { $0.type == .local }
        let domains = sets.contains { r in r.items.map { $0.domain + $0.domainSuffix + $0.domainKeyword + $0.domainRegex > 0 } == true }
        let ips = sets.contains { r in r.items.map { $0.ipCidr + $0.sourceIpCidr > 0 } == true }
        let origin = remote && local ? L("远程和本地") : remote ? L("远程") : L("本地")
        let what = domains && ips ? L("域名和 IP") : domains ? L("域名") : ips ? "IP" : nil
        return [origin, what].compactMap { $0 }.joined(separator: " · ")
    }

    /// `远程 · 域名 · 12,480 条`.
    public static func line(_ r: RuleSetStatus) -> String {
        let items = r.items.map { $0.domain + $0.domainSuffix + $0.domainKeyword + $0.domainRegex + $0.ipCidr + $0.sourceIpCidr } ?? 0
        let count = items > 0 ? items : r.entries
        return [kind([r]), count > 0 ? L("%@ 条", count.formatted(.number.locale(RivuletLanguage.current.locale))) : nil].compactMap { $0 }.joined(separator: " · ")
    }

    /// What a rule set holds by kind of value: `12,480 个域名 · 230 个 IP 段`.
    public static func items(_ r: RuleSetStatus) -> String {
        guard let i = r.items else { return r.entries > 0 || r.type == .local ? L("%@ 条", r.entries.formatted(.number.locale(RivuletLanguage.current.locale))) : "—" }
        let domains = i.domain + i.domainSuffix + i.domainKeyword + i.domainRegex
        let ips = i.ipCidr + i.sourceIpCidr
        let parts = [domains > 0 ? L("%@ 个域名", domains.formatted(.number.locale(RivuletLanguage.current.locale))) : nil, ips > 0 ? L("%@ 个 IP 段", ips.formatted(.number.locale(RivuletLanguage.current.locale))) : nil].compactMap { $0 }
        if !parts.isEmpty { return parts.joined(separator: " · ") }
        return r.entries > 0 ? L("%@ 条", r.entries.formatted(.number.locale(RivuletLanguage.current.locale))) : r.type == .local ? L("空") : "—"
    }

    public static func view(_ r: RuleSetStatus, now: Date, errorKind: RuleSetErrorKind? = nil) -> View {
        let entries = items(r)
        if r.type == .local {
            return View(
                kind: L("本地"), entries: entries,
                status: r.updatedAtMs.map { L("文件修改于 %@", Format.ago($0, now: now)) } ?? L("本地文件"), tone: .muted, next: nil)
        }
        let next = r.nextUpdateMs.map { L("下次检查 %@", Format.until($0, now: now)) } ?? L("正在检查")
        switch r.result {
        case .failed?:
            if let note = cachedDownload(r.code, updated: r.updatedAtMs, now: now) {
                return View(kind: L("远程"), entries: entries, status: note, tone: .muted, next: next, short: note)
            }
            let meanwhile = r.updatedAtMs.map { L("用 %@的内容", Format.ago($0, now: now)) } ?? L("按空规则集")
            // The tooltip ends with the kernel's English.
            let status = L("更新失败：%@，%@", failure(r, category: r.category ?? errorKind), meanwhile) + (failureHelp(r, category: r.category ?? errorKind).map { "\n\($0)" } ?? "")
            return View(
                kind: L("远程"), entries: entries, status: status, tone: .danger, next: next,
                short: L("更新失败：%@", shortError(r, kind: errorKind)), detail: meanwhile)
        case .notModified?:
            let checked = r.checkedAtMs.map { L(" · 检查于%@", Format.ago($0, now: now)) } ?? ""
            return View(kind: L("远程"), entries: entries, status: L("已是最新%@", checked), tone: .ok, next: next)
        case .updated?:
            let at = r.updatedAtMs ?? r.checkedAtMs ?? UInt64(now.timeIntervalSince1970 * 1000)
            return View(kind: L("远程"), entries: entries, status: L("更新于%@", Format.ago(at, now: now)), tone: .ok, next: next)
        default:
            return View(
                kind: L("远程"), entries: entries,
                status: r.updatedAtMs.map { L("内容下载于%@", Format.ago($0, now: now)) } ?? TextTable.text(.reason, "rule_set.not_downloaded"), tone: .muted, next: next)
        }
    }
}
