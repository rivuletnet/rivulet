import Foundation
import RivuletControlBase

/// The words for the kernel's reason codes (`crates/core/src/reason.rs`): the text table's
/// `reason` family (`apps/text.toml`), each a phrase with the code's params filled in, short
/// and noun-like (`DNS 超时 · 5 s`). The kernel's English `message` stays for the tooltip; a
/// code this version does not know, or none at all from an older kernel, shows that message.
///
/// Every client place that shows a kernel reason goes through here.
public enum ReasonText {
    /// The phrase for `code`, or `message` when there is no code or the app does not know it.
    public static func text(_ code: ReasonCode?, _ params: [String: JSONValue]?, message: String) -> String {
        guard let code, let phrase = phrase(code, params ?? [:]) else { return message }
        return phrase
    }

    /// The table's phrase; nil for a code this version does not know, or one whose phrase is
    /// all params and has none.
    public static func phrase(_ code: ReasonCode, _ params: [String: JSONValue]) -> String? {
        let key = code.rawValue
        guard let base = TextTable.reason[key] else { return nil }
        let p = Params(params)
        let phrase = variant(key, p).flatMap { TextTable.reason["\(key)/\($0)"] } ?? base
        let filled = TextTable.fill(phrase, args(key, p))
        // A phrase that is all placeholders, without its params, says nothing: the message does.
        return filled.isEmpty ? nil : filled
    }

    /// What can be done about `code`, the sentence after its phrase; nil where that is plain.
    /// Which wording it is goes by what kind of device the params name.
    public static func next(_ code: ReasonCode?, _ params: [String: JSONValue]?) -> String? {
        guard let key = code?.rawValue else { return nil }
        let p = Params(params ?? [:])
        let platform = p.string("platform").map { ["ios", "android"].contains($0) ? "phone" : "computer" }
        let phrase = [platform, p.string("role")].compactMap { $0 }.lazy.compactMap { TextTable.next["\(key)/\($0)"] }.first
        return (phrase ?? TextTable.next[key]).map { TextTable.fill($0, args(key, p)) }
    }

    /// The second wording a code's params pick (`key/variant` in the table).
    static func variant(_ key: String, _ p: Params) -> String? {
        switch key {
        case "config.tun_address": p.values["route_table_visible"] == .bool(false) ? "no_route_table" : nil
        case "route.mtu_clamped": p.int("observation") != nil ? "observation" : nil
        case "dns.system_resolver_unavailable": p.string("cause")
        case "dns.rejected": p.string("method")
        case "link.device_stopped", "link.device_lost": ["ios", "android"].contains(p.string("platform") ?? "ios") ? nil : "computer"
        case "download.status", "latency.status": p.int("status") == nil ? "unknown" : nil
        case "flow.relay_failed": p.string("io_kind") == nil ? "unknown" : nil
        default: nil
        }
    }

    /// The values a phrase takes: the params as text, and those the table's header says the
    /// client works out.
    static func args(_ key: String, _ p: Params) -> [String: String] {
        var out: [String: String] = [:]
        for name in p.values.keys {
            if let s = p.string(name) ?? p.list(name) { out[name] = s }
        }
        out["timeout"] = p.timeout
        out["elapsed"] = p.int("elapsed_ms").map { "\($0) \(Format.msUnit)" }
        out["seen"] = p.int("last_seen_ms").map { "\(ConclusionText.day(UInt64($0))) \(Format.clock(UInt64($0)).prefix(5))" }
        out["ago"] = p.int("last_seen_ms").map { Format.ago(UInt64($0), now: Date()) }
        out["here_word"] = p.string("here").map(shellWord)
        out["size_limit"] = p.int("limit_bytes").map { Format.bytes(Double($0)) }
        out["rule"] = rule(p)
        out["rule_number"] = p.int("rule").map { "\($0 + 1)" }
        out["versions"] = p.int("running_handover_version").flatMap { r in p.int("new_handover_version").map { "\(r) → \($0)" } }
        out["at"] = p.int("line").map { line in p.int("column").map { "\(line):\($0)" } ?? "\(line)" }
        for word in ["peer", "side", "io_kind", "link_path"] {
            if let v = p.string(word) { out[word] = TextTable.text(.word, "\(word).\(v)") }
        }
        if let action = p.string("action") { out["action"] = TextTable.text(.word, "family_action.\(action)") }
        if let stage = p.string("stage") {
            let prefix = key.hasPrefix("diagnose.") ? "probe_stage" : "latency_stage"
            out["stage"] = TextTable.phrase(.word, "\(prefix).\(stage)") ?? stage
        }
        if key == "route.unsupported" { out["network"] = p.string("network")?.uppercased() }
        if case .object(let scopes)? = p.values["scopes"] {
            let rows = scopes.keys.sorted().map { domain in
                let servers = scopes[domain]?.arrayValue?.compactMap(\.stringValue).joined(separator: L("、")) ?? ""
                return "\(domain == "." ? L("默认域") : domain) → \(servers)"
            }
            out["scopes"] = rows.isEmpty ? nil : rows.joined(separator: L("，"))
        }
        return out
    }

    /// `text` as one word of a shell command, quoted when it has to be.
    package static func shellWord(_ text: String) -> String {
        let plain = !text.isEmpty && text.unicodeScalars.allSatisfy {
            CharacterSet.alphanumerics.contains($0) || "/._-".unicodeScalars.contains($0)
        }
        return plain ? text : "'" + text.replacingOccurrences(of: "'", with: "'\\''") + "'"
    }

    /// `#4 ads`, `#4`, or the default rule's word without either.
    static func rule(_ p: Params) -> String? {
        guard p.values["rule"] != nil || p.values["rule_name"] != nil else { return nil }
        guard let i = p.int("rule") else { return p.string("rule_name") ?? L("默认") }
        return "#\(i + 1)" + (p.string("rule_name").map { " \($0)" } ?? "")
    }

    /// A code's params read leniently: a missing or mistyped one is nil, and the phrase
    /// leaves that part out.
    struct Params {
        let values: [String: JSONValue]

        init(_ values: [String: JSONValue]) { self.values = values }

        func string(_ key: String) -> String? {
            guard let v = values[key] else { return nil }
            switch v {
            case .string(let s): return s.isEmpty ? nil : s
            case .number: return v.description
            default: return nil
            }
        }

        func int(_ key: String) -> Int? { values[key]?.intValue }

        /// A list of strings, joined with `、`.
        func list(_ key: String) -> String? {
            let items = values[key]?.arrayValue?.compactMap(\.stringValue) ?? []
            return items.isEmpty ? nil : items.joined(separator: L("、"))
        }

        /// `5 s`, `1.5 s`, `800 ms`, from `timeout_ms`.
        var timeout: String? {
            guard let ms = int("timeout_ms") else { return nil }
            if ms < 1000 { return "\(ms) \(Format.msUnit)" }
            if ms % 1000 == 0 { return "\(ms / 1000) " + L("s") }
            return String(format: "%.1f", locale: RivuletLanguage.current.locale, Double(ms) / 1000) + " " + L("s")
        }
    }

    /// Joins the parts that are present with ` · `.
    package static func join(_ parts: String?...) -> String {
        parts.compactMap { $0 }.joined(separator: " · ")
    }

    /// `latency.timeout`'s stage, as the latency details name it.
    package static func latencyStage(_ s: String?) -> String {
        s.flatMap { TextTable.phrase(.word, "latency_stage.\($0)") } ?? ""
    }
}
