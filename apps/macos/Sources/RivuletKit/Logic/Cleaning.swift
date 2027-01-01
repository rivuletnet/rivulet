import Foundation
import RivuletControl

/// A node source's cleaning steps (`process`) as the 清洗 tab edits them, beside what each
/// did to the last content (`subscription.list` for the saved steps, `subscription.preview`
/// for edited ones). The kernel runs the steps; this only reads, edits and writes their
/// configuration.
public struct CleaningStep: Identifiable, Equatable, Sendable {
    public enum Kind: String, CaseIterable, Sendable {
        case include, exclude, rename, dedupe, sort

        public var title: String {
            switch self {
            case .include: L("保留")
            case .exclude: L("去掉")
            case .rename: L("改名")
            case .dedupe: L("去重")
            case .sort: L("排序")
            }
        }
    }

    public struct Rename: Identifiable, Equatable, Sendable {
        public let id = UUID()
        public var pattern: String
        public var replace: String

        public init(pattern: String = "", replace: String = "") {
            self.pattern = pattern
            self.replace = replace
        }

        public static func == (a: Rename, b: Rename) -> Bool { a.pattern == b.pattern && a.replace == b.replace }
    }

    public let id = UUID()
    public var kind: Kind
    /// The regular expression of `include` and `exclude`.
    public var pattern = ""
    public var renames: [Rename] = []
    public var order: RivuletControl.SortOrder = .name

    public init(kind: Kind) {
        self.kind = kind
        if kind == .rename { renames = [Rename()] }
    }

    public init(_ step: ProcessStep) {
        switch step {
        case .include(let p): kind = .include; pattern = p
        case .exclude(let p): kind = .exclude; pattern = p
        case .rename(let rules): kind = .rename; renames = rules.map { Rename(pattern: $0.pattern, replace: $0.replace) }
        case .dedupe: kind = .dedupe
        case .sort(let o): kind = .sort; order = o
        }
    }

    public var step: ProcessStep {
        switch kind {
        case .include: .include(pattern)
        case .exclude: .exclude(pattern)
        case .rename: .rename(renames.map { RenameRule(pattern: $0.pattern, replace: $0.replace) })
        case .dedupe: .dedupe(true)
        case .sort: .sort(order)
        }
    }

    public static func == (a: CleaningStep, b: CleaningStep) -> Bool { a.step == b.step }

    /// What stops the step from being written, in a word.
    public var problem: String? {
        switch kind {
        case .include, .exclude: pattern.isEmpty ? L("缺正则") : nil
        case .rename: renames.isEmpty || renames.contains { $0.pattern.isEmpty } ? L("缺正则") : nil
        case .dedupe, .sort: nil
        }
    }
}

/// What a source's edited steps did to its last content, as the kernel previewed them.
public struct CleaningPreview: Equatable, Sendable {
    public var name: String
    /// The steps previewed: the edited ones, up to the first that is not complete.
    public var steps: [ProcessStep]
    public var effects: [ProcessEffect]
}

public enum Cleaning {
    /// A source's steps as configured.
    public static func steps(_ subscription: JSONValue?) -> [ProcessStep] {
        guard let list = subscription?["process"], list != .null,
            let data = try? JSONEncoder().encode(list)
        else { return [] }
        return (try? JSONDecoder().decode([ProcessStep].self, from: data)) ?? []
    }

    /// A source in a configuration, by name.
    public static func source(_ name: String, in config: JSONValue) -> JSONValue? {
        config["subscriptions"]?.arrayValue?.first { Profile.name($0) == name }
    }

    /// `config` with the source's steps replaced; nil when the source is not in it.
    public static func replacing(_ steps: [ProcessStep], of name: String, in config: JSONValue) -> JSONValue? {
        guard case .object(var o) = config, var subs = o["subscriptions"]?.arrayValue,
            let i = subs.firstIndex(where: { Profile.name($0) == name }), case .object(var s) = subs[i]
        else { return nil }
        if steps.isEmpty {
            s["process"] = nil
        } else {
            let data = (try? JSONEncoder().encode(steps)) ?? Data("[]".utf8)
            s["process"] = (try? JSONDecoder().decode(JSONValue.self, from: data)) ?? .array([])
        }
        subs[i] = .object(s)
        o["subscriptions"] = .array(subs)
        return .object(o)
    }

    /// What a step did, in a few words: `去掉 4`, `改名 12`, `移动 3`.
    public static func effect(_ e: ProcessEffect) -> String {
        switch e {
        case .include(let n), .exclude(let n), .dedupe(let n): L("去掉 %@", n)
        case .rename(let r): TextTable.text(.event, "subscription_updated", ["renamed": "\(r.changed.count)"]) + (r.errors > 0 ? L(" · 跳过 %@", r.errors) : "")
        case .sort(let s): L("移动 %@", s.moved)
        }
    }

    /// The names before and after a rename step.
    public static func renamed(_ e: ProcessEffect) -> [NameChange] {
        if case .rename(let r) = e { return r.changed }
        return []
    }

    /// Effects line up with steps while the steps are as the kernel last ran them; a step
    /// that differs, and every step after it, has no effect to show.
    public static func effects(saved: [ProcessStep], draft: [CleaningStep], effects: [ProcessEffect]) -> [ProcessEffect?] {
        var out: [ProcessEffect?] = []
        var same = true
        for (i, d) in draft.enumerated() {
            same = same && i < saved.count && saved[i] == d.step
            out.append(same && i < effects.count ? effects[i] : nil)
        }
        return out
    }

    /// The provider can report an expiry independently of a traffic allowance.
    public static func expiry(_ u: UserInfo?) -> String? {
        guard let e = u?.expire, e > 0, e <= 253_402_300_799 else { return nil }
        return Format.date(e * 1000)
    }

    /// Says so of a provider whose subscription ran out by `now`.
    public static func expired(_ u: UserInfo?, now: Date = Date()) -> String? {
        guard let e = u?.expire, e > 0, Double(e) <= now.timeIntervalSince1970 else { return nil }
        return TextTable.text(.message, "import_expired")
    }

    /// `2027-06-03 到期`, near as `4 天后到期` in the week before; that it is over after it.
    public static func ending(_ u: UserInfo?, now: Date = Date()) -> (text: String, near: Bool)? {
        if let over = expired(u, now: now) { return (over, true) }
        guard let e = u?.expire, let date = expiry(u) else { return nil }
        let days = (Double(e) - now.timeIntervalSince1970) / 86_400
        guard days < 7 else { return (L("%@ 到期", date), false) }
        let when = days < 1 ? Format.until(e * 1000, now: now) : L("%@ 天后", Int(days.rounded(.up)))
        return (TextTable.text(.attention, "subscription_expiring", ["expire_day": when]), true)
    }

    public static func allowance(_ u: UserInfo?) -> (remaining: String, fraction: Double, total: String)? {
        guard let u, let total = u.total, total > 0 else { return nil }
        // Saturate each deduction independently, even if the provider's counters would overflow together.
        let afterUpload = total - min(total, u.upload ?? 0)
        let left = afterUpload - min(afterUpload, u.download ?? 0)
        return (Format.plan(left), Double(left) / Double(total), Format.plan(total))
    }

    public static func quota(_ u: UserInfo?) -> (used: Double, line: String)? {
        guard let q = allowance(u) else { return nil }
        var line = L("剩余 %@", q.remaining)
        if let date = expiry(u) { line += L(" · 到期 %@", date) }
        return (1 - q.fraction, line)
    }

    /// Why nodes were skipped, in a few words.
    public static func skipReason(_ r: SkipReason) -> String {
        switch r {
        case .unsupportedType: TextTable.text(.reason, "subscription.unsupported_type")
        case .unsupportedField: TextTable.text(.reason, "subscription.unsupported_option")
        case .invalidField: TextTable.text(.reason, "import.invalid_item")
        case .unknown(let raw): raw
        }
    }
}

/// Changing a node source in the configuration file.
public enum SourceEdit {
    /// The operations that put `value` in the place of the source `name`, which may give it
    /// another name. Nil when the source is not in `config`.
    public static func replacing(_ name: String, with value: JSONValue, in config: JSONValue) -> [JSONValue]? {
        guard Cleaning.source(name, in: config) != nil else { return nil }
        return ComponentChange.put(value, section: "subscriptions", original: name, in: config)
    }
}
