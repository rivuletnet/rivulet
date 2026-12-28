import Foundation
import RivuletControl
import Testing

@testable import RivuletKit

/// The phone's way through 洞察: one stack over 连接 or 发现, where each page keeps its own
/// conditions and going back finds the one underneath as it was.
@Suite(.serialized) @MainActor struct InsightTrailTests {
    private func open(
        _ mode: InsightMode, on network: NetworkIdentity? = nil, stacked: Bool = true, showing scenario: ReportScenario = .slow,
        connection: DelayedReply? = nil,
        _ body: (WindowModel, SampleKernel) async throws -> Void
    ) async throws {
        let kernel = connection?.kernel ?? SampleKernel()
        kernel.showReport(scenario)
        if let network, var info = kernel.response(Methods.daemonInfo.name, as: DaemonInfo.self) {
            info.network = network
            kernel.respond(Methods.daemonInfo.name, with: info)
        }
        let store = KernelStore(connection: connection ?? kernel)
        store.start()
        try #require(await until { store.info?.network != nil && store.runtime != nil })
        let window = WindowModel(store: store)
        let previous = window.insightMode
        window.stacked = stacked
        window.insightMode = mode
        window.page = .insight
        window.attach()
        defer { window.insightMode = previous; window.detach() }
        if mode == .links {
            // The board publishes the rows on a later turn than the connection snapshot.
            try #require(await until { window.board?.loaded == true && window.flowGroups?.flows.rows.isEmpty == false })
        } else { try #require(await until { window.discovery.overview != nil && window.discovery.loaded }) }
        try await body(window, kernel)
    }

    private let node = LinkPoint(.exit("tokyo-naive"), "tokyo-naive"), site = LinkPoint(.site("github.com"), "GitHub")

    @Test func aNameOpensItsPageAndLeavesTheListAlone() async throws {
        try await open(.links) { window, _ in
            window.links.search = "github"
            window.choose([node])
            #expect(window.trail == [.subject(node)] && window.insightMode == .links)
            #expect(window.links.filters.isEmpty && window.links.search == "github")
            window.choose([site])
            #expect(window.trail == [.subject(node), .subject(site)])
            // The same one again is gone back to, not stacked up.
            window.choose([node])
            #expect(window.trail == [.subject(node)])
        }
    }

    @Test func theConnectionsOfASubjectHaveConditionsOfTheirOwn() async throws {
        try await open(.links) { window, _ in
            window.links.selectStatus(.active)
            window.choose([site])
            window.showConnections(through: site, failed: true)
            guard case .links(let state)? = window.trail.last else { Issue.record("no list"); return }
            #expect(state.filters.map(\.id) == [site.id] && state.status == .failed && !state.canReturn)
            #expect(window.links.status == .active && window.links.filters.isEmpty)
            let model = try #require(window.flowGroups)
            let trace = try #require(LinkListing(model, state).pool.visible.first)
            window.inspect(trace, in: state)
            #expect(window.trail.last == .link(state) && state.inspected?.id == trace.id)
            // What the connection shares with others narrows the list it is from.
            window.narrow(state, to: trace.host)
            #expect(window.trail == [.subject(site), .links(state)] && state.filters.map(\.id) == [trace.host.id])
        }
    }

    @Test func aProblemLeadsToItsConnectionsAsTheyWere() async throws {
        try await open(.discoveries) { window, _ in
            let problem = try #require(window.discovery.problems.first { $0.endedMs == nil })
            window.show(problem)
            window.discovery.select(problem.id)
            #expect(window.trail == [.problem(problem.id)])
            await window.showConnections(of: problem)
            guard case .links(let state)? = window.trail.last else { Issue.record("no list"); return }
            #expect(state.paused?.rows.isEmpty == false && state.evidenceTitle?.contains("tokyo-naive") == true)
            #expect(window.links.paused == nil && window.insightMode == .discoveries)
        }
    }

    /// The kernel can find that a problem was part of another, and have it no more.
    @Test func aProblemThatIsNoMoreClosesItsPage() async throws {
        try await open(.discoveries) { window, _ in
            let problem = try #require(window.discovery.problems.first)
            window.show(problem)
            window.leaveLost(problem.id)
            #expect(window.trail == [.problem(problem.id)])
            window.trail = [.problems, .problem(987_654)]
            #expect(window.lost(987_654))
            window.leaveLost(987_654)
            #expect(window.trail == [.problems])
        }
    }

    /// A tab is found again as it was left.
    @Test func leavingThePageKeepsIt() async throws {
        try await open(.links) { window, _ in
            window.flowGroups?.scope = .all
            window.links.follow([node])
            window.choose([site])
            window.page = .logs
            window.page = .insight
            #expect(window.trail == [.subject(site)] && window.links.filters.map(\.id) == [node.id])
            #expect(await until { window.flowGroups?.scope == .all })
        }
    }

    /// It shows what it had at once, and then what there is now: never none in between.
    @Test func aListComesBackWithItsRows() async throws {
        let connection = DelayedReply()
        try await open(.links, connection: connection) { window, kernel in
            let board = try #require(window.board)
            try #require(await until { board.loaded && !board.listing.pool.visible.isEmpty })
            let rows = board.listing.pool.visible.map(\.id), totals = board.totals
            window.page = .rules
            #expect(window.board == nil && window.keptBoard === board)
            #expect(await until { board.rereading })
            await connection.holdNext(Methods.flowsList.name)
            var list = try #require(kernel.response(Methods.flowsList.name, as: FlowList.self))
            let gone = list.flows.removeFirst()
            kernel.respond(Methods.flowsList.name, with: list)
            window.page = .insight
            #expect(window.board === board)
            await connection.waitForRead()
            #expect(board.rereading && board.listing.pool.visible.map(\.id) == rows && board.totals == totals)
            await connection.release()
            #expect(await until { !board.rereading })
            #expect(!board.listing.pool.visible.contains { $0.row.id == gone.id && $0.status == .active } && !board.listing.pool.visible.isEmpty)
            // Of a kernel that is gone nothing stays.
            window.page = .rules
            window.disconnected()
            #expect(await until { board.listing.pool.visible.isEmpty && !board.loaded })
        }
    }

    /// Before the first answer nothing is said to be none.
    @Test func aListIsNotEmptyBeforeItIsRead() async throws {
        let kernel = SampleKernel()
        kernel.answersAfter = .milliseconds(100)
        let store = KernelStore(connection: kernel), window = WindowModel(store: store)
        store.start()
        window.stacked = true
        let previous = window.insightMode
        window.insightMode = .links
        window.page = .insight
        window.attach()
        defer { window.insightMode = previous; window.detach() }
        let board = try #require(window.board)
        #expect(!board.loaded && board.count == 0)
        #expect(await until { board.loaded || board.count > 0 })
        #expect(board.loaded && board.count > 0)
    }

    /// A page gone back from keeps what it shows until it is out of sight.
    @Test func aPageSlidesAwayWithWhatItHad() async throws {
        try await open(.links) { window, _ in
            window.showConnections(through: node)
            guard case .links(let state)? = window.trail.last else { Issue.record("no list"); return }
            let trace = try #require(window.board(of: state)?.listing.pool.visible.first)
            window.inspect(trace, in: state)
            window.trail = []
            #expect(state.primary?.id == trace.id && window.board(of: state) != nil && window.board?.seen == true)
            window.disappeared(.link(state))
            #expect(state.primary == nil && window.board(of: state) != nil)
            window.disappeared(.links(state))
            #expect(window.board(of: state) == nil)
            // Covered by another page or on a hidden tab it is still open.
            window.inspect(trace, in: window.links)
            window.disappeared(.link(window.links))
            #expect(window.links.primary?.id == trace.id)
            window.trail = []
            window.page = .rules
            #expect(window.links.primary == nil)
        }
        try await open(.discoveries) { window, _ in
            let problem = try #require(window.discovery.problems.first)
            window.show(problem)
            #expect(await until { window.discovery.detail?.problem.id == problem.id })
            window.trail = []
            #expect(window.discovery.detail?.problem.id == problem.id)
            window.disappeared(.problem(problem.id))
            #expect(window.discovery.selection == nil)
        }
    }

    /// The Mac's window starts over, and has no pages over its page.
    @Test func leavingTheMacsPageStartsOver() async throws {
        try await open(.links, stacked: false) { window, _ in
            window.choose([node])
            #expect(window.trail.isEmpty && window.links.filters.map(\.id) == [node.id])
            window.flowGroups?.scope = .all
            window.page = .logs
            window.page = .insight
            #expect(window.flowGroups?.scope == .current && window.links.filters.isEmpty)
        }
    }

    // MARK: Notices

    /// A notice leads to the problem it tells of, with the day's page under it.
    @Test func aNoticeOpensItsProblem() async throws {
        try await open(.links) { window, _ in
            window.page = .overview
            #expect(window.openNotice(.open(.outbound("tokyo-naive"))) == nil)
            #expect(window.page == .insight && window.insightMode == .discoveries)
            try #require(await until { !window.trail.isEmpty })
            let problem = try #require(window.discovery.problems.first { $0.endedMs == nil })
            #expect(window.trail == [.problem(problem.id)] && problem.object.name == "tokyo-naive")
        }
    }

    /// What no problem tells of leads to what is known of the thing itself.
    @Test func aNoticeWithoutAProblemOpensItsSubject() async throws {
        try await open(.discoveries) { window, _ in
            window.openNotice(.open(.outbound("us-naive")))
            #expect(await until { window.trail == [.subject(LinkPoint(.exit("us-naive"), "us-naive"))] })
        }
    }

    /// Whoever has gone elsewhere before it was found stays there.
    @Test func aNoticeFoundLateTakesNobodyAway() async throws {
        try await open(.links) { window, _ in
            window.openNotice(.open(.outbound("tokyo-naive")))
            window.page = .logs
            try await Task.sleep(for: .milliseconds(300))
            #expect(window.page == .logs && window.trail.isEmpty)
        }
    }

    // MARK: 发现

    /// A phone's chart has half the bars a window has room for.
    @Test func aNarrowChartAsksForFewerBars() async throws {
        try await open(.discoveries) { window, kernel in
            func bars() throws -> UInt32? {
                let sent = try #require(kernel.sent.last { $0.method == Methods.insightOverview.name })
                return try JSONDecoder().decode(InsightOverviewQuery.self, from: Data(sent.params.utf8)).bars
            }
            let asked96 = try bars()
            #expect(asked96 == 96)
            window.discovery.narrow = true
            await window.discovery.refresh(showing: true)
            let asked48 = try bars()
            #expect(asked48 == 48)
            window.discovery.choose(.days)
            await window.discovery.refresh(showing: true)
            let asked40 = try bars()
            #expect(asked40 == 40)
        }
    }

    @Test func aBarTellsWhatRanInItsTime() async throws {
        try await open(.discoveries) { window, _ in
            let report = window.discovery
            let running = try #require(report.problems.first { $0.endedMs == nil })
            let bars = try #require(report.overview?.bars)
            let ran = bars.map { bar in report.problems(during: bar).map(\.id).contains(running.id) }
            let expected = bars.map { running.startedMs < $0.startMs + $0.durationMs && running.lastMs >= $0.startMs }
            #expect(ran == expected && ran.last == true && ran.first == false)
        }
    }

    @Test func whatMovedTheMostComesFirstUnderTheNameTheKernelGives() async throws {
        try await open(.discoveries) { window, _ in
            let sites = window.discovery.movers(.site) { _ in nil }
            #expect(sites.map(\.total) == sites.map(\.total).sorted(by: >) && sites[0].total <= window.discovery.mostMoved)
            #expect(sites.first?.point.title == "YouTube" && sites.contains { $0.point.title == "bilibili.com" })
            // What is marked here is what a listed problem tells of.
            let told = Set(window.discovery.listed.filter { $0.endedMs == nil }.flatMap { ($0.sites ?? []).map(\.site.key) + [$0.site?.key].compactMap { $0 } })
            let marked = sites.filter { $0.note != nil }.map(\.id)
            #expect(!marked.isEmpty && marked.allSatisfy { key in told.contains { key == .site($0) } })
            #expect(window.discovery.movers(.source) { _ in nil }.allSatisfy { $0.note == nil })
            window.discovery.search = "BILI"
            #expect(window.discovery.movers(.site) { _ in nil }.map(\.point.title) == ["bilibili.com"])
        }
    }

    /// The mark beside a name, a red connection and the red count say what 发现 lists.
    @Test(arguments: ReportScenario.allCases.filter { $0 != .empty }) func nothingIsRedThatDiscoveryDoesNotList(_ scenario: ReportScenario) async throws {
        try await open(.links, showing: scenario) { window, _ in
            _ = await window.discovery.latest(about: .outbound("tokyo-naive"))
            let model = try #require(window.flowGroups)
            for axis in [LinkInvestigation.IndexAxis.source, .site, .exit] {
                let state = LinkInvestigation()
                (state.axis, state.status) = (axis, .failed)
                let pool = LinkListing(model, state).pool
                let red = pool.visible.filter { $0.trouble != nil }
                #expect(pool.troubled == !red.isEmpty && red.isEmpty == (window.discovery.pressing == 0))
                for group in pool.groups { #expect((group.trouble != nil) == red.contains { $0.contains(group.id) }, "\(group.id)") }
                if scenario == .slow {
                    // Discord goes through the slow node; what fails of bilibili is nobody's trouble.
                    #expect(red.contains { $0.site.title == "Discord" } && !red.contains { $0.site.title == "bilibili.com" })
                    #expect(pool.visible.contains { $0.site.title == "bilibili.com" })
                }
            }
        }
    }

    // MARK: A subject

    @Test func aSubjectSaysHowItIsAndWhatLeadsOn() async throws {
        try await open(.links) { window, _ in
            _ = await window.discovery.latest(about: .outbound("tokyo-naive"))
            let running = try #require(window.discovery.problems.first { $0.endedMs == nil })
            let model = try #require(window.flowGroups)
            let quiet = SubjectLive([], of: node.id, in: 0..<1) { _ in false }
            @MainActor func answer(_ point: LinkPoint) async throws -> SubjectReport.Answer {
                let question = SubjectReport.Question(key: point.id, network: nil)
                await window.subjects.read(question)
                let found = window.subjects.answer(question)
                return try #require(found)
            }
            let slow = try await answer(node)
            let status = try #require(window.status(slow, live: quiet))
            #expect(status.problem?.id == running.id && status.tone == running.tone && status.leads)
            let facts = window.facts(slow, live: quiet, model: model)
            #expect(facts.contains { $0.name == "延迟" && $0.value == .latency(310, usual: 74) })
            // The sites with something wrong stand first.
            let sites = SubjectSite.of(slow, live: SubjectLive([], of: node.id, in: 0..<1, troubles: window.discovery.troubles) { _ in false })
            let conditions = sites.map { $0.condition != .fine }
            #expect(conditions == conditions.sorted { $0 && !$1 } && conditions.first == true)
            let fine = try #require(window.status(try await answer(LinkPoint(.exit("hk-naive"), "hk-naive")), live: quiet))
            #expect(fine.text == "正常" && !fine.leads)
        }
    }

    /// Its last connection may be from before it was sent another way.
    @Test func aSiteIsSaidToGoWhereItGoesNow() async throws {
        try await open(.links) { window, _ in
            let model = try #require(window.flowGroups)
            let question = SubjectReport.Question(key: site.id, network: nil)
            await window.subjects.read(question)
            guard case .site(var detail)? = window.subjects.answer(question) else { Issue.record("no site"); return }
            let row = InsightConnectionsTests.row(id: 1, site: "github.com", state: "closed", extra: #""ended_ms": 9000, "end": {"reason": "completed"}"#)
            let live = SubjectLive([row], of: site.id, in: 0..<100_000) { _ in false }
            let before = try #require(live.latest?.outbound)
            @MainActor func said(_ current: String) throws -> [String: SubjectFact.Value] {
                var way = try #require(detail.outbounds.first)
                way.outbound = current
                way.current = true
                detail.outbounds = [way]
                return Dictionary(window.facts(.site(detail), live: live, model: model).map { ($0.name, $0.value) }) { a, _ in a }
            }
            let rule = TextTable.text(.word, "mode.rule")
            let same = try said(before), moved = try said("direct")
            #expect(same["出口"] == .text(window.store.outboundName(before)) && same[rule] != nil)
            #expect(moved["出口"] == .text(window.store.outboundName("direct")) && moved[rule] == nil)
        }
    }
}

/// The sample puts domains together as the kernel would (`crates/engine/src/data/sites.txt`),
/// so that a screenshot shows no site a device would not.
@Suite struct SampleSitesTests {
    @Test(arguments: ReportScenario.allCases) func sitesArePutTogetherAsTheKernelDoes(_ scenario: ReportScenario) throws {
        let table = try String(contentsOf: ConclusionsFixtureTests.root.appending(path: "crates/engine/src/data/sites.txt"), encoding: .utf8)
        var keys: [Substring: Substring] = [:]
        for line in table.split(separator: "\n") where !line.hasPrefix("#") {
            let parts = line.split(separator: " ")
            keys[parts[0]] = parts[1]
        }
        try #require(keys["googlevideo.com"] == "youtube.com")
        for site in SampleDay(scenario, now: Date()).rows where !site.key.contains("a-rather-long") {
            for host in site.hosts {
                let domain = host.split(separator: ".").suffix(2).joined(separator: ".")
                #expect(site.key == keys[domain[...]].map(String.init) ?? domain, "\(host)")
            }
        }
    }

    /// A page reached by a domain alone is called what the kernel calls the site.
    @Test func aSitesPageTakesItsNameFromTheAnswer() {
        let usage = InsightSiteUsage(condition: .fine, downloadedBytes: 0, failed: 0, flows: 1, response: InsightMeasure(enough: false, samples: 1),
                                     site: SiteKey(key: "example.org", name: "Google (example.org)"), uploadedBytes: 0)
        let answer = SubjectReport.Answer.site(InsightSiteDetail(atMs: 0, domains: ["example.org"], outbounds: [], sinceMs: 0, testUrl: "", untilMs: 1, usage: usage))
        #expect(answer.named(LinkPoint(site: SiteKey(key: "example.org"))).title == "Google (example.org)")
    }
}
