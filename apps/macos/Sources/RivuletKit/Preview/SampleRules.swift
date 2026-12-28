import Foundation
import RivuletControl

/// What the author wrote around a rule.
struct RuleNote: Sendable {
    /// Begins a block, with this above it.
    var above: String?
    var below: String?
    var beside: String?
    var parted = false
}

/// Rules as people have them.
public enum RuleSample: String, CaseIterable, Sendable {
    /// A handful, three of which stand together under a title.
    case usual
    /// The same without a comment or a blank line.
    case bare
    /// Comments over, under, between and beside the rules.
    case notes
    /// Sentences over most rules, with commands in them, and few matches but the default's.
    case explained
    /// The usual ones with one for a while.
    case temporary
    /// One of everything a rule can be: turned off, never reached, long unused.
    case mixed
}

extension SampleKernel {
    private struct Line {
        var name: String?
        var note = RuleNote()
        var fields: [String: JSONValue]
        var hits: UInt64 = 0
        /// Minutes since the last match.
        var ago: UInt64?

        var rule: JSONValue { .object(fields.merging(name.map { ["name": .string($0)] } ?? [:]) { a, _ in a }) }
    }

    private static func list(_ values: String...) -> JSONValue { .array(values.map(JSONValue.string)) }

    private static let day: UInt64 = 1440

    private static let usual: [Line] = [
        Line(fields: ["mode": list("direct"), "to": .string("direct")], hits: 1_208, ago: 2 * day),
        Line(fields: ["network": list("icmp"), "to": .string("direct")], hits: 386, ago: 14),
        Line(note: .init(above: "国内直连", parted: true), fields: ["rule_set": list("cn", "games"), "not": .object(["mode": list("global")]), "to": .string("direct")], hits: 9_532, ago: 0),
        Line(name: "公司网站", fields: ["domain_suffix": list("example.com", "example.org"), "to": .string("direct")], hits: 2_917, ago: 3),
        Line(fields: ["rule_set": list("cn-ip"), "to": .string("direct")], hits: 4_120, ago: 1),
        Line(note: .init(parted: true), fields: ["protocol": list("quic"), "action": .string("reject")], hits: 611, ago: 6),
        Line(fields: ["network": list("udp"), "to": .string("udp")], hits: 1_734, ago: 0),
    ]

    private static let notes: [Line] = [
        Line(note: .init(above: "局域网和本机，不走代理"), fields: ["ip_is_private": .bool(true), "to": .string("direct")], hits: 386, ago: 1),
        Line(note: .init(beside: "打印机"), fields: ["domain_suffix": list("printer.example.net"), "to": .string("direct")], hits: 27, ago: 2 * day),
        Line(note: .init(above: "广告", parted: true), fields: ["rule_set": list("ads"), "action": .string("reject")], hits: 2_917, ago: 0),
        Line(name: "统计", note: .init(beside: "误伤过天气图标", parted: false), fields: ["domain_keyword": list("tracker"), "action": .string("reject")], hits: 52, ago: 95),
        Line(note: .init(above: "国内：域名在前，IP 在后，顺序不要换，换了会让所有没匹配到域名的连接先去解析一次", parted: true), fields: ["rule_set": list("cn"), "to": .string("direct")], hits: 9_532, ago: 0),
        Line(note: .init(), fields: ["rule_set": list("cn-ip"), "to": .string("direct")], hits: 4_120, ago: 1),
        Line(note: .init(above: "公司，要先连 VPN"), fields: ["any": .array([.object(["domain_suffix": list("corp.example.com")]), .object(["ip_cidr": list("10.20.0.0/16")])]), "to": .string("wg")], hits: 418, ago: 6),
        Line(note: .init(below: "以上每月看一次"), fields: ["domain_suffix": list("wiki.example.net"), "to": .string("wg")], hits: 88, ago: 20),
        Line(note: .init(parted: true), fields: ["network": list("udp"), "to": .string("udp")], hits: 1_734, ago: 0),
    ]

    private static let explained: [Line] = [
        Line(note: .init(above: "`rivulet mode direct` 时全部直连"), fields: ["mode": list("direct"), "to": .string("direct")]),
        Line(note: .init(above: "ping 走代理测不出真实延迟", parted: true), fields: ["network": list("icmp"), "to": .string("direct")]),
        Line(note: .init(above: "常用的国内网站直连。`rivulet mode global` 时跳过这两条，其余照常", parted: true), fields: ["rule_set": list("cn", "games"), "not": .object(["mode": list("global")]), "to": .string("direct")], hits: 42, ago: 0),
        Line(name: "公司网站", fields: ["domain_suffix": list("example.com", "example.org"), "to": .string("direct")]),
        Line(note: .init(above: "只看没有域名的连接。有域名的不为这条规则去解析，要不然每次打开网页都会先等一次 DNS；想知道某个网站走了哪条，用 `rivulet why www.example.com` 查，改完再用 `rivulet check` 看一遍有没有写错，没有问题才保存", parted: true), fields: ["rule_set": list("cn-ip"), "to": .string("direct")], hits: 5, ago: 7),
        Line(note: .init(beside: "视频卡的时候先 `rivulet rules disable quic` 试试", parted: true), fields: ["protocol": list("quic"), "action": .string("reject")], hits: 611, ago: 2),
        Line(note: .init(below: "以上两条每月看一次"), fields: ["network": list("udp"), "to": .string("udp")], hits: 2, ago: 15),
        Line(name: "论文", fields: ["domain_suffix": list("papers.example.net"), "to": .string("hk-naive")], hits: 1_734, ago: 95),
    ]

    private static func lines(_ sample: RuleSample) -> [Line] {
        switch sample {
        case .usual, .temporary: usual
        case .bare: usual.map { line in
            var line = line
            line.note = RuleNote()
            return line
        }
        case .notes: notes
        case .explained: explained
        case .mixed: few
        }
    }

    /// The rule sets these rules use.
    private static func sets(_ nowMs: UInt64) -> [RuleSetStatus] {
        func set(_ name: String, domains: UInt64 = 0, ips: UInt64 = 0, local: Bool = false, failed: Bool = false, updated: UInt64) -> RuleSetStatus {
            RuleSetStatus(
                category: failed ? .connect : nil, checkedAtMs: local ? nil : nowMs - 3_600_000, code: failed ? .downloadConnect : nil, entries: 1,
                error: failed ? "connect: connection refused" : nil, format: local ? "source" : "binary",
                items: RuleSetItems(domain: 0, domainKeyword: 0, domainRegex: 0, domainSuffix: domains, ipCidr: ips, sourceIpCidr: 0),
                name: name, nextUpdateMs: local ? nil : nowMs + 20 * 3_600_000, params: failed ? [:] : nil, path: local ? "rules/\(name).json" : nil,
                result: local ? nil : failed ? .failed : .updated, source: local ? "rules/\(name).json" : ruleSetAddress(name), type: local ? .local : .remote,
                updateIntervalMs: local ? nil : 86_400_000, updatedAtMs: nowMs - updated * 60_000)
        }
        return [
            set("cn", domains: 12_480, updated: 180), set("cn-ip", ips: 8_612, updated: 180), set("games", domains: 640, updated: 3 * day),
            set("ads", domains: 84_635, failed: true, updated: 2 * day), set("lan", ips: 5, local: true, updated: 9 * day),
        ]
    }

    private static func with(sets: [RuleSetStatus], _ config: JSONValue) -> JSONValue {
        guard case .object(var fields) = config else { return config }
        fields["rule_sets"] = .array(sets.map { set in
            .object([
                "name": .string(set.name), "type": .string(set.type == .local ? "local" : "remote"), "format": .string(set.format),
            ].merging(set.type == .local ? ["path": .string(set.source)] : ["url": .string(set.source), "update_interval": .string("24h")]) { a, _ in a })
        })
        return .object(fields)
    }

    private static let few: [Line] = [
        Line(name: "公司内网", note: .init(beside: "VPN 没连上时打不开，先看端点"), fields: ["domain_suffix": list("corp.example.com"), "to": .string("wg")], hits: 418, ago: 6),
        Line(note: .init(beside: "银行只认国内地址"), fields: ["domain_suffix": list("bank.example.cn", "pay.example.cn", "card.example.cn"), "to": .string("direct")], hits: 27, ago: 2 * day),
        Line(name: "视频", fields: ["domain_suffix": list("example.com"), "not": .object(["domain": list("mail.example.com")]), "to": .string("proxy")], hits: 1_204, ago: 0),
        Line(fields: ["ip_is_private": .bool(true), "to": .string("direct")], hits: 386, ago: 1),
        Line(name: "广告", note: .init(beside: "误伤过天气的图标，见下面\n1. weather.example.net 要放在这条前面\n2. 每月看一次列表有没有更新"), fields: ["rule_set": list("ads"), "action": .string("reject")], hits: 2_917, ago: 0),
        Line(name: "国内网站", fields: ["rule_set": list("cn"), "to": .string("direct")], hits: 9_532, ago: 0),
        Line(name: "游戏", note: .init(beside: "UDP 走 Snell"), fields: ["network": list("udp"), "not": .object(["port": .number(53)]), "to": .string("udp")], hits: 611, ago: 95),
        Line(name: "旧博客", fields: ["domain": list("www.example.com"), "to": .string("direct")]),
        Line(fields: ["domain_keyword": list("tracker"), "action": .string("reject"), "method": .string("drop"), "disabled": .bool(true)], hits: 52, ago: 9 * day),
        Line(note: .init(beside: "去年出差时用的"), fields: ["domain_suffix": list("hotel.example.net"), "to": .string("hk-naive")], hits: 74, ago: 163 * day),
        Line(name: "会议", fields: ["any": .array([.object(["process_name": list("Meeting")]), .object(["ip_cidr": list("203.0.113.0/26"), "port": .number(8801)])]), "to": .string("tokyo-snell6")], hits: 88, ago: 41 * day),
    ]

    private static func many(_ count: Int) -> [Line] {
        let topics = ["视频", "音乐", "论文", "代码", "地图", "购物", "新闻", "天气", "图床", "论坛"], ways = ["proxy", "direct", "hk-naive", "sg-naive", "udp"]
        return few + (few.count..<count).map { i in
            let topic = topics[i % topics.count]
            return Line(
                name: i % 3 == 0 ? nil : "\(topic) \(i / topics.count + 1)", note: .init(beside: i % 7 == 0 ? "\(topic)的镜像，主站慢时用" : nil),
                fields: [i % 5 == 0 ? "domain" : "domain_suffix": list("site\(i).example.net"), "to": .string(ways[i % ways.count])],
                hits: UInt64(i * 37 % 900), ago: i * 37 % 900 == 0 ? nil : UInt64(i * i) * 3)
        }
    }

    /// Puts these rules in effect, or as many as `count`.
    public func showRules(_ sample: RuleSample = .mixed, count: Int? = nil, now: Date = Date()) {
        guard var view = response(Methods.configGet.name, as: ConfigView.self) else { return }
        changesProfiles = true
        let nowMs = UInt64(now.timeIntervalSince1970 * 1000)
        let lines = count.map(Self.many) ?? Self.lines(sample)
        let sets = Self.sets(nowMs)
        let temporary = Line(name: "下载走直连", fields: ["domain_suffix": Self.list("cdn.example.org"), "to": .string("direct")], hits: 12, ago: 5)
        let file = lines.map(\.rule)
        view.file.config = Self.with(sets: sets, Self.with(file, view.file.config))
        view.config = Self.with(sets: sets, view.config)
        respond(Methods.ruleSetList.name, with: sets)
        view.overlays = [RuleSample.usual, .bare, .notes, .explained].contains(sample) && count == nil ? [] : [Overlay(
            actor: "macOS App", createdAtMs: nowMs - 8 * 60_000, expiresAtMs: nowMs + 52 * 60_000, id: 3, note: "下载走直连",
            ops: .array([.object(["op": .string("insert_rule"), "section": .string("rules"), "before": .number(5), "value": temporary.rule])]))]
        view.config = Self.with(view.overlays.first.flatMap { Self.apply($0.ops.arrayValue ?? [], to: file) } ?? file, view.config)
        for line in lines + [temporary] {
            let key = Self.content(line.rule)
            ruleNotes[key] = line.note
            ruleCounts[key] = HitCount(hits: line.hits, lastHitMs: line.ago.map { nowMs - $0 * 60_000 - 9_000 }, sinceMs: nowMs - 200 * Self.day * 60_000)
        }
        lay(&view)
        respond(Methods.configGet.name, with: view)
        respond(Methods.overlayList.name, with: view.overlays)
        inEffect(view)
        countRules(view.config)
        ruleFlows(view)
    }

    /// Connections that took these rules, as the kernel words it.
    private func ruleFlows(_ view: ConfigView) {
        let nowMs = UInt64(Date().timeIntervalSince1970 * 1000)
        let apps = [("com.apple.Safari", "Safari"), ("com.apple.podcasts", "Podcasts"), ("com.apple.Music", "Music"), ("com.apple.mail", "Mail")]
        for key in [Methods.flowsList.name, Methods.flowsList.name + ".closed", Methods.flowsList.name + ".rejected"] {
            guard var flows = response(key, as: FlowList.self) else { continue }
            for i in flows.flows.indices {
                let (host, port) = HostPort.split(flows.flows[i].destination)
                let name = flows.flows[i].domain ?? host
                let rules = Profile.rules(view.config)
                let at = Self.match(name, port, flows.flows[i].network, rules, "rule")
                flows.flows[i].route.reason = at.map { "rule \($0 + 1)" + (rules[$0]["name"]?.stringValue.map { " (\($0))" } ?? "") } ?? "final"
                flows.flows[i].generation = view.generation
                flows.flows[i].registrableDomain = flows.flows[i].domain.map { $0.split(separator: ".").suffix(2).joined(separator: ".") }
                let app = apps[i % apps.count]
                flows.flows[i].origin = FlowOrigin(key: app.0, kind: .app, name: app.1)
                flows.flows[i].detail = FlowDetail(processPath: "/Applications/\(app.1).app/Contents/MacOS/\(app.1)")
                if flows.flows[i].endedMs == nil { flows.flows[i].startedMs = nowMs - UInt64(i + 1) * 47_000 }
            }
            respond(key, with: flows)
        }
    }

    /// What makes a rule the same one for its count and its comment.
    static func content(_ rule: JSONValue) -> String {
        guard case .object(var fields) = rule else { return "" }
        fields["name"] = nil
        fields["disabled"] = nil
        return RuleText.canonical(.object(fields))
    }

    /// What the operations of a patch on the file do to the comments, as the kernel keeps them.
    func note(_ ops: [JSONValue], on rules: [JSONValue]) {
        var rules = rules
        var notes = rules.map { ruleNotes[Self.content($0)] ?? RuleNote() }
        var carried: [String: RuleNote] = [:]
        /// Whether the rule at `i` begins a block.
        func begins(_ i: Int) -> Bool { i <= 0 || i >= notes.count || notes[i].parted || notes[i].above != nil || notes[i - 1].below != nil }
        for op in ops {
            let value = op["value"]
            let comment = op["comment"]?.stringValue.map { $0.isEmpty ? nil : $0 }
            switch op["op"]?.stringValue {
            case "replace_rule":
                guard let i = Self.find(op["rule"], in: rules), let value else { return }
                let old = Self.content(rules[i]), new = Self.content(value)
                if old != new { ruleCounts[new] = ruleCounts[old] }
                guard let comment else { break }
                // Where it is written already, or on the rule's own line.
                let alone = begins(i) && begins(i + 1)
                if alone, notes[i].beside == nil, notes[i].above != nil { notes[i].above = comment }
                else if alone, notes[i].beside == nil, notes[i].below != nil { notes[i].below = comment }
                else { notes[i].beside = comment }
            case "remove_rule":
                guard let i = Self.find(op["rule"], in: rules) else { return }
                var gone = notes[i]
                if !begins(i + 1), begins(i) {
                    (notes[i + 1].above, notes[i + 1].parted) = (gone.above, gone.parted)
                    gone.above = nil
                } else if !begins(i), begins(i + 1) {
                    notes[i - 1].below = gone.below
                    gone.below = nil
                } else if begins(i), i + 1 < notes.count, gone.parted { notes[i + 1].parted = true }
                notes.remove(at: i)
                gone.parted = false
                carried[Self.content(rules[i])] = gone
            case "insert_rule":
                guard let value else { return }
                var new = carried[Self.content(value)] ?? RuleNote()
                if let comment { new.beside = comment }
                if let i = Self.find(op["after"], in: rules) {
                    if notes[i].below != nil { (new.below, notes[i].below) = (notes[i].below, nil) }
                    notes.insert(new, at: i + 1)
                } else if let i = Self.find(op["before"], in: rules) {
                    if begins(i), !begins(i + 1) || notes[i].above == nil {
                        (new.above, new.parted) = (notes[i].above ?? new.above, notes[i].parted)
                        (notes[i].above, notes[i].parted) = (nil, false)
                    }
                    notes.insert(new, at: i)
                } else { notes.append(new) }
            case "set_rule_block":
                guard let first = op["first"]?.intValue, notes.indices.contains(first) else { return }
                let last = op["last"]?.intValue ?? notes.indices.dropFirst(first).first { begins($0 + 1) } ?? first
                if let above = op["above"]?.stringValue {
                    if !begins(first) { notes[first].parted = true }
                    if !begins(last + 1) { notes[last + 1].parted = true }
                    notes[first].above = above.isEmpty ? nil : above
                }
                if let below = op["below"]?.stringValue { notes[last].below = below.isEmpty ? nil : below }
            default: return
            }
            rules = Self.apply([op], to: rules) ?? rules
        }
        for (rule, note) in zip(rules, notes) { ruleNotes[Self.content(rule)] = note }
    }

    /// Counts by what the rules are, as the kernel keeps them over changes.
    func countRules(_ config: JSONValue) {
        guard !ruleCounts.isEmpty, var hits = response(Methods.routeHits.name, as: RouteHits.self) else { return }
        hits.rules = Profile.rules(config).enumerated().map { i, rule in
            let count = ruleCounts[Self.content(rule)] ?? HitCount(hits: 0, sinceMs: UInt64(Date().timeIntervalSince1970 * 1000))
            return RuleHit(hits: count.hits, index: UInt64(i), lastHitMs: count.lastHitMs, name: rule["name"]?.stringValue, sinceMs: count.sinceMs)
        }
        respond(Methods.routeHits.name, with: hits)
        let blocked = Profile.rules(config).enumerated().compactMap { i, rule -> RuleFinding? in
            guard rule["disabled"] != .bool(true), let host = rule["domain"]?.arrayValue?.first?.stringValue,
                  let by = Self.match(host, nil, .tcp, Profile.rules(config), "rule"), by < i else { return nil }
            let name = Profile.rules(config)[by]["name"]?.stringValue
            return RuleFinding(level: .warning, message: "rule \(i) can never match", name: rule["name"]?.stringValue, policy: "route", rule: UInt64(i), shadowedBy: UInt64(by), shadowedByName: name)
        }
        if var plan = response(Methods.configPlan.name, as: Preview.self) {
            plan.findings = blocked
            respond(Methods.configPlan.name, with: plan)
        }
    }

    /// The blocks and comments of the rules in effect, as the kernel says them.
    func lay(_ view: inout ConfigView) {
        let notes = Profile.rules(view.config).map { ruleNotes[Self.content($0)] ?? RuleNote() }
        let firsts = notes.indices.filter { $0 == 0 || notes[$0].parted || notes[$0].above != nil || notes[$0 - 1].below != nil }
        let blocks = firsts.enumerated().map { n, first in
            let last = (n + 1 < firsts.count ? firsts[n + 1] : notes.count) - 1
            return RuleBlock(above: notes[first].above, below: notes[last].below, first: UInt64(first), spaced: notes[first].parted || first > 0 && notes[first - 1].below != nil ? true : nil)
        }
        view.ruleBlocks = blocks.count > 1 || blocks.contains { $0.above != nil || $0.below != nil } ? blocks : nil
        let comments = notes.indices.compactMap { i -> RuleComment? in
            let alone = firsts.contains(i) && (i + 1 == notes.count || firsts.contains(i + 1))
            let all = (alone ? [notes[i].above, notes[i].beside, notes[i].below] : [notes[i].beside]).compactMap { $0 }
            return all.isEmpty ? nil : RuleComment(beside: notes[i].beside, index: UInt64(i), text: all.joined(separator: "\n"))
        }
        view.ruleComments = comments.isEmpty ? nil : comments
    }
}
