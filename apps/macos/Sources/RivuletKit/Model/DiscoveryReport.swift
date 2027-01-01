import Foundation
import Observation
import RivuletControl

/// What 发现 shows: the traffic over time, the problems in it and what moved the most. The
/// problems are read while the insight window shows, the rest only while 发现 does.
@MainActor @Observable
package final class DiscoveryReport {
    package enum Span: CaseIterable, Hashable, Sendable {
        case day, days

        package var title: String { self == .day ? L("24 小时") : L("10 天") }
        package var length: UInt64 { (self == .day ? 1 : 10) * Self.dayMs }
        /// Bars asked for: quarter hours or three hours at a time, and twice that where the
        /// chart is narrow.
        func bars(narrow: Bool) -> UInt32 { (self == .day ? 96 : 80) / (narrow ? 2 : 1) }
        static let dayMs: UInt64 = 86_400_000
    }

    /// What the answers are for. The end is set only for a problem further back than the span.
    package struct Question: Hashable, Sendable {
        package let network: String?
        package let span: Span
        package let until: UInt64?
        package var narrow = false
    }

    package var span = Span.day { didSet { if span != oldValue { until = nil } } }
    /// Every network when nil.
    package var network: String? {
        didSet { if network != oldValue { select(nil); problems = []; loaded = false; problemsAt = nil } }
    }
    package var search = ""
    private var until: UInt64?
    package var question: Question { Question(network: network, span: span, until: until, narrow: narrow) }
    /// The chart is a phone's.
    package var narrow = false

    package private(set) var overview: InsightOverview?
    package private(set) var apps: [InsightOrigin] = []
    package private(set) var sites: [InsightSiteUsage] = []
    /// The running ones first, then the latest.
    package private(set) var problems: [InsightProblem] = []
    package private(set) var loaded = false
    package private(set) var unavailable: String?
    package private(set) var selection: UInt64?
    package private(set) var detail: InsightProblemDetail?
    /// How many connections of the chosen problem are still kept one by one.
    package private(set) var kept: UInt64 = 0

    @ObservationIgnored private let store: KernelStore
    @ObservationIgnored private var answered: (question: Question, at: Date)?
    @ObservationIgnored private var problemsAt: Date?
    @ObservationIgnored private var problemRequest = 0
    @ObservationIgnored private var detailRequest = 0
    /// What the span was before a problem moved it.
    @ObservationIgnored private var restingSpan: Span?

    /// How long an answer stands: a day's bars move slowly, a problem can start any moment.
    static let every: TimeInterval = 60, problemsEvery: TimeInterval = 15

    package init(store: KernelStore) {
        self.store = store
    }

    /// Those the user is told of. One too brief or too uncertain for that is told
    /// of on the page of its site, and leads here from there.
    package var listed: [InsightProblem] { problems.filter { $0.level != .recordOnly || $0.id == selection } }
    /// Those going on that the user can feel.
    package var pressing: Int { problems.count { $0.endedMs == nil && $0.level != .recordOnly && $0.tone != .note } }
    package func running(_ id: UInt64?) -> InsightProblem? { problems.first { $0.id == id && $0.endedMs == nil } }
    /// What a node is going through.
    package func trouble(of node: String) -> InsightProblem? {
        problems.first { $0.endedMs == nil && $0.object.kind == .node && $0.object.name == node }
    }
    /// The nodes that do well while this one does not, and what each takes.
    package func measured(besides node: String) -> [String: Double] {
        var out: [String: Double] = [:]
        for problem in problems where problem.endedMs == nil && problem.object.kind == .node && problem.object.name == node {
            for way in problem.measures ?? [] where way.leg == .node && way.slow != true {
                if let name = way.outbound, let ms = way.time.nowMs { out[name] = min(ms, out[name] ?? ms) }
            }
        }
        return out
    }

    package var selected: InsightProblem? {
        guard let selection else { return nil }
        return detail?.problem.id == selection ? detail?.problem : problems.first { $0.id == selection }
    }

    /// What the listed problems do to connections and what they are of.
    package var troubles: Troubles { Troubles(problems.filter { $0.level != .recordOnly }) }
    /// How a site or a node is doing, by what is only recorded too: to choose another node.
    package var conditions: [LinkKey: InsightCondition] { Troubles(problems).conditions }

    // MARK: Choosing

    /// The chart moves to where the problem is, unless it is out of sight.
    package func select(_ id: UInt64?, movingChart: Bool = true, now: Date = Date()) {
        guard id != selection else { return }
        selection = id
        detail = nil
        kept = 0
        detailRequest += 1
        guard let id, let problem = problems.first(where: { $0.id == id }) else {
            if let restingSpan { span = restingSpan }
            restingSpan = nil
            until = nil
            return
        }
        defer { Task { await loadDetail() } }
        guard movingChart else { return }
        let end = InsightInterval.ms(now)
        let resting = restingSpan ?? span
        // A problem that began before the bars do needs the longer view, and one before
        // that a view that ends some days after it.
        if problem.startedMs + span.length < end || until != nil {
            span = problem.startedMs + Span.day.length < end ? .days : .day
            until = nil
            if problem.startedMs + Span.days.length < end {
                until = min(end, problem.lastMs + 4 * Span.dayMs)
            }
        }
        restingSpan = resting
    }

    /// The user's own choice stays when the problem goes.
    package func choose(_ span: Span) {
        restingSpan = nil
        self.span = span
    }

    package func reset() {
        problemRequest += 1
        select(nil)
        overview = nil
        apps = []
        sites = []
        problems = []
        loaded = false
        unavailable = nil
        answered = nil
        problemsAt = nil
        search = ""
    }

    // MARK: Reading

    /// Reads what is due. `showing` is whether 发现 itself is on screen.
    package func refresh(showing: Bool, now: Date = Date()) async {
        async let problems: Void = loadProblems(now: now)
        async let page: Void = load(showing: showing, now: now)
        _ = await (problems, page)
    }

    private func load(showing: Bool, now: Date) async {
        let question = question
        guard showing, store.status.isOpen else { return }
        if let answered, answered.question == question, now.timeIntervalSince(answered.at) < Self.every { return }
        answered = (question, now)
        let connection = store.connection
        let end = question.until ?? InsightInterval.ms(now)
        let since = end - question.span.length
        async let o = connection.call(Methods.insightOverview, InsightOverviewQuery(
            bars: question.span.bars(narrow: question.narrow), networkId: question.network, sinceMs: since, untilMs: question.until))
        async let a = try? connection.call(Methods.insightOrigins, InsightOriginsQuery(
            limit: 100, networkId: question.network, sinceMs: since, untilMs: question.until))
        async let s = try? connection.call(Methods.insightSites, InsightSitesQuery(
            limit: 100, networkId: question.network, sinceMs: since, untilMs: question.until))
        do {
            let (overview, apps, sites) = try await (o, a, s)
            guard question == self.question else { return }
            self.overview = overview
            self.apps = apps?.origins ?? []
            self.sites = sites?.sites ?? []
            unavailable = nil
            icons((sites?.sites ?? []).map(\.site))
        } catch {
            guard question == self.question, !Task.isCancelled else {
                if question == self.question { answered = nil }
                return
            }
            unavailable = KernelStore.message(error)
            answered = nil
        }
    }

    private func loadProblems(now: Date) async {
        guard store.status.isOpen else { return }
        if let problemsAt, now.timeIntervalSince(problemsAt) < Self.problemsEvery { return }
        problemsAt = now
        problemRequest += 1
        let request = problemRequest, network = network
        let answer = try? await store.connection.call(Methods.insightProblems, InsightProblemsQuery(networkId: network))
        guard request == problemRequest, network == self.network else { return }
        guard let answer else {
            problemsAt = nil
            return
        }
        problems = answer.problems
        loaded = true
        icons(answer.problems.flatMap { ($0.sites ?? []).map(\.site) + [$0.site].compactMap { $0 } })
        if let selection {
            if !problems.contains(where: { $0.id == selection }) { select(nil) } else { await loadDetail() }
        }
    }

    private func loadDetail() async {
        guard let id = selection else { return }
        detailRequest += 1
        let request = detailRequest
        let answer = try? await store.connection.call(Methods.insightProblem, InsightProblemQuery(id: id))
        guard request == detailRequest, id == selection, let answer else { return }
        detail = answer
        // The kernel's own count is of every way out at the time.
        let list = answer.flows == nil ? nil : try? await store.connection.call(Methods.flowsList, Self.page(of: answer.problem, limit: 1))
        guard request == detailRequest, id == selection else { return }
        kept = list?.total ?? 0
    }

    private func icons(_ sites: [SiteKey]) {
        let connection = store.connection
        Task {
            await SiteIcons.shared.offer(sites.map { InsightSite(hosts: [], iconDomain: $0.key, kind: .domain, name: $0.key) }) {
                try await connection.call(Methods.insightIcon, InsightIconQuery(service: $0))
            }
        }
    }

    /// The problem that something the kernel told of is about: the one that runs, or the
    /// latest that ran within a day. Waits for a kernel that is only being connected to.
    func latest(about link: LogEvent.Link, now: Date = Date()) async -> InsightProblem? {
        for _ in 0..<50 where !store.status.isOpen { try? await Task.sleep(for: .milliseconds(200)) }
        problemsAt = nil
        await loadProblems(now: Date())
        let since = InsightInterval.ms(now) - Span.day.length
        return problems.filter { $0.isAbout(link) && ($0.endedMs == nil || $0.lastMs >= since) }
            .max { ($0.endedMs == nil ? 1 : 0, $0.startedMs) < ($1.endedMs == nil ? 1 : 0, $1.startedMs) }
    }

    // MARK: Its connections

    /// The connections of the chosen problem that are still kept one by one.
    package func connections(of problem: InsightProblem, now: Date = Date()) async throws -> ConnectionTimeline.Frame {
        let list = try await store.connection.flows(Self.page(of: problem, limit: UInt32(ConnectionList.keepFinished), now: now))
        return ConnectionTimeline.Frame(end: problem.endedMs ?? InsightInterval.ms(now), network: nil, rows: list.flows.map { FlowRow(flow: $0) },
                                        incomplete: list.total > UInt64(list.flows.count))
    }

    private static func page(of problem: InsightProblem, limit: UInt32, now: Date = Date()) -> FlowPage {
        var filter = FlowFilter(networkId: problem.networkId)
        switch problem.object.kind {
        case .node: filter.outbound = problem.object.name
        case .site: filter.service = problem.site?.key ?? problem.object.name
        default: break
        }
        return FlowPage(filter: filter, limit: limit, scope: .closed, sinceMs: problem.startedMs,
                        untilMs: (problem.endedMs ?? InsightInterval.ms(now)) + 1)
    }

    /// Who an app of a problem is. The kernel calls each of them an app there, the system's
    /// processes too, while everywhere else those are what they are.
    package func origin(_ app: InsightAppBytes) -> FlowOrigin {
        let known = apps.first { $0.key == app.key && ($0.kind == .app || $0.kind == .system) }
        return FlowOrigin(key: app.key, kind: known?.kind ?? app.kind, name: known?.name ?? app.name)
    }
}

// MARK: What moved the most

extension DiscoveryReport {
    package struct Mover: Identifiable, Equatable {
        package let point: LinkPoint
        package let down, up: UInt64
        /// What is wrong with it, as a problem listed beside it says. No app has one: what
        /// cannot be reached is a site or an outbound it uses.
        package var note: InsightCondition?
        package var said: String { note?.said(of: point.id.axis) ?? "" }
        package var total: UInt64 { down &+ up }
        package var id: LinkKey { point.id }
    }

    /// The apps or the sites by what they moved, those the search names.
    package func movers(_ axis: LinkKey.Axis, appName: @MainActor (String) -> String?) -> [Mover] {
        let query = search.trimmingCharacters(in: .whitespaces)
        let all = axis == .source ? movingApps(appName) : movingSites
        return query.isEmpty ? all : all.filter { $0.point.title.localizedCaseInsensitiveContains(query) }
    }

    /// By the scale both kinds are drawn to, whatever the search leaves of them.
    package var mostMoved: UInt64 {
        max(apps.map { $0.downloadedBytes &+ $0.uploadedBytes }.max() ?? 0, sites.map { $0.downloadedBytes &+ $0.uploadedBytes }.max() ?? 0)
    }

    private func movingApps(_ appName: @MainActor (String) -> String?) -> [Mover] {
        apps.map { app in
            let name = InsightConnections.name(FlowOrigin(key: app.key, kind: app.kind, name: app.name), appName: appName)
            return Mover(point: LinkPoint(.source(app.kind.rawValue, app.key), name), down: app.downloadedBytes, up: app.uploadedBytes)
        }
    }

    private var movingSites: [Mover] {
        let troubles = troubles
        return sites.sorted { $0.downloadedBytes &+ $0.uploadedBytes > $1.downloadedBytes &+ $1.uploadedBytes }.map { site in
            let point = LinkPoint(site: site.site)
            return Mover(point: point, down: site.downloadedBytes, up: site.uploadedBytes, note: troubles[point.id]?.condition)
        }
    }

    /// Whether the kernel can tell which app a connection is of. A phone's cannot.
    package var namesApps: Bool { apps.contains { $0.kind == .app } }

    /// Those that ran in a bar's time.
    package func problems(during bar: InsightBar) -> [InsightProblem] {
        listed.filter { $0.startedMs < bar.startMs + bar.durationMs && $0.lastMs >= bar.startMs }
    }
}

extension InsightProblem {
    /// The measures to show: the slow ones are never the ones left out.
    package var shownMeasures: [InsightProblemMeasure] {
        let all = measures ?? []
        return all.count > 4 ? Array((all.filter { $0.slow == true } + all.filter { $0.slow != true }).prefix(4)) : all
    }

    package var sitesTitle: String {
        let hit = Set((sites ?? []).map(\.condition)).subtracting([.fine])
        if hit.isEmpty { return L("当时在用的网站") }
        return hit == [.slow] ? L("变慢的网站") : hit == [.failing] ? L("打不开的网站") : L("受影响的网站")
    }

    /// The problem's object where 连接 can choose it.
    package var point: LinkPoint? {
        switch object.kind {
        case .node: LinkPoint(.exit(object.name), object.name)
        case .site: LinkPoint(site: site ?? SiteKey(key: object.name))
        default: nil
        }
    }

    /// Whether a connection was open while it ran, through or to what it happened to.
    package func covers(_ trace: LinkTrace) -> Bool {
        guard trace.row.startedMs <= endedMs ?? .max, trace.row.endedMs ?? .max >= startedMs,
              networkId == nil || trace.row.networkId == nil || networkId == trace.row.networkId else { return false }
        if let point { return trace.contains(point.id) }
        return object.kind == .network
    }
}
