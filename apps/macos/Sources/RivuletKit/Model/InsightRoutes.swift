import Foundation
import RivuletControl

/// A page over 连接 or 发现 where one page shows at a time. The Mac's window has room for
/// them beside each other and never has any.
package enum InsightStep: Hashable {
    /// Every problem, by day.
    case problems
    case problem(UInt64)
    /// All the apps, or all the sites, by what they moved.
    case movers(LinkKey.Axis)
    /// How an app, a site or an outbound is doing.
    case subject(LinkPoint)
    /// Connections under conditions of their own, or those of a problem.
    case links(LinkInvestigation)
    /// The connection a list has open.
    case link(LinkInvestigation)

    /// Whether it tells of the connections there are.
    var live: Bool {
        switch self {
        case .subject, .links, .link: true
        case .problems, .problem, .movers: false
        }
    }
}

extension LinkInvestigation: Hashable {
    nonisolated package static func == (a: LinkInvestigation, b: LinkInvestigation) -> Bool { a === b }
    nonisolated package func hash(into hasher: inout Hasher) { hasher.combine(ObjectIdentifier(self)) }
}

/// The ways through the two pages. A name leads to the same place wherever it is clicked:
/// on the Mac 连接 with it chosen on the left, on a phone a page of its own.
extension WindowModel {
    /// Back to the page's whole list when it already shows.
    package func visit(_ mode: InsightMode) {
        guard insightMode == mode else { return insightMode = mode }
        cameFromDiscovery = false
        if mode == .links {
            links.leaveEvidence()
            links.follow([])
        } else {
            discovery.select(nil)
            discovery.search = ""
        }
    }

    package func choose(_ points: [LinkPoint]) {
        let points = points.map(named)
        if stacked { return points.last.map { push(.subject($0), over: .links) } ?? () }
        let discovering = insightShows && insightMode == .discoveries
        links.leaveEvidence()
        links.paused = nil
        insightMode = .links
        links.follow(points)
        links.axis = points.last.flatMap { point in LinkInvestigation.IndexAxis.allCases.first { $0.axis == point.id.axis } } ?? links.axis
        page = .insight
        if discovering {
            cameFromDiscovery = true
            // A step back leads there, not to an earlier list.
            links.forgetSteps()
            // What was seen there can be of another network than this one.
            if discovery.network != store.info?.network?.id { flowGroups?.scope = .all }
        }
    }

    /// A site by its name where a report has told it; what leads here may know only the domain.
    private func named(_ point: LinkPoint) -> LinkPoint {
        guard case .site(let key) = point.id, point.title == key else { return point }
        let told = discovery.sites.map(\.site) + discovery.problems.flatMap { [$0.site].compactMap { $0 } + ($0.sites ?? []).map(\.site) }
            + (services?.rows ?? []).compactMap { row in row.domain.map { SiteKey(key: $0, name: row.siteName) } }
        return told.first { $0.key == key && $0.name != nil }.map { LinkPoint(site: $0) } ?? point
    }

    /// What something elsewhere in the app names.
    func show(_ subject: InsightPage.Subject) {
        switch subject.kind {
        case .node: choose([LinkPoint(.exit(subject.name), store.outboundName(subject.name))])
        case .service where ServiceLabel.isDomain(subject.name): choose([LinkPoint(site: SiteKey(key: subject.name))])
        case .service: choose([LinkPoint(subject)])
        case .network: showDiscoveries(network: subject.name)
        }
    }

    /// 发现 from the top, of one network or of all, with `steps` open over it.
    package func showDiscoveries(network: String? = nil, opening steps: [InsightStep] = []) {
        insightMode = .discoveries
        trail = steps
        discovery.select(nil)
        discovery.search = ""
        discovery.network = network
        page = .insight
    }

    package func returnToDiscovery() {
        insightMode = .discoveries
    }

    package var canGoBack: Bool { links.canReturn || cameFromDiscovery }

    /// Undoes the last narrowing, then leads back to where 连接 was reached from.
    package func goBack() {
        if links.canReturn { links.returnToList() } else if cameFromDiscovery { returnToDiscovery() }
    }

    /// The connections of a problem, one by one, as far as they are kept.
    package func showConnections(of problem: InsightProblem) async {
        let words = store.words(problem)
        do {
            let frame = try await discovery.connections(of: problem)
            guard insightMode == .discoveries || stacked, discovery.selection == problem.id else { return }
            let title = words.title + " " + words.full(Date())
            if stacked {
                let state = LinkInvestigation()
                state.showEvidence(title, frame: frame)
                return trail.append(.links(state))
            }
            insightMode = .links
            links.showEvidence(title, frame: frame)
            cameFromDiscovery = true
        } catch {
            store.actionError = L("读取连接失败：%@", KernelStore.message(error))
        }
    }

    /// Tests whether a destination works now, step by step.
    package func examine(_ target: String) {
        diagnose.target = target
        examining = true
        if diagnose.canRun { diagnose.run() }
    }

    package func show(_ problem: InsightProblem) {
        if stacked { return push(.problem(problem.id), over: .discoveries) }
        insightMode = .discoveries
        discovery.search = ""
        discovery.select(problem.id)
        page = .insight
    }

    // MARK: One page at a time

    /// The problem as the open page shows it.
    package func problem(_ id: UInt64) -> InsightProblem? {
        discovery.detail?.problem.id == id ? discovery.detail?.problem : discovery.problems.first { $0.id == id }
    }

    /// Whether the kernel no longer has the problem a page is open for: one that turned out to
    /// be part of another, or fell out of the record.
    package func lost(_ id: UInt64) -> Bool { discovery.loaded && problem(id) == nil }

    /// Leaves such a page, as the Mac goes back to the day.
    package func leaveLost(_ id: UInt64) {
        if lost(id), trail.last == .problem(id) { trail.removeLast() }
    }

    /// Opens a page over what shows, or over `mode` from elsewhere in the app. One that is
    /// open already is gone back to.
    private func push(_ step: InsightStep, over mode: InsightMode) {
        if page != .insight {
            trail = []
            insightMode = mode
        }
        if let i = trail.firstIndex(of: step) { trail.removeSubrange((i + 1)...) } else { trail.append(step) }
        page = .insight
    }

    /// The connections of what a page is about, apart from the list and its conditions.
    package func showConnections(through point: LinkPoint, failed: Bool = false) {
        let state = LinkInvestigation()
        state.follow([point])
        if failed { state.status = .failed }
        state.period = links.period
        state.forgetSteps()
        trail.append(.links(state))
    }

    package func inspect(_ trace: LinkTrace, in state: LinkInvestigation) {
        state.inspect(trace, at: state.paused?.end ?? InsightInterval.ms(Date()) + 1)
        trail.append(.link(state))
    }

    /// From a connection's details to the ones that share a part of it.
    package func narrow(_ state: LinkInvestigation, to point: LinkPoint) {
        state.narrow(to: point)
        if trail.last == .link(state) { trail.removeLast() }
    }

    /// What a notice or a notification tells of: the problem as 发现 has it, else what is known
    /// of the object. Returns the web page to open, as `perform` does.
    @discardableResult
    public func openNotice(_ target: Attention.Action) -> URL? {
        guard stacked, case .open(let link) = target, InsightProblem.has(link) else { return perform(target) }
        showDiscoveries()
        noticeRead?.cancel()
        noticeRead = Task { [weak self] in
            let problem = await self?.discovery.latest(about: link)
            // Whoever has gone elsewhere in the meantime stays there.
            guard let self, !Task.isCancelled, page == .insight, insightMode == .discoveries, trail.isEmpty else { return }
            if let problem { show(problem) } else { perform(target) }
        }
        return nil
    }
}

extension InsightProblem {
    /// Whether a problem can be about it.
    static func has(_ link: LogEvent.Link) -> Bool {
        switch link {
        case .outbound, .service, .network: true
        case .ruleSet, .peer: false
        }
    }

    /// Whether it happened to it, or took in what did.
    func isAbout(_ link: LogEvent.Link) -> Bool {
        func matches(_ object: ConclusionObject) -> Bool {
            switch link {
            case .outbound(let tag): (object.kind == .node || object.kind == .group) && object.name == tag
            case .service(let name): object.kind == .site && object.name == name
            case .network(let id): object.kind == .network && object.name == id
            case .ruleSet, .peer: false
            }
        }
        return matches(object) || (parts ?? []).contains { matches($0.object) }
    }
}
