import Foundation
import RivuletControlBase

/// A conclusion's words, from the text table: its headline by kind, the line under it (the
/// attention family), and what the kernel does about it. The kernel names the values
/// (`args`, the attention item's data as text); this fills in the ones the table's header
/// says the client works out (`{window}`, `{failure_percent}`, a stage's word) and nothing
/// else. Notifications, the home page, the details and the log all read here.
public enum ConclusionText {
    /// An attention item's kind and named values, as the kernel puts them on its conclusion:
    /// the scalar fields of its data as text, lists joined with `, `.
    public static func of(_ item: AttentionItem) -> (kind: String, args: [String: String]) {
        flatten(item)
    }

    /// An ended item's kind and named values.
    public static func of(_ resolution: AttentionResolution) -> (kind: String, args: [String: String]) {
        flatten(resolution)
    }

    /// The `kind` and the scalar fields of `data` of what encodes them.
    private static func flatten(_ value: some Encodable) -> (kind: String, args: [String: String]) {
        guard let json = try? JSONEncoder().encode(value),
            let object = try? JSONSerialization.jsonObject(with: json) as? [String: Any]
        else { return ("", [:]) }
        let kind = object["kind"] as? String ?? ""
        var out: [String: String] = [:]
        for (name, value) in object["data"] as? [String: Any] ?? [:] {
            switch value {
            case let s as String: out[name] = s
            case let n as NSNumber: out[name] = CFGetTypeID(n) == CFBooleanGetTypeID() ? (n.boolValue ? "true" : "false") : n.stringValue
            case let list as [Any]:
                out[name] = list.compactMap { ($0 as? String) ?? ($0 as? NSNumber)?.stringValue }.joined(separator: ", ")
            default: continue
            }
        }
        return (kind, out)
    }

    /// The values a phrase takes: the kernel's, and those worked out from them.
    public static func filled(_ args: [String: String], networkName: (String) -> String? = { _ in nil }) -> [String: String] {
        var out = args
        func list(_ key: String) -> [String] {
            (args[key] ?? "").split(separator: ",").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
        }
        if let id = args["network"] { out["network"] = networkName(id) ?? id }
        if let service = args["service"] { out["service"] = args["site_name"] ?? ServiceLabel.label(service) }
        if let stage = args["stage"] { out["stage"] = TextTable.text(.stage, stage) }
        if let ms = args["window_ms"].flatMap(UInt64.init) { out["window"] = LogEvent.duration(ms) }
        for (rate, percent) in [("failure_rate", "failure_percent"), ("loss_rate", "loss_percent")] {
            if let rate = args[rate].flatMap(Double.init) { out[percent] = "\(Int((rate * 100).rounded()))" }
        }
        if args["outbounds"] != nil { out["outbound_count"] = "\(list("outbounds").count)" }
        if args["states"] != nil {
            out["states"] = list("states").map { TextTable.text(.word, "insight_state.\($0)") }.joined(separator: L("、"))
        }
        if let which = args["which"] { out["which"] = TextTable.text(.word, "capture_way.\(which)") }
        if args["stores"] != nil {
            out["stores"] = list("stores").map { TextTable.text(.word, "state_store.\($0)") }.joined(separator: L("、"))
        }
        if let ms = args["expire_ms"].flatMap(UInt64.init) { out["expire_day"] = day(ms) }
        if let used = args["used_bytes"].flatMap(UInt64.init), let total = args["total_bytes"].flatMap(UInt64.init) {
            out["left"] = Format.plan(total > used ? total - used : 0)
            out["used"] = "\(Format.plan(used)) / \(Format.plan(total))"
        }
        if out["details"] == nil, let details = details(code: args["code"], category: args["category"]) {
            out["details"] = details
        }
        return out
    }

    /// Why a download failed, without its numbers: the reason's phrase, else the kind of
    /// failure's.
    static func details(code: String?, category: String?) -> String? {
        if let code, let phrase = TextTable.phrase(.reason, code), !phrase.isEmpty { return phrase }
        guard let category else { return nil }
        return TextTable.phrase(.reason, RuleSetText.reasonKey(category)).flatMap { $0.isEmpty ? nil : $0 }
    }

    /// `12月14日`: when a subscription expires, in local time.
    static func day(_ ms: UInt64) -> String {
        let d = Calendar.current.dateComponents([.month, .day], from: Date(timeIntervalSince1970: Double(ms) / 1000))
        return L("%@月%@日", d.month ?? 0, d.day ?? 0)
    }

    /// The sentence the kernel names in the `text` of a conclusion or an attention item
    /// (`conclusion.node_slow/lossy`): its kind's, or a variant of it when the table has it.
    public static func key(_ kind: String, text: String) -> String {
        let prefix = "conclusion."
        let key = text.hasPrefix(prefix) ? String(text.dropFirst(prefix.count)) : kind
        return TextTable.conclusion[key] == nil ? kind : key
    }

    /// The headline of a conclusion of `kind`: `company-naive 连不上`.
    public static func headline(_ kind: String, _ args: [String: String], networkName: (String) -> String? = { _ in nil }) -> String {
        TextTable.text(.conclusion, kind, filled(args, networkName: networkName))
    }

    /// The headline with the objects it names as links, for a log line.
    public static func headlineParts(_ kind: String, _ args: [String: String]) -> [LogEvent.Part] {
        LogEvent.parts(.conclusion, kind, filled(args), links: links(args))
    }

    /// The objects a conclusion's values name.
    public static func links(_ args: [String: String]) -> [String: LogEvent.Link] {
        var out: [String: LogEvent.Link] = [:]
        if let id = args["network"] { out["network"] = .network(id) }
        if let o = args["outbound"] { out["outbound"] = .outbound(o) }
        if let g = args["group"] { out["group"] = .outbound(g) }
        if let s = args["service"] { out["service"] = .service(s) }
        if let r = args["rule_set"] { out["rule_set"] = .ruleSet(r) }
        return out
    }

    /// The line under the headline: the numbers and the stage, or what it means; nil when
    /// the kind has none or its values are missing.
    public static func detail(_ kind: String, _ args: [String: String], networkName: (String) -> String? = { _ in nil }) -> String? {
        guard let line = TextTable.phrase(.attention, kind, filled(args, networkName: networkName)), !line.isEmpty else { return nil }
        return line
    }

    /// What the kernel does: `改走 IPv4`.
    public static func action(_ action: String) -> String {
        TextTable.text(.action, action)
    }

    /// A conclusion the kernel handles, in one line: `IPv6 不通，改走 IPv4`.
    public static func handled(_ headline: String, action: String?) -> String {
        guard let action else { return headline }
        return headline + L("，") + self.action(action)
    }
}

extension LogEvent {
    /// The table's phrase of `key` as parts: each placeholder named in `links` becomes that
    /// object's link, one named in `inline` those parts, the others are filled from `args`. A ` · ` part with a placeholder
    /// that has no value is left out, as `TextTable.fill` does.
    public static func parts(
        _ family: TextTable.Family, _ key: String, _ args: [String: String], links: [String: Link] = [:],
        inline: [String: [Part]] = [:]
    ) -> [Part] {
        guard let phrase = family.phrases[key] else { return [.text(key)] }
        var pieces: [[Part]] = []
        for piece in phrase.components(separatedBy: " · ") {
            var parts: [Part] = []
            var plain = ""
            var rest = Substring(piece)
            var complete = true
            while let open = rest.firstIndex(of: "{") {
                guard let close = rest[open...].firstIndex(of: "}") else { break }
                let name = String(rest[rest.index(after: open)..<close])
                if let given = inline[name], !given.isEmpty {
                    plain += rest[..<open]
                    if !plain.isEmpty { parts.append(.text(plain)) }
                    plain = ""
                    parts += given
                    rest = rest[rest.index(after: close)...]
                    continue
                }
                guard let value = args[name], !value.isEmpty else {
                    complete = false
                    break
                }
                plain += rest[..<open]
                if let link = links[name] {
                    if !plain.isEmpty { parts.append(.text(plain)) }
                    plain = ""
                    parts.append(.link(value, link))
                } else {
                    plain += value
                }
                rest = rest[rest.index(after: close)...]
            }
            guard complete else { continue }
            plain += rest
            if !plain.isEmpty { parts.append(.text(plain)) }
            pieces.append(parts)
        }
        var out: [Part] = []
        for (i, parts) in pieces.enumerated() {
            if i > 0 { out.append(.text(" · ")) }
            out += parts
        }
        // Adjacent texts merged.
        var merged: [Part] = []
        for p in out {
            if case .text(let t) = p, case .text(let last)? = merged.last {
                merged[merged.count - 1] = .text(last + t)
            } else {
                merged.append(p)
            }
        }
        return merged
    }
}
