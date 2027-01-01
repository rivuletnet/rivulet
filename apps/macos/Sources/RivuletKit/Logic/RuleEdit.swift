import Foundation
import RivuletControl

/// A rule as the editor shows it: conditions one row at a time ("且 域名后缀 example.com",
/// "且不 模式 全局"), then where it goes. Ported from the panel (`rule-edit.ts`).
public struct RuleDraft: Equatable, Sendable {
    public struct Row: Equatable, Sendable, Identifiable {
        public var id = UUID()
        /// `且不`: the rule matches only when this does not hold.
        public var negate = false
        public var field = "domain_suffix"
        /// Values as text, separated by commas or spaces, or one a line (`RuleText.linewise`); `true`/`false` for a yes-or-no field.
        public var text = ""

        public init(negate: Bool = false, field: String = "domain_suffix", text: String = "") {
            self.negate = negate
            self.field = field
            self.text = text
        }

        public static func == (a: Row, b: Row) -> Bool { a.negate == b.negate && a.field == b.field && a.text == b.text }

        public var values: [String] {
            if RuleText.linewise.contains(field) {
                return text.split(separator: "\n").map(String.init)
            }
            return text.split(whereSeparator: { $0 == "," || $0 == "，" || $0 == " " || $0 == "、" || $0 == "\n" }).map(String.init)
        }

        /// Adds a value after the ones the row has.
        public mutating func add(_ value: String) {
            guard !values.contains(value) else { return }
            text = (values + [value]).joined(separator: Self.separator(field))
        }

        /// What a new row starts with: a yes-or-no field with yes, a kind of network with the current one.
        public mutating func begin(network: String?) {
            switch RuleText.fieldIndex[field].map({ RuleText.fields[$0].kind }) {
            case .bool?: text = "true"
            case .networkType?: text = network.flatMap { NetworkNames.types.contains($0) ? $0 : nil } ?? NetworkNames.types[0]
            default: break
            }
        }

        /// About `field` instead, keeping what was typed where that can be a value of it.
        public mutating func become(_ field: String, network: String?) {
            let old = self.field
            self.field = field
            settle(from: old, network: network)
        }

        public mutating func settle(from old: String, network: String?) {
            func chosen(_ field: String) -> Bool {
                switch RuleText.fieldIndex[field].map({ RuleText.fields[$0].kind }) {
                case .bool?, .networkType?: true
                default: false
                }
            }
            if chosen(field) { begin(network: network) } else if chosen(old) { text = "" }
        }

        static func separator(_ field: String) -> String { RuleText.linewise.contains(field) ? "\n" : ", " }
    }

    /// One list of destinations can contain both names and addresses. A name
    /// or an address suffices, including when the list came from a site.
    static func siteRows(_ hosts: [String]) -> [Row] {
        var names: [String] = [], addresses: [String] = []
        for host in hosts {
            if Reroute.isIP(String(host.prefix { $0 != "/" })) { addresses.append(Reroute.single(host)) }
            else { names.append(host) }
        }
        var rows: [Row] = []
        if !names.isEmpty { rows.append(Row(field: "domain_suffix", text: names.joined(separator: ", "))) }
        if !addresses.isEmpty { rows.append(Row(field: "ip_cidr", text: addresses.joined(separator: ", "))) }
        return rows
    }

    public enum Action: String, Sendable { case route, reject }

    /// How long a temporary rule is to stay: as it is, for a while from now, or for good.
    public enum Lasts: Hashable, Sendable { case asIs, more(RerouteDraft.Duration), always }

    public var name = ""
    public var rows: [Row] = []
    /// Any one of the rows is enough, not all of them.
    public var either = false
    public var action: Action = .route
    public var outbound = ""
    /// Reject without answering.
    public var drop = false
    public var resolve = false
    public var disabled = false
    public var lasts = Lasts.asIs
    /// What the author wrote beside it in the file.
    public var comment = ""
    /// Conditions the rows cannot show (`any`, `all`, a `not` of several fields), kept as they are.
    public var extra: [String: JSONValue] = [:]
    /// The rule it is a draft of as it is written, and as the draft would write it: what is not
    /// changed stays as it is written, or the kernel would take it for another rule and count anew.
    private var given: [String: JSONValue] = [:]
    private var rewritten: [String: JSONValue] = [:]

    public init() {}

    /// The draft of an existing rule. `lists`: conditions the rule lists under `any` or `all`
    /// are rows as well, for an editor that can say which of the two it is.
    public init(rule: JSONValue, lists: Bool = false) {
        let any = lists ? RuleText.alternatives(rule) : nil
        either = any != nil
        let (rows, extraKeys) = (any ?? (lists ? RuleText.together(rule) : nil)).map { ($0, []) } ?? RuleText.rows(rule)
        self.rows = rows.map {
            Row(negate: $0.negate, field: $0.field, text: $0.values.joined(separator: Row.separator($0.field)))
        }
        for k in extraKeys { extra[k] = rule[k] }
        name = rule["name"]?.stringValue ?? ""
        action = rule["action"]?.stringValue == "reject" ? .reject : .route
        outbound = rule["to"]?.stringValue ?? ""
        drop = rule["method"]?.stringValue == "drop"
        resolve = rule["resolve"] == .bool(true)
        disabled = rule["disabled"] == .bool(true)
        rewritten = fields
        given = rule.objectValue ?? [:]
    }

    static func value(_ row: Row) -> JSONValue? {
        let kind = RuleText.fieldIndex[row.field].map { RuleText.fields[$0].kind }
        let values = row.values
        switch kind {
        case .bool?:
            return .bool(values.first != "false")
        case .port?:
            let nums = values.compactMap { Int($0) }.map { JSONValue.number(Double($0)) }
            if nums.isEmpty { return nil }
            return nums.count == 1 ? nums[0] : .array(nums)
        default:
            return values.isEmpty ? nil : .array(values.map(JSONValue.string))
        }
    }

    /// The rule the draft describes. Rows without values are left out; rows on the same
    /// field are merged ("or"); several negated rows become `not: {any: [...]}`.
    public var rule: JSONValue {
        var out = fields
        // Where the conditions are listed they are kept or written anew as a whole.
        let lists = given.keys.contains { $0 == "any" || $0 == "all" } && extra.isEmpty
        let conditions = Set(out.keys).union(rewritten.keys).subtracting(RuleText.ruleFields)
        if lists, conditions.allSatisfy({ out[$0] == rewritten[$0] }) {
            for key in conditions { out[key] = nil }
            for (key, value) in given where !RuleText.ruleFields.contains(key) { out[key] = value }
        }
        for (key, value) in given where (!lists || RuleText.ruleFields.contains(key)) && out[key] == rewritten[key] { out[key] = value }
        // How to refuse is nothing to a rule that does not.
        if out["action"]?.stringValue != "reject" { out["method"] = nil }
        return .object(out)
    }

    private var fields: [String: JSONValue] {
        var out: [String: JSONValue] = [:]
        let trimmed = name.trimmingCharacters(in: .whitespaces)
        if !trimmed.isEmpty { out["name"] = .string(trimmed) }
        if disabled { out["disabled"] = .bool(true) }
        var negative: [JSONValue] = []
        let listed = either ? rows.compactMap { row in Self.value(row).map { row.negate ? JSONValue.object(["not": .object([row.field: $0])]) : .object([row.field: $0]) } } : []
        if listed.count > 1 { out["any"] = .array(listed) }
        for row in listed.count > 1 ? [] : rows {
            guard let v = Self.value(row) else { continue }
            if row.negate {
                negative.append(.object([row.field: v]))
            } else if case .array(let more) = v, case .array(let had)? = out[row.field] {
                out[row.field] = .array(had + more)
            } else {
                out[row.field] = v
            }
        }
        for (k, v) in extra where k != "not" || negative.isEmpty { out[k] = v }
        if negative.count == 1 { out["not"] = negative[0] } else if negative.count > 1 { out["not"] = .object(["any": .array(negative)]) }
        if resolve { out["resolve"] = .bool(true) }
        if action == .reject {
            out["action"] = .string("reject")
            if drop { out["method"] = .string("drop") }
        } else {
            out["to"] = .string(outbound)
        }
        return out
    }

    /// Why the draft cannot be a rule yet, in words; nil when it can.
    public func problem(otherNames: [String]) -> String? {
        if action == .route && outbound.isEmpty { return L("选一个走向") }
        let trimmed = name.trimmingCharacters(in: .whitespaces)
        if !trimmed.isEmpty && otherNames.contains(trimmed) { return L("已经有一条规则叫「%@」", trimmed) }
        return nil
    }
}

/// A change to the route rules, as patch operations for each way of applying it.
public struct RuleChange: Equatable, Sendable {
    /// Against the configuration in effect, for a temporary modification and the preview.
    public var overlay: [JSONValue]
    /// Against the file, for writing; nil when the file does not have the rule.
    public var write: [JSONValue]?

    public static func json(_ ops: [JSONValue]) -> String {
        let enc = JSONEncoder()
        enc.outputFormatting = [.sortedKeys]
        return String(data: (try? enc.encode(JSONValue.array(ops))) ?? Data("[]".utf8), encoding: .utf8)!
    }

    /// How to address a rule: by its name when unique among `rules`, else by position.
    static func ref(_ rule: JSONValue, at index: Int, in rules: [JSONValue]) -> JSONValue {
        if let name = rule["name"]?.stringValue, rules.filter({ $0["name"]?.stringValue == name }).count == 1 {
            return .string(name)
        }
        return .number(Double(index))
    }

    static func op(_ name: String, _ fields: [String: JSONValue]) -> JSONValue {
        .object(fields.merging(["op": .string(name), "section": .string("rules")]) { a, _ in a })
    }

    /// Only the file has comments; left out, the rule keeps the one it has.
    private static func written(_ fields: [String: JSONValue], _ comment: String?) -> [String: JSONValue] {
        comment.map { fields.merging(["comment": .string($0)]) { a, _ in a } } ?? fields
    }

    /// Replacing the rule at an effective position with `value`.
    public static func replace(_ list: [RuleOrigin], file: [JSONValue], at index: Int, with value: JSONValue, comment: String? = nil) -> RuleChange {
        let o = list[index]
        let eff = list.map(\.rule)
        return RuleChange(
            overlay: [op("replace_rule", ["rule": ref(o.rule, at: index, in: eff), "value": value])],
            write: o.fileIndex.map { [op("replace_rule", written(["rule": ref(o.rule, at: $0, in: file), "value": value], comment))] })
    }

    public static func remove(_ list: [RuleOrigin], file: [JSONValue], at index: Int) -> RuleChange {
        let o = list[index]
        let eff = list.map(\.rule)
        return RuleChange(
            overlay: [op("remove_rule", ["rule": ref(o.rule, at: index, in: eff)])],
            write: o.fileIndex.map { [op("remove_rule", ["rule": ref(o.rule, at: $0, in: file)])] })
    }

    /// Inserting `value` so it lands at effective position `at` (the end when past it), with the
    /// rules under that place, or with those above it.
    public static func insert(_ list: [RuleOrigin], file: [JSONValue], at: Int, value: JSONValue, comment: String? = nil, under: Bool = false) -> RuleChange {
        let eff = list.map(\.rule)
        var overlay: [String: JSONValue] = ["value": value]
        if at < list.count { overlay["before"] = ref(list[at].rule, at: at, in: eff) }
        return RuleChange(overlay: [op("insert_rule", overlay)],
                          write: fileInsertion(list, file: file, at: at, under: under, value: value, comment: comment))
    }

    /// A heading on the last remaining rule belongs to that rule as far as the file editor
    /// knows. First make a pair under the heading, then put the old first rule second.
    /// Removing and reinserting it in the same patch keeps its original text and side note.
    private static func fileInsertion(
        _ list: [RuleOrigin], file: [JSONValue], at: Int, under: Bool, value: JSONValue,
        comment: String? = nil, removed: Int? = nil
    ) -> [JSONValue] {
        var fields = written(["value": value], comment)
        if let (side, anchor, fi) = anchor(list, at: at, under: under) {
            let index = removed.map { fi > $0 ? fi - 1 : fi } ?? fi
            if side == "before", let heading = anchor.heading, !list.contains(where: { $0.heading == heading && $0.fileIndex != fi }) {
                // Each operation addresses the slot at index, even for unnamed or identical rules.
                let slot = JSONValue.number(Double(index))
                fields["after"] = slot
                return [op("insert_rule", fields), op("remove_rule", ["rule": slot]),
                        op("insert_rule", ["after": slot, "value": anchor.rule])]
            }
            fields[side] = ref(anchor.rule, at: index, in: file)
        }
        return [op("insert_rule", fields)]
    }

    /// The comment above or below the rules of the file at `rules`, which are a block; none when
    /// empty. `parts`: they become one, apart from the others.
    public static func note(_ text: String, _ side: RuleNoting.Side, of rules: ClosedRange<Int>, parts: Bool) -> [JSONValue] {
        var fields: [String: JSONValue] = ["first": .number(Double(rules.lowerBound)), side == .above ? "above" : "below": .string(text)]
        if parts { fields["last"] = .number(Double(rules.upperBound)) }
        return [op("set_rule_block", fields)]
    }

    /// The rule of the file to name a place by: after the one above it, or before the one under it.
    private static func anchor(_ list: [RuleOrigin], at: Int, under: Bool) -> (side: String, rule: RuleOrigin, index: Int)? {
        let at = min(at, list.count)
        if under, let o = list[..<at].last(where: { $0.fileIndex != nil }), let i = o.fileIndex { return ("after", o, i) }
        return list[at...].first { $0.fileIndex != nil }.flatMap { o in o.fileIndex.map { ("before", o, $0) } }
    }

    /// Moving the rule at effective position `from` to position `to` in the list without
    /// it. Only rules the file has can move; temporary ones stay where their modification
    /// put them.
    public static func move(_ list: [RuleOrigin], file: [JSONValue], from: Int, to: Int, under: Bool = false) -> RuleChange? {
        guard list.indices.contains(from), let movingFile = list[from].fileIndex else { return nil }
        let moving = list[from]
        let eff = list.map(\.rule)
        var rest = list
        rest.remove(at: from)
        let effRest = rest.map(\.rule)
        var insertEff: [String: JSONValue] = ["value": moving.rule]
        if to < rest.count { insertEff["before"] = ref(rest[to].rule, at: to, in: effRest) }
        var fileRest = file
        if fileRest.indices.contains(movingFile) { fileRest.remove(at: movingFile) }
        let insertion = fileInsertion(rest, file: fileRest, at: to, under: under, value: moving.rule, removed: movingFile)
        return RuleChange(
            overlay: [op("remove_rule", ["rule": ref(moving.rule, at: from, in: eff)]), op("insert_rule", insertEff)],
            write: [op("remove_rule", ["rule": ref(moving.rule, at: movingFile, in: file)])] + insertion)
    }
}

/// How a connection's route reads in the preview: `proxy`, `拦截`, `丢弃`.
public enum RouteOutcomeText {
    @MainActor public static func text(_ o: RouteOutcome, _ store: KernelStore) -> String {
        if let r = o.reject { return r == .drop ? L("丢弃") : L("拦截") }
        return o.outbound.map(store.outboundName) ?? "—"
    }
}
