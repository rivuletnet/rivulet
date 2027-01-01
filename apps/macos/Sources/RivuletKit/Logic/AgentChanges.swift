import Foundation
import RivuletControl

/// What a coding agent changed (`agent.changes`), in words: `Claude Code 改了 2 条规则`, and what
/// else under it. Nothing the user did is among them.
public enum AgentChangeText {
    /// The agent's name: the ones the command line knows, else the one it gave.
    public static func name(_ actor: String?) -> String {
        guard let actor, !actor.isEmpty else { return "Agent" }
        return agent(actor) ?? actor
    }

    /// The name of an agent the command line knows by what it signs with; nil for anyone else.
    public static func agent(_ actor: String) -> String? { TextTable.phrase(.word, "agent.\(actor)") }

    public static func title(_ c: AgentChange) -> String {
        "\(name(c.actor)) \(parts(c).first ?? L("改了配置文件"))"
    }

    /// Why it does not hold any more, if so, and what it changed besides what the title says.
    public static func detail(_ c: AgentChange) -> String? {
        let gone = c.takenBack.flatMap { ReasonText.phrase($0.code, $0.params ?? [:]) }
        let rest = [gone].compactMap { $0 } + parts(c).dropFirst()
        return rest.isEmpty ? nil : rest.joined(separator: " · ")
    }

    static func parts(_ c: AgentChange) -> [String] {
        var out: [String] = []
        if let name = c.profile { out.append(L("换用配置「%@」", name)) }
        out += (c.sections ?? []).map { L("改了%@", section($0)) }
        if c.file == true, out.isEmpty { out.append(L("改了配置文件")) }
        out += (c.temporary ?? []).map { L("临时改了%@", section($0)) }
        if let n = c.removedOverlays, n > 0 { out.append(L("撤销了 %@ 项临时修改", n)) }
        if let on = c.standby { out.append(on ? L("让 Rivulet 待机") : L("结束了待机")) }
        if let capture = c.capture { out.append(self.capture(capture)) }
        if let mode = c.mode { out.append(L("切到%@模式", ModeText.name(mode))) }
        let selections = c.selections ?? []
        if selections.count == 1 {
            out.append(L("把%@换到%@", quoted(selections[0].group), quoted(selections[0].member)))
        } else if !selections.isEmpty {
            out.append(L("换了 %@ 个组的节点", selections.count))
        }
        if !(c.device ?? []).isEmpty { out.append(L("改了本机设置")) }
        return out
    }

    private static func quoted(_ name: String) -> String { L("「%@」", name) }

    static func capture(_ c: CaptureSettings) -> String {
        let ways = [
            c.systemProxy == true ? TextTable.text(.word, "capture_way.system_proxy") : nil,
            c.tun == true ? TextTable.text(.word, "capture_way.tun") : nil,
        ].compactMap { $0 }
        return ways.isEmpty ? L("关闭了接管") : L("打开了%@", ways.joined(separator: L("和 ")))
    }

    /// ` 2 条规则`, ` DNS`: with the space a number or a Latin word takes after Chinese.
    private static func section(_ s: SectionChange) -> String {
        let n = s.changed
        return switch s.section {
        case .nodes: L(" %@ 个节点", n)
        case .groups: L(" %@ 个组", n)
        case .subscriptions: L(" %@ 个节点来源", n)
        case .endpoints: L(" %@ 个网络端点", n)
        case .ruleSets: L(" %@ 个规则集", n)
        case .rules: L(" %@ 条规则", n)
        case .final: L("默认去向")
        case .dns: " DNS"
        case .managed: L("订阅地址")
        case .latencyTest: L("测速设置")
        case .unknown(let raw): " \(raw)"
        }
    }

    /// The notice for it. It can be put back, or else only looked at.
    static func notice(_ c: AgentChange) -> Attention {
        Attention(
            id: "agent:\(c.id)", tone: .waiting, text: title(c), detail: detail(c),
            actions: c.undoable ? [.undoAgent(c.id)] : [.openAgentChange(c.id)])
    }
}

extension AgentChange: Identifiable {}

public enum ModeText {
    /// `规则`, `全局`, `直连`, or the name of a mode of the user's own.
    public static func name(_ mode: String) -> String { TextTable.phrase(.word, "mode.\(mode)") ?? mode }
}

/// The entries two configurations differ by, a line each: what a person would look for to
/// see what was changed.
public struct ConfigChangeLine: Identifiable, Equatable, Sendable {
    public enum Kind: Equatable, Sendable { case added, removed, edited }
    public let id: Int
    public let kind: Kind
    /// The section the line is in, by its key; one title covers the lines of a section.
    public let section: String
    public let text: String
    public let target: String?

    public static func lines(from before: JSONValue, to after: JSONValue) -> [ConfigChangeLine] {
        guard case .object(let a) = before, case .object(let b) = after else { return [] }
        var out: [ConfigChangeLine] = []
        func add(_ kind: Kind, _ section: String, _ text: String, _ target: String? = nil) {
            out.append(ConfigChangeLine(id: out.count, kind: kind, section: section, text: text, target: target))
        }
        /// Entries by name: those with one keep it when edited.
        func named(_ section: String, _ x: JSONValue?, _ y: JSONValue?) {
            let old = x?.arrayValue ?? [], new = y?.arrayValue ?? []
            func name(_ v: JSONValue) -> String { v["name"]?.stringValue ?? "" }
            let was = Dictionary(old.map { (name($0), $0) }, uniquingKeysWith: { first, _ in first })
            let names = Set(new.map(name))
            for v in new {
                if let earlier = was[name(v)] {
                    if earlier != v { add(.edited, section, name(v)) }
                } else {
                    add(.added, section, name(v))
                }
            }
            for v in old where !names.contains(name(v)) { add(.removed, section, name(v)) }
        }
        /// Rules have no identity but their content: an edited one is one gone and one new.
        func rules(_ section: String, _ x: JSONValue?, _ y: JSONValue?) {
            let old = x?.arrayValue ?? [], new = y?.arrayValue ?? []
            var left = old, fresh: [JSONValue] = []
            for v in new {
                if let i = left.firstIndex(of: v) { left.remove(at: i) } else { fresh.append(v) }
            }
            for v in fresh { add(.added, section, RuleText.title(v), section == "rules" ? RuleText.target(v) : nil) }
            for v in left { add(.removed, section, RuleText.title(v), section == "rules" ? RuleText.target(v) : nil) }
            if fresh.isEmpty, left.isEmpty, old != new { add(.edited, section, L("顺序变化")) }
        }
        rules("rules", a["rules"], b["rules"])
        if a["final"] != b["final"] { add(.edited, "final", Profile.final(before) ?? "—", Profile.final(after) ?? "—") }
        for key in ["nodes", "groups", "subscriptions", "endpoints", "rule_sets"] { named(key, a[key], b[key]) }
        if a["dns"] != b["dns"] {
            named("dns", a["dns"]?["servers"], b["dns"]?["servers"])
            rules("dns", a["dns"]?["rules"], b["dns"]?["rules"])
            let kept: Set<String> = ["servers", "rules"]
            let x = a["dns"]?.objectValue ?? [:], y = b["dns"]?.objectValue ?? [:]
            for key in Set(x.keys).union(y.keys).subtracting(kept).sorted() where x[key] != y[key] { add(.edited, "dns", key) }
        }
        let told: Set<String> = ["rules", "final", "nodes", "groups", "subscriptions", "endpoints", "rule_sets", "dns"]
        for key in Set(a.keys).union(b.keys).subtracting(told).sorted() where a[key] != b[key] { add(.edited, "other", key) }
        return out
    }
}
