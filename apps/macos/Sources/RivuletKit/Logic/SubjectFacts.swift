import Foundation
import RivuletControl

/// How an app, a site or an outbound stands, in a few words beside its name.
package struct SubjectStatus {
    package let text: String
    package let tone: InsightProblem.Tone
    /// The running problem behind it.
    package var problem: InsightProblem?
    /// The connections that failed are what there is to look at.
    package var failed = false
    /// Whether there is more to see of it.
    package var leads: Bool { problem != nil || failed }
}

/// What stands under its name.
package struct SubjectFact: Identifiable, Equatable {
    package enum Value: Equatable {
        case text(String)
        /// Now, and what it usually is.
        case latency(Double?, usual: Double?)
        case bytes(down: UInt64, up: UInt64)
        case rates(down: UInt64, up: UInt64)
    }
    package let name: String
    package let value: Value
    package var id: String { name }
}

extension WindowModel {
    /// Nil when there is nothing to say of it yet, or the figures say it.
    package func status(_ answer: SubjectReport.Answer?, live: SubjectLive) -> SubjectStatus? {
        switch answer {
        case .site(let detail):
            if let problem = live.trouble?.problem ?? discovery.running(detail.usage.problem) {
                return SubjectStatus(text: store.words(problem).title, tone: problem.toneMarked, problem: problem)
            }
            if let status = Self.troubled(live) { return status }
            return SubjectStatus(text: detail.usage.flows == 0 && live.total == 0 ? L("没有连接") : L("正常"), tone: .note)
        case .exit(let use, _, _):
            if let problem = discovery.running(use.problem) {
                let words = store.words(problem)
                return SubjectStatus(text: [words.state, words.when(Date())].compactMap { $0 }.joined(separator: L("，")), tone: problem.toneMarked, problem: problem)
            }
            if live.fails, let status = Self.troubled(live) { return status }
            if use.flows == 0 && live.total == 0 { return SubjectStatus(text: L("没有连接"), tone: .note) }
            // Slower than usual, but not found to be a problem: the two numbers say it.
            if let now = use.time.nowMs, let high = use.time.usualHighMs, now > high { return nil }
            return SubjectStatus(text: L("正常"), tone: .note)
        case .app(let origin, _):
            if live.trouble?.condition == .failing || live.fails, let status = Self.troubled(live) { return status }
            let slow = (origin.sites ?? []).filter { live.condition(of: $0.site.key) == .slow }.count
            if slow > 0 { return SubjectStatus(text: L("%@ 个网站变慢", slow), tone: .slow) }
            return Self.troubled(live) ?? SubjectStatus(text: L("正常"), tone: .note)
        case nil: return nil
        }
    }

    /// How many hosts are in trouble: red only when the list has it red.
    private static func troubled(_ live: SubjectLive) -> SubjectStatus? {
        HostReach.words(live.troubled).map { SubjectStatus(text: $0, tone: live.trouble != nil ? .failing : .note, failed: true) }
    }

    package func facts(_ answer: SubjectReport.Answer?, live: SubjectLive, model: FlowGroupsModel) -> [SubjectFact] {
        let rates = SubjectFact(name: L("现在"), value: .rates(down: live.down, up: live.up))
        func day(_ down: UInt64, _ up: UInt64) -> SubjectFact { SubjectFact(name: L("24 小时"), value: .bytes(down: down, up: up)) }
        let blocked = live.blocked == 0 ? [] : [SubjectFact(name: L("DNS 拦截"), value: .text(L("%@ 个域名", live.blocked)))]
        switch answer {
        case .site(let detail):
            var out: [SubjectFact] = []
            // Where it goes now; the latest connection may be from before that changed.
            let current = detail.outbounds.first { $0.current == true }?.outbound ?? live.latest?.outbound ?? detail.usage.outbound
            if let current { out.append(.init(name: L("出口"), value: .text(store.outboundName(current)))) }
            if let row = live.latest, row.outbound == current { out.append(.init(name: TextTable.text(.word, "mode.rule"), value: .text(model.flows.ruleTitle(row)))) }
            return out + blocked + [day(detail.usage.downloadedBytes, detail.usage.uploadedBytes)]
        case .exit(let use, _, _):
            // What got through before it failed says nothing of now.
            let now = discovery.trouble(of: use.outbound)?.kind == .failing ? nil : use.time.nowMs
            var out = [SubjectFact(name: L("延迟"), value: .latency(now, usual: use.time.usualMs)), SubjectFact(name: L("没连上"), value: .text(live.troubled.isEmpty ? L("无") : L("%@ 个域名", live.troubled.count)))]
            if let udp = use.udp { out.append(.init(name: "UDP", value: .text(udp ? L("可用") : L("不可用")))) }
            return out + [day(use.downloadedBytes, use.uploadedBytes)]
        case .app(let origin, _): return [rates] + blocked + [day(origin.downloadedBytes, origin.uploadedBytes)]
        case nil: return [rates]
        }
    }
}

/// A site an app went to, or that went through an outbound.
package struct SubjectSite: Identifiable, Equatable {
    package let site: SiteKey
    /// As the list marks it.
    package let condition: InsightCondition
    /// Its hosts in trouble, when there are any.
    package let live: SubjectLive.Site?
    package var time: Double?
    package var bytes: UInt64?
    package var id: String { site.key }

    private var weight: Int { condition == .failing ? 3 : condition == .slow ? 2 : live != nil ? 1 : 0 }

    /// The ones with something wrong first; the rest as the kernel ordered them.
    package static func of(_ answer: SubjectReport.Answer?, live: SubjectLive) -> [SubjectSite] {
        let rows: [SubjectSite] = switch answer {
        case .exit(_, _, let sites):
            sites.map { .init(site: $0.site, condition: live.condition(of: $0.site.key), live: live.sites[$0.site.key], time: $0.response.nowMs) }
        case .app(let origin, _):
            (origin.sites ?? []).map {
                .init(site: $0.site, condition: live.condition(of: $0.site.key), live: live.sites[$0.site.key], bytes: $0.downloadedBytes &+ $0.uploadedBytes)
            }
        default: []
        }
        return rows.enumerated().sorted { a, b in
            a.element.weight != b.element.weight ? a.element.weight > b.element.weight : a.offset < b.offset
        }.map(\.element)
    }

    package static func title(_ answer: SubjectReport.Answer?) -> String {
        if case .exit(let use, _, _) = answer { return L("走它的网站 %@", use.sites) }
        return L("连了哪些网站")
    }
}

extension InsightSiteDetail {
    /// Slower through this outbound than it usually is, where that was noticed.
    package func isSlow(_ way: InsightSiteOutbound) -> Bool {
        guard let now = way.response.nowMs, let high = way.response.usualHighMs ?? way.response.usualMs else { return false }
        return (way.condition != .fine || way.current == true && usage.condition != .fine) && now > high
    }
}

extension SubjectReport.Answer {
    /// Whether there is a time to draw. Only an app's hours are kept, not a system process's.
    package var hasMiddle: Bool {
        if case .app(_, let hours) = self { return !hours.isEmpty }
        return true
    }

    /// A site as it goes now, which its connections know before the kernel's record does.
    package func going(by live: SubjectLive) -> Self {
        if case .site(let detail) = self { return .site(detail.going(by: live)) }
        return self
    }

    /// A site with what the last test of it measured.
    @MainActor package func tested(by test: DiagnoseModel) -> Self {
        if case .site(let detail) = self { return .site(detail.tested(test.way(to: detail.testTarget.isEmpty ? detail.usage.site.key : detail.testTarget))) }
        return self
    }
}
