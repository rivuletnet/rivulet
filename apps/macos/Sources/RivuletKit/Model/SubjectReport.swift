import Foundation
import Observation
import RivuletControl

/// The last 24 hours of what 连接 has chosen on its left: an app, a site or an outbound.
/// Read when it is chosen, once a minute after and as soon as something can send connections
/// another way, never for one that is not on screen.
@MainActor @Observable
package final class SubjectReport {
    package enum Answer: Equatable {
        case app(InsightOrigin, hours: [InsightAppPoint])
        case site(InsightSiteDetail)
        case exit(InsightOutboundUse, curve: InsightCurve?, sites: [InsightSiteUsage])

        /// What was asked about, as the kernel calls it: what led here may know a site only by
        /// its domain.
        package func named(_ point: LinkPoint) -> LinkPoint {
            if case .site(let detail) = self { LinkPoint(site: detail.usage.site) } else { point }
        }
    }

    package struct Question: Hashable, Sendable {
        package let key: LinkKey
        package let network: String?
        package init(key: LinkKey, network: String?) {
            self.key = key
            self.network = network
        }
    }

    /// The last choice made here, to go back from.
    package struct Change: Equatable {
        package let group, from, to: String
    }

    private var answered: Question?
    /// The latest answers: a page gone back to has its own at once.
    private var kept: [(question: Question, answer: Answer)] = []
    package private(set) var changes: [String: Change] = [:]
    /// The temporary changes in effect, those of `Reroute` among them.
    private var overlays: [Overlay] = []
    /// The question was asked and the kernel knows nothing of it.
    package private(set) var empty = false
    @ObservationIgnored private var at = Date.distantPast
    /// ``KernelStore/turns`` when the question was asked.
    @ObservationIgnored private var turns = 0
    @ObservationIgnored private var request = 0
    @ObservationIgnored private let store: KernelStore

    package init(store: KernelStore) {
        self.store = store
    }

    package func answer(_ question: Question) -> Answer? { kept.first { $0.question == question }?.answer }

    package func reset() {
        request += 1
        answered = nil
        kept = []
        empty = false
        changes = [:]
        at = .distantPast
    }

    package func refresh(now: Date = Date()) async {
        if let answered, now.timeIntervalSince(at) >= DiscoveryReport.every { await read(answered, now: now) }
    }

    package func read(_ question: Question, now: Date = Date()) async {
        if answered != question { empty = false }
        answered = question
        at = now
        turns = store.turns
        request += 1
        let request = request
        let answer: Answer?
        do { answer = try await load(question) } catch {
            // Nothing was said of it yet: the next refresh asks again.
            if request == self.request { at = .distantPast }
            return
        }
        guard request == self.request, !Task.isCancelled else { return }
        if let answer {
            kept.removeAll { $0.question == question }
            kept = [(question, answer)] + kept.prefix(7)
        }
        empty = self.answer(question) == nil
    }

    /// What the kernel answers, nil where it knows nothing of it. Throws without an answer.
    private func ask<P, R>(_ method: RPCMethod<P, R>, _ params: P) async throws -> R? {
        do { return try await store.connection.call(method, params) } catch let error as RpcError
            where error.code != ErrorCode.timeout && error.code != ErrorCode.disconnected { return nil }
    }

    private func load(_ question: Question) async throws -> Answer? {
        switch question.key {
        case .source(let kind, let key):
            async let origins = ask(Methods.insightOrigins, InsightOriginsQuery(
                kind: FlowOriginKind(rawValue: kind), limit: 200, networkId: question.network, sites: true))
            async let hours = kind == FlowOriginKind.app.rawValue
                ? ask(Methods.insightApps, InsightAppsQuery(app: key, network: question.network)) : nil
            let (all, series) = try await (origins, hours)
            return all?.origins.first { $0.key == key }.map { .app($0, hours: series?.series ?? []) }
        case .site(let site):
            return try await ask(Methods.insightSite, InsightSiteQuery(networkId: question.network, site: site)).map { .site($0) }
        case .exit(let tag):
            async let usage = ask(Methods.insightOutboundUsage, InsightOutboundUsageQuery(networkId: question.network, outbound: tag))
            async let through = ask(Methods.insightSites, InsightSitesQuery(limit: 30, networkId: question.network, outbound: tag))
            let (use, sites) = try await (usage, through)
            return use?.outbounds.first { $0.outbound == tag }.map { .exit($0, curve: use?.curve, sites: sites?.sites ?? []) }
        default: return nil
        }
    }

    // MARK: Changing the way

    /// What was changed here, and still is as it was changed to: the ways back.
    package var standing: [Change] {
        changes.values.filter { store.selected($0.group) == $0.to }.sorted { $0.group < $1.group }
    }

    /// The groups whose own choice now is `outbound`, and that someone can change.
    package func groups(using outbound: String) -> [String] {
        (store.runtime?.groups ?? [:]).keys.filter { store.isManual($0) && store.selected($0) == outbound }.sorted()
    }

    /// Connections may go another way now: what sends them there, and where that is.
    package func turned() async {
        // Not by the count the store has: it follows the generation a moment later.
        let read = store.status.isOpen ? (try? await store.connection.call(Methods.overlayList)) ?? [] : []
        guard !Task.isCancelled else { return }
        overlays = read
        if let answered, turns != store.turns { await self.read(answered) }
    }

    /// The temporary rule that sends the site, or its latest connection, another way.
    package func reroute(of site: SiteKey, live: SubjectLive) -> (id: UInt64, target: String)? {
        for overlay in overlays.reversed() {
            guard let rule = Reroute.rule(of: overlay) else { continue }
            if rule.target == site.key || rule.target == "*.\(site.key)" || live.latest?.rule == rule.name { return (overlay.id, rule.target) }
        }
        return nil
    }

    package func takeBack(_ overlay: UInt64) {
        overlays.removeAll { $0.id == overlay }
        store.removeOverlay(overlay)
    }

    package func switchGroup(_ group: String, from: String, to: String) {
        store.selectFromInsight(group, from: from, to: to)
        guard store.selected(group) == to else { return }
        changes[group] = changes[group] == Change(group: group, from: to, to: from) ? nil : Change(group: group, from: from, to: to)
    }

    /// The outbound to go through instead: known to be clearly quicker, or to work where this
    /// one fails, and one that carries UDP when the site needs it. Nil without enough to say so.
    /// Never what goes direct: a site that should is a rule's business.
    package func better(_ site: InsightSiteDetail, udp needsUDP: Bool) -> InsightSiteOutbound? {
        guard site.usage.condition != .fine, let current = site.outbounds.first(where: { $0.current == true }) else { return nil }
        let failing = site.usage.condition == .failing
        let ways = site.outbounds.filter {
            $0.current != true && !store.isDirect($0.outbound) && $0.condition == .fine && $0.response.enough && $0.response.nowMs != nil && !(needsUDP && $0.udp == false)
        }
        guard let best = ways.min(by: { ($0.response.nowMs ?? 0) < ($1.response.nowMs ?? 0) }), let time = best.response.nowMs else { return nil }
        if failing { return best }
        guard let now = current.response.nowMs, time < now * 0.8, now - time > 30 else { return nil }
        return best
    }

    /// The members of `group` that could stand in for a node: never what goes direct,
    /// which is quick and not what the group is for, nor a group that leads to the same node.
    private func others(than outbound: String, in group: String) -> [String] {
        store.members(group).filter {
            let node = store.node(of: $0)
            return node != outbound && !store.isDirect(node)
        }
    }

    /// The same for a node in trouble `since` then: another member of `group` that is doing
    /// well, by what was `measured` along with it, else by a test made since.
    package func better(than outbound: String, in group: String, conditions: [LinkKey: InsightCondition],
                        measured: [String: Double] = [:], since: UInt64 = 0) -> String? {
        guard let condition = conditions[.exit(outbound)], condition != .fine else { return nil }
        let members = others(than: outbound, in: group).filter { conditions[.exit(store.node(of: $0))] == nil }
        if let best = members.filter({ measured[$0] != nil }).min(by: { measured[$0] ?? 0 < measured[$1] ?? 0 }) { return best }
        func time(_ tag: String) -> UInt64? {
            guard let result = store.latency(tag), result.error == nil, result.testedAtMs >= since else { return nil }
            return result.unifiedMs ?? result.coldMs
        }
        guard let best = members.compactMap({ member in time(member).map { (member, $0) } }).min(by: { $0.1 < $1.1 }) else { return nil }
        if condition == .slow, let now = time(outbound), best.1 >= now { return nil }
        return best.0
    }

    /// What to test to find a better way than this node: it and what could stand in for it.
    package func candidates(besides outbound: String) -> [String] {
        [outbound] + Set(groups(using: outbound).flatMap { others(than: outbound, in: $0) }).sorted()
    }
}
