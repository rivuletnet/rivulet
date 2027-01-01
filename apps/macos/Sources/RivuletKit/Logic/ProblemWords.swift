import Foundation
import RivuletControl

/// A problem in words: what the lists, the chart and its own page call it.
package struct ProblemWords {
    package let problem: InsightProblem
    /// Names a network by its identifier.
    let network: (String) -> String?
    /// Names an outbound by its tag.
    let outbound: (String) -> String
    let calendar: Calendar

    package init(_ problem: InsightProblem, network: @escaping (String) -> String?, outbound: @escaping (String) -> String = { $0 },
                 calendar: Calendar = .current) {
        self.problem = problem
        self.network = network
        self.outbound = outbound
        self.calendar = calendar
    }

    private var place: String {
        (problem.object.kind == .network ? network(problem.object.name) : problem.networkId.flatMap(network)) ?? TextTable.text(.word, "scope.local_network")
    }

    /// What it happened to: `tokyo-naive`, `GitHub`, `家里`.
    package var object: String {
        switch problem.object.kind {
        case .network: place
        case .site: problem.site?.name ?? problem.site?.key ?? problem.object.name
        case .group: problem.object.name
        case .device: TextTable.text(.objectKind, "device")
        default: problem.object.name
        }
    }

    /// `tokyo-naive 变慢`, `GitHub 打不开`. Only the name for a kind newer than this app.
    package var title: String { phrase.map { TextTable.fill($0, ["subject": object]) } ?? object }

    /// `变慢`, `打不开`: the title where the name already stands.
    package var state: String? { phrase.map(Self.state) }

    /// The one the kernel names in `text`; by its kind for one of an earlier version.
    private var phrase: String? {
        problem.text.flatMap { $0.hasPrefix("problem.") ? TextTable.problem[String($0.dropFirst("problem.".count))] : nil }
            ?? Self.phrase(problem.kind.rawValue, of: problem.object.kind)
    }

    fileprivate static func phrase(_ kind: String, of object: ConclusionObjectKind) -> String? {
        TextTable.problem[kind + "/" + object.rawValue] ?? TextTable.problem[kind]
    }

    fileprivate static func state(_ phrase: String) -> String { phrase.replacingOccurrences(of: "{subject} ", with: "") }

    /// Where it lies, as far as the evidence tells: `慢在 tokyo-naive`. The title when it
    /// does not, or when this app has no words for it.
    package var headline: String {
        guard let leg = problem.slowIn else { return title }
        return TextTable.phrase(.leg, leg.rawValue + "/slow", ["outbound": node, "subject": object]) ?? title
    }

    /// The node the time went to, when only one can be meant.
    private var node: String {
        if problem.object.kind == .node { return outbound(problem.object.name) }
        let slow = (problem.measures ?? []).filter { $0.slow == true && $0.leg == .node }.compactMap(\.outbound)
        return slow.count == 1 ? outbound(slow[0]) : TextTable.text(.objectKind, "node")
    }

    package var symbol: String {
        switch problem.kind {
        case .failing: "xmark.circle.fill"
        case .switched: "arrow.left.arrow.right"
        case .captivePortal: "rectangle.portrait.and.arrow.right"
        default: problem.tone == .note ? "nosign" : "exclamationmark.triangle.fill"
        }
    }

    // MARK: When

    /// `昨天 21:10`, or the time alone today.
    package func start(_ now: Date) -> String {
        (calendar.isDate(started, inSameDayAs: now) ? "" : Self.day(started, now: now, calendar) + " ") + time(problem.startedMs)
    }

    /// `01:27 起`, `21:10 · 42 分钟`. The day it is under says the rest.
    package func when(_ now: Date) -> String {
        lasted.map { time(problem.startedMs) + $0 } ?? start(now) + L(" 起")
    }

    /// The same with its day, for where no day stands above: `昨天 21:10 · 42 分钟`.
    package func full(_ now: Date) -> String {
        start(now) + (lasted ?? L(" 起"))
    }

    private var lasted: String? {
        problem.endedMs == nil ? nil : " · " + Self.length(problem.lastMs - min(problem.lastMs, problem.startedMs))
    }

    package var started: Date { Date(timeIntervalSince1970: Double(problem.startedMs) / 1000) }

    private func time(_ ms: UInt64) -> String {
        let parts = calendar.dateComponents([.hour, .minute], from: Date(timeIntervalSince1970: Double(ms) / 1000))
        return String(format: "%02d:%02d", parts.hour ?? 0, parts.minute ?? 0)
    }

    package static func length(_ ms: UInt64) -> String {
        let minutes = ms / 60_000
        if minutes < 1 { return L("不到 1 分钟") }
        if minutes < 60 { return L("%@ 分钟", minutes) }
        let hours = minutes / 60
        if hours < 24 { return minutes % 60 == 0 || hours >= 10 ? L("%@ 小时", hours) : L("%@ 小时 %@ 分", hours, minutes % 60) }
        return hours % 24 == 0 ? L("%@ 天", hours / 24) : L("%@ 天 %@ 小时", hours / 24, hours % 24)
    }

    /// `今天`, `昨天`, `12月22日`.
    package static func day(_ date: Date, now: Date, _ calendar: Calendar = .current) -> String {
        if calendar.isDate(date, inSameDayAs: now) { return L("今天") }
        if let yesterday = calendar.date(byAdding: .day, value: -1, to: now), calendar.isDate(date, inSameDayAs: yesterday) { return L("昨天") }
        let parts = calendar.dateComponents([.month, .day], from: date)
        return L("%@月%@日", parts.month ?? 0, parts.day ?? 0)
    }

    // MARK: Facts

    package struct Fact: Equatable, Identifiable {
        package let label, value: String
        package var bad = false
        package var id: String { label }
    }

    /// What is known besides the times, and all there is without them.
    package var facts: [Fact] {
        let measured = problem.measures?.isEmpty == false
        var out: [Fact] = []
        func add(_ label: String, _ value: String?, bad: Bool = false) {
            if let value, !value.isEmpty { out.append(Fact(label: label, value: value, bad: bad)) }
        }
        for item in problem.outbounds ?? [] where item.flows > 0 {
            add(outbound(item.outbound), L("%@ / %@ 条失败", item.failed, item.flows), bad: item.failed * 2 > item.flows)
        }
        if let change = problem.switch {
            add(L("原来"), outbound(change.from))
            add(L("换到"), outbound(change.to))
            add(L("原因"), change.reason.flatMap { TextTable.reason[$0] })
            if let count = change.failures, count > 0 { add(L("连续失败"), L("%@ 次", count)) }
        }
        if !measured, problem.object.kind != .network, let id = problem.networkId { add(TextTable.text(.objectKind, "network"), network(id)) }
        if let changed = problem.networkChangedMs { add(L("连上网络"), time(changed)) }
        if !measured, problem.sitesAffected > 0 { add(L("影响的网站"), L("%@ 个", problem.sitesAffected)) }
        add(TextTable.text(.level, "handled"), problem.action.flatMap { TextTable.action[$0.rawValue] })
        if !measured { add(L("结束"), end) }
        return out + also
    }

    /// Why it ended: `已恢复`, `被「家里 变慢」取代`. Nothing when what took its place is not known.
    private var end: String? {
        guard problem.endedMs != nil, let end = problem.end else { return nil }
        guard end == .superseded else { return TextTable.conclusionEnd[end.rawValue] }
        return problem.supersededBy.flatMap { part in
            let subject = name(of: part)
            let title = Self.phrase(part.kind.rawValue, of: part.object.kind).map { TextTable.fill($0, ["subject": subject]) }
            return TextTable.phrase(.conclusionEnd, "superseded/by", ["problem": title ?? subject])
        }
    }

    private func name(of part: InsightProblemPart) -> String {
        switch part.object.kind {
        case .network: network(part.object.name) ?? TextTable.text(.word, "scope.local_network")
        case .device: TextTable.text(.objectKind, "device")
        default: part.siteName ?? Labels.outbound(part.object.name)
        }
    }

    /// What had the same cause and is not listed as a problem of its own, nor beside it as a site.
    private var also: [Fact] {
        var seen: Set<String> = [object]
        let sites = Set((problem.sites ?? []).map(\.site.key))
        let names = (problem.parts ?? []).filter { $0.object.kind != .site || !sites.contains($0.object.name) }.map(name(of:)).filter { seen.insert($0).inserted }
        return names.isEmpty ? [] : [Fact(label: L("同一个原因"), value: names.joined(separator: L("、")))]
    }
}

extension InsightLeg {
    package var title: String { TextTable.text(.leg, rawValue) }
}

extension InsightCondition {
    /// As the problem that makes it so is called.
    package func said(of axis: LinkKey.Axis) -> String {
        ProblemWords.phrase(rawValue, of: axis == .site ? .site : .node).map(ProblemWords.state) ?? rawValue
    }
}

extension InsightProblem {
    /// What its marks are coloured by.
    package enum Tone: Equatable, Sendable {
        case failing, slow
        /// Known, and nothing for the user to feel or do.
        case note
    }

    package var tone: Tone {
        switch kind {
        case .failing: .failing
        case .slow: .slow
        default: level == .needsYou || level == .tellsWhy ? .slow : .note
        }
    }

    /// Quiet for one that 发现 does not list.
    package var toneMarked: Tone { level == .recordOnly ? .note : tone }
}

/// The problems of one day, or those that hold now.
package struct ProblemDay: Identifiable {
    package let title: String
    package let problems: [InsightProblem]
    package var id: String { title }

    package static func group(_ problems: [InsightProblem], now: Date, calendar: Calendar = .current) -> [ProblemDay] {
        let running = problems.filter { $0.endedMs == nil }
        var out = running.isEmpty ? [] : [ProblemDay(title: L("现在"), problems: running)]
        for problem in problems.sorted(by: { $0.startedMs > $1.startedMs }) where problem.endedMs != nil {
            let title = ProblemWords.day(Date(timeIntervalSince1970: Double(problem.startedMs) / 1000), now: now, calendar)
            if let last = out.last, last.title == title {
                out[out.count - 1] = ProblemDay(title: title, problems: last.problems + [problem])
            } else {
                out.append(ProblemDay(title: title, problems: [problem]))
            }
        }
        return out
    }
}

extension InsightProblemMeasure {
    package var time: InsightMeasure {
        InsightMeasure(enough: enough, fromMs: fromMs, nowMs: nowMs, samples: samples, usualHighMs: usualHighMs, usualLowMs: usualLowMs, usualMs: usualMs)
    }
}
