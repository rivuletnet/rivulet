import Foundation
import RivuletControl
import Testing

@testable import RivuletKit

@MainActor @Suite struct LinkInvestigationTests {
    typealias Sample = InsightConnectionsTests

    private func pool(_ rows: [FlowRow], _ state: LinkInvestigation, at time: UInt64 = 120_000, problems: [InsightProblem] = []) -> LinkPool {
        let store = KernelStore(connection: SampleKernel())
        let model = FlowGroupsModel(store: store, flows: ConnectionsModel(store: store))
        model.troubles = { Troubles(problems) }
        let frame = ConnectionTimeline.Frame(end: time, network: nil, rows: rows, incomplete: false)
        return LinkPool(frame: frame, model: model, state: state)
    }

    /// Copies of a row share what a second of traffic leaves alone, until one of them changes it.
    @Test func aRowThatChangesLeavesItsCopiesAlone() {
        let row = Sample.row(id: 1, outbound: "jp")
        var copy = row
        #expect(copy == row)
        copy.downRate = 5
        #expect(row.downRate == 0 && copy != row && copy.outbound == "jp")
        copy.outbound = "us"
        #expect(row.outbound == "jp" && copy.outbound == "us")
    }

    /// A connection admitted before the network was known is not taken for another network's.
    @Test func aConnectionFromBeforeTheNetworkWasKnownIsListed() {
        var row = Sample.row(id: 1, outbound: "jp")
        #expect(row.networkId == nil && row.isOn("home"))
        row.networkId = "home"
        #expect(row.isOn("home") && !row.isOn("cell"))
    }

    /// The names of a connection are worked out once, and again when it or the configuration changes.
    @Test func namesFollowTheConnectionAndTheConfiguration() {
        var asked = 0
        func naming(_ app: String, _ rule: String) -> LinkNaming {
            LinkNaming(.init(generation: 1, roles: .init(roles: [:], types: [:], catalog: [:], owners: [:]), rules: []), app: { _ in app }, title: { _ in asked += 1; return rule })
        }
        let row = Sample.row(id: 1, app: "com.example.app", outbound: "jp"), first = naming("Example", "视频")
        let names = first.names(row)
        #expect(names.source.title == "Example" && names.rule.title == "视频" && names.exit.title == "jp")
        #expect(first.names(row) === names && asked == 1)
        #expect(naming("Sample", "音乐").names(row).source.title == "Sample")
        var moved = row
        moved.outbound = "us"
        #expect(first.names(moved).exit.title == "us" && first.names(row).exit.title == "jp")
        moved.outbound = "sg"
        #expect(first.names(moved).exit.title == "sg")
        // The rule is asked for once in a configuration, not once a connection.
        #expect(first.names(Sample.row(id: 2)).rule.title == "视频" && asked == 2)
        var over = row
        (over.kind, over.endedMs) = (.ended, 9000)
        #expect(first.names(row).status == .active && first.names(over).status != .active)
    }

    @Test func indexAndQueryCannotJoinUnrelatedNeighbours() throws {
        let rows = (1...14).map { n in
            Sample.row(id: UInt64(n), app: "app\(n)", host: "cdn\(n).test", outbound: "jp")
        }
        let state = LinkInvestigation()
        let all = pool(rows, state)
        #expect(all.groups.count == 14)
        state.axis = .exit
        #expect(pool(rows, state).groups.map(\.count) == [14])
        state.axis = .host
        let trace = LinkTrace(rows[0])
        state.toggle(trace.source)
        #expect(pool(rows, state).groups.map(\.id) == [trace.host.id])
        state.toggle(LinkTrace(rows[3]).host)
        #expect(pool(rows, state).visible.isEmpty)
        state.toggle(trace.host)
        #expect(pool(rows, state).visible.map(\.id) == [trace.id])
        state.search = "cdn1"
        #expect(pool(rows, state).visible.map(\.id) == [trace.id])
    }

    /// The kernel's own connections are not among the user's, and there when asked for.
    @Test func theCountOfConnectionsLeavesOutTheKernelsOwn() {
        #expect(Stats(activeFlows: 9, downloadedBytes: 0, ownFlows: 4, residentBytes: 0, uploadedBytes: 0).usersFlows == 5)
        // From a kernel that does not tell.
        #expect(Stats(activeFlows: 9, downloadedBytes: 0, residentBytes: 0, uploadedBytes: 0).usersFlows == 9)
    }

    @Test func theKernelsOwnConnectionsShowWhenAskedFor() throws {
        var icon = Sample.row(id: 2, site: "ads.example")
        icon.origin = FlowOrigin(key: "icons", kind: .rivulet)
        icon.downRate = 7
        let rows = [Sample.row(id: 1), icon]
        let state = LinkInvestigation()
        let all = pool(rows, state)
        #expect(all.visible.map(\.row.id) == [1] && all.totals[.all] == 1 && all.moving.down == 0)
        #expect(all.groups.map(\.origin?.kind) == [.app, .rivulet])
        state.axis = .site
        #expect(pool(rows, state).groups.count == 1)
        state.toggle(LinkTrace(icon).source)
        let own = pool(rows, state)
        #expect(own.visible.map(\.row.id) == [2] && own.moving.down == 7 && own.groups.count == 1)
    }

    /// A list says why it is empty by what it was made for, not by what was chosen since.
    @Test func anEmptyListKeepsWhatItWasNarrowedBy() {
        let store = KernelStore(connection: SampleKernel())
        let model = FlowGroupsModel(store: store, flows: ConnectionsModel(store: store))
        let state = LinkInvestigation()
        state.selectStatus(.rejected)
        let listing = LinkListing(model, state)
        state.selectStatus(.all)
        #expect(listing.pool.visible.isEmpty && listing.restricted && !LinkListing(model, state).restricted)
    }

    /// The icon of a site that Rivulet could not fetch says nothing of the site: what the page of
    /// it says is of the connections its list shows.
    @Test func whatIsSaidOfASiteLeavesOutTheKernelsOwnConnections() {
        var icon = Sample.row(
            id: 2, site: "github.com", host: "www.githubassets.com", outbound: "direct", state: "closed", started: 2_000,
            extra: #""ended_ms": 9000, "end": {"reason": "error", "code": "flow.relay_failed"}, "timing": {"failed_stage": "connect"}"#)
        icon.origin = FlowOrigin(key: "icons", kind: .rivulet)
        let store = KernelStore(connection: SampleKernel())
        let model = FlowGroupsModel(store: store, flows: ConnectionsModel(store: store))
        let state = LinkInvestigation()
        state.paused = .init(end: 120_000, network: nil, rows: [Sample.row(id: 1, site: "github.com"), icon], incomplete: false)
        func live(_ key: LinkKey) -> SubjectLive { LinkListing(model, state).live(key, state) }
        let site = live(.site("github.com"))
        #expect(site.total == 1 && site.latest?.id == 1 && site.troubled.isEmpty && !site.fails)
        #expect(live(.exit("direct")).total == 0)
        // Asked for, by itself or beside the site.
        let own = LinkTrace(icon).source
        #expect(live(own.id).total == 1 && live(own.id).troubled.map(\.host) == ["www.githubassets.com"])
        state.toggle(own)
        #expect(live(.site("github.com")).troubled.count == 1)
    }

    @Test func selectorPathIncludesNestedGroupsAndRejectionNeverCountsAsDialFailure() {
        var row = Sample.row(id: 1)
        row.selectors = [SelectorChoice(group: "proxy", member: "auto"), SelectorChoice(group: "auto", member: "tokyo")]
        row.outbound = "tokyo"
        let trace = LinkTrace(row)
        #expect(trace.path.map(\.id) == [trace.source.id, .inlet("tun-in"), trace.rule.id, .group("proxy"),
                                       .group("auto"), .exit("tokyo"), trace.host.id])
        var refused = Sample.row(id: 2)
        refused.kind = .rejected
        refused.endedMs = 1001
        refused.failure = "blocked"
        refused.selectors = []
        var failure = Sample.row(id: 3, state: "closed", extra: #""ended_ms": 60000"#)
        failure.failure = "中断"
        let state = LinkInvestigation()
        let rows = [row, refused, failure]
        let all = pool(rows, state)
        #expect(all.totals == [.all: 3, .failed: 1, .active: 1, .rejected: 1])
        state.axis = .exit
        #expect(all.visible.first { $0.status == .rejected }?.exit.id == .blocked)
        state.follow(trace.groups)
        #expect(pool(rows, state).visible.map(\.id) == [trace.id])
        state.follow([LinkTrace(refused).exit])
        #expect(pool(rows, state).visible.map(\.id) == [refused.record])
    }

    @Test func onlyExplicitWatchesPersistAndTheirBadgesIgnoreOtherFilters() throws {
        let name = "RivuletLinkTests-" + UUID().uuidString
        let preferences = try #require(UserDefaults(suiteName: name))
        defer { preferences.removePersistentDomain(forName: name) }
        let state = LinkInvestigation(preferences: preferences)
        let row = Sample.row(id: 1)
        let trace = LinkTrace(row)
        state.toggleWatch([trace.exit, trace.source])
        state.toggleScene(.init(trace: trace, at: 27_000))
        state.search = "unrelated"
        let pin = try #require(state.watches.first)
        #expect(pool([row], state).counts[pin.id] == 1)
        #expect(pool([], state).visible.isEmpty && state.watches.count == 1)
        let restored = LinkInvestigation(preferences: preferences)
        #expect(restored.scenes.isEmpty && restored.watches([trace.source, trace.exit]))
        restored.follow(pin.points)
        var fresh = row
        fresh.id = 7
        var unrelated = row
        unrelated.outbound = "other"
        #expect(pool([fresh, unrelated], restored).visible.map(\.id) == [fresh.record])
        restored.toggleWatch([trace.exit, trace.source])
        #expect(LinkInvestigation(preferences: preferences).watches.isEmpty)
    }

    @Test func frozenEvidenceSurvivesEvictionAndSameIDReuseWhileNewSelectionFollowsClose() throws {
        let store = KernelStore(connection: SampleKernel())
        let model = FlowGroupsModel(store: store, flows: ConnectionsModel(store: store))
        let state = LinkInvestigation()
        let first = Sample.row(id: 9, started: 10_000)
        state.inspect(LinkTrace(first), at: 12_000)
        state.toggleScene(try #require(state.inspected))
        var second = Sample.row(id: 9, started: 30_000)
        state.inspect(LinkTrace(second), at: 32_000)
        second.kind = .ended
        second.failure = "中断"
        second.endedMs = 33_000
        state.refresh(second, model: model, at: 34_000)
        #expect(state.inspected?.trace.status == .failed)
        #expect(state.reference?.trace.row == first)
        state.endVisit()
        state.recall(try #require(state.scenes.first))
        #expect(state.primary?.trace.row == first)
        #expect(pool([second], state, at: 1_000_000).visible.isEmpty)
        #expect(state.primary?.at == 12_000)
        // Another subject chosen elsewhere shows itself, not the connection held up before it.
        let site = LinkTrace(second).site
        state.follow([site])
        #expect(state.primary == nil && state.subject?.id == site.id)
        state.returnToList()
        #expect(state.primary?.trace.row == first)
    }

    @Test func compareRepliesByObservedNetworkTransportHostAndPortOutsideFailureFilter() throws {
        var original = Sample.row(id: 3, state: "closed", started: 24_000, extra: #""ended_ms": 25000"#)
        original.failure = "中断"
        original.networkId = "home"
        var valid = Sample.row(id: 4, outbound: "other", started: 30_000)
        valid.networkId = "home"
        valid.timing = FlowTiming(firstDownloadMs: 126)
        var wrong = valid
        wrong.startedMs = 24_001
        wrong.networkId = "cell"
        var udp = valid
        udp.network = .udp
        var otherPort = valid
        otherPort.destination = "audio.spotifycdn.com:80"
        var noSample = valid
        noSample.timing = nil
        var otherHost = valid
        otherHost.domain = "other.spotifycdn.com"
        let state = LinkInvestigation()
        state.status = .failed
        state.inspect(LinkTrace(original), at: 31_000)
        let records = [original, wrong, udp, otherPort, noSample, otherHost]
        #expect(pool(records, state).reply == nil)
        let filtered = pool(records + [valid], state)
        #expect(filtered.visible.map(\.id) == [original.record])
        state.compare(to: try #require(filtered.reply), at: 34_000)
        #expect(state.inspected?.trace.row == valid && state.reference?.trace.row == original)
        #expect(state.scenes.isEmpty && state.status == .failed)
        state.back()
        #expect(state.inspected == nil && state.primary?.trace.row == original)
    }

    @Test func trafficSortsByWhatWentThroughSoFar() {
        let state = LinkInvestigation()
        var old = Sample.row(id: 1, started: 1000), recent = Sample.row(id: 2, started: 50_000)
        old.downloaded = 60_000
        recent.downloaded = 450
        #expect(pool([old, recent], state).visible.map(\.id) == [recent.record, old.record])
        state.sort = .bytes
        #expect(pool([old, recent], state).visible.map(\.id) == [old.record, recent.record])
    }

    @Test func returningFromRelatedFlowsRestoresPreviousSelectionWithoutChangingPins() throws {
        let state = LinkInvestigation()
        let trace = LinkTrace(Sample.row(id: 1))
        state.toggle(trace.source)
        state.search = "audio"
        state.status = .active
        state.inspect(trace, at: 19_000)
        state.anchor = trace.id
        state.toggleWatch([trace.source])
        state.narrow(to: trace.exit)
        #expect(state.inspected == nil && state.filters == [trace.exit] && state.search.isEmpty)
        state.returnToList()
        #expect(state.inspected?.id == trace.id && state.filters == [trace.source])
        #expect(state.anchor == trace.id && state.search == "audio" && state.status == .active)
        #expect(state.watches([trace.source]))
    }

    @Test func aServicesDomainsAreOneSiteAndItsFailuresShowBesideTheCount() throws {
        var video = Sample.row(id: 1, host: "rr3.googlevideo.com")
        video.target = FlowTarget(key: "googlevideo.com", kind: .domain, site: SiteKey(key: "youtube.com", name: "YouTube"))
        var page = Sample.row(id: 2, host: "www.youtube.com", state: "closed", extra: #""ended_ms": 60000"#)
        page.target = FlowTarget(key: "youtube.com", kind: .domain, site: SiteKey(key: "youtube.com", name: "YouTube"))
        page.failure = "中断"
        var other = Sample.row(id: 3, host: "news.example.org")
        other.target = FlowTarget(key: "example.org", kind: .domain)
        let state = LinkInvestigation()
        state.axis = .site
        let groups = pool([video, page, other], state).groups
        #expect(groups.map(\.point.title) == ["YouTube", "example.org"])
        #expect(groups.map(\.count) == [2, 1] && groups.map(\.troubled.count) == [1, 0] && groups.allSatisfy { $0.trouble == nil })
        state.toggle(LinkPoint(.site("youtube.com"), "YouTube"))
        #expect(pool([video, page, other], state).visible.map(\.id.id) == [2, 1])
        // One of its domains names the flows that went to it.
        state.follow([LinkPoint(.site("googlevideo.com"), "googlevideo.com")])
        #expect(pool([video, page, other], state).visible.map(\.id.id) == [1])
    }

    /// Beside every name, in every row and at the count: one rule says what is red.
    @Test func aNameIsMarkedExactlyWhenOneOfItsFailuresIsRed() {
        func row(_ id: UInt64, _ site: String, _ outbound: String, failed: Bool = true, network: String = "n") -> FlowRow {
            var row = Sample.row(id: id, app: site, site: site, outbound: outbound, state: failed ? "closed" : "established", extra: failed ? #""ended_ms": 60000"# : "")
            row.networkId = network
            if failed { row.failure = "超时" }
            return row
        }
        typealias P = ProblemWordsTests
        let slow = InsightProblemSite(condition: .slow, failed: 0, flows: 3, response: InsightMeasure(enough: true, samples: 3), site: SiteKey(key: "hit.com"))
        let used = InsightProblemSite(condition: .fine, failed: 0, flows: 3, response: InsightMeasure(enough: true, samples: 3), site: SiteKey(key: "used.com"))
        let rows = [
            row(1, "hit.com", "tokyo"), row(2, "hit.com", "hk"), row(3, "other.com", "tokyo"), row(4, "used.com", "hk"),
            row(5, "tracker.com", "hk"), row(6, "tokyo-only.com", "tokyo", failed: false), row(7, "away.com", "hk", network: "m"),
        ]
        func check(_ problems: [InsightProblem], _ red: [UInt64]) {
            for axis in [LinkInvestigation.IndexAxis.source, .site, .exit] {
                for status in [InsightConnections.Show.all, .failed] {
                    let state = LinkInvestigation()
                    (state.axis, state.status) = (axis, status)
                    let shown = pool(rows, state, problems: problems)
                    #expect(shown.visible.filter { $0.trouble != nil }.map(\.row.id).sorted() == red)
                    #expect(shown.troubled == !red.isEmpty)
                    for group in shown.groups {
                        let own = shown.visible.filter { $0.contains(group.id) && $0.status == .failed }
                        guard !own.isEmpty else { continue }
                        #expect((group.trouble != nil) == own.contains { $0.trouble != nil }, "\(group.id)")
                    }
                }
            }
        }
        check([], [])
        // Through the node, and to a site it slows down whichever way that goes.
        check([P.problem(.slow, sites: [slow, used])], [1, 2, 3])
        check([P.problem(.failing, ConclusionObject(kind: .site, name: "tracker.com"), site: SiteKey(key: "tracker.com"))], [5])
        check([P.problem(.dnsFailing, ConclusionObject(kind: .network, name: "n"), sites: [used])], [1, 2, 3, 4, 5])
        // Over, or nothing for anyone to feel.
        check([P.problem(.slow, ended: P.ms - 1, sites: [slow]), P.problem(.ipv6Unreachable, ConclusionObject(kind: .network, name: "n"), level: .handled)], [])
    }

    @Test func whatMovesNowAddsUpWhateverStatusIsShown() {
        var rows = (1...3).map { Sample.row(id: UInt64($0)) }
        for i in rows.indices { rows[i].downRate = UInt64(i + 1) * 100; rows[i].upRate = UInt64(i + 1) }
        var over = Sample.row(id: 4, state: "closed", extra: #""ended_ms": 60000"#)
        over.downRate = 0
        let state = LinkInvestigation()
        #expect(pool(rows + [over], state).moving == .init(down: 600, up: 6))
        state.status = .failed
        #expect(pool(rows + [over], state).moving == .init(down: 600, up: 6))
        #expect(pool(rows + [over], state).visible.isEmpty)
    }

    @Test func rowsSortedByRateMoveOnlyWhenNobodyPointsAtThem() {
        let state = LinkInvestigation()
        state.sort = .downRate
        let store = KernelStore(connection: SampleKernel())
        let model = FlowGroupsModel(store: store, flows: ConnectionsModel(store: store))
        func rows(_ rates: [UInt64]) -> [FlowRow] {
            rates.enumerated().map { i, rate in
                var row = Sample.row(id: UInt64(i + 1), started: 1000)
                row.downRate = rate
                return row
            }
        }
        func order(_ rates: [UInt64], at now: UInt64) -> [UInt64] {
            let found = pool(rows(rates), state, at: now)
            state.settle(found, model: model, at: now)
            return pool(rows(rates), state, at: now).visible.map(\.id.id)
        }
        #expect(order([10, 30, 20], at: 10_000) == [2, 3, 1])
        // Another second: the numbers change, the rows stay.
        #expect(order([90, 30, 20], at: 11_000) == [2, 3, 1])
        #expect(order([90, 30, 20], at: 13_000) == [1, 2, 3])
        // Held by the pointer, new ones come last however quick they are.
        state.pointed(true, top: nil)
        #expect(order([5, 30, 20, 500], at: 20_000) == [1, 2, 3, 4])
        state.pointed(false, top: nil)
        #expect(order([5, 30, 20, 500], at: 20_000) == [4, 2, 3, 1])
        // Read by someone: the same.
        state.inspect(LinkTrace(rows([5])[0]), at: 21_000)
        #expect(order([900, 30, 20, 500], at: 30_000) == [4, 2, 3, 1])
        state.closeInspector()
        #expect(order([900, 30, 20, 500], at: 30_000) == [1, 4, 2, 3])
        // Scrolled down: the same, until it is at the top again.
        state.anchor = LinkTrace(rows([5, 5, 5, 5])[3]).id
        #expect(order([5, 30, 20, 500], at: 40_000) == [1, 4, 2, 3])
        state.anchor = LinkTrace(rows([5])[0]).id
        #expect(order([5, 30, 20, 500], at: 40_000) == [4, 2, 3, 1])
        state.anchor = nil
        #expect(order([900, 30, 20, 500], at: 43_000) == [1, 4, 2, 3])
        // Another direction or another filter is another list: in order at once.
        state.sort = .upRate
        #expect(order([900, 30, 20, 500], at: 30_500) == [4, 3, 2, 1])
    }

    @Test func rowsOnScreenStayWhileOneIsPointedAt() {
        let state = LinkInvestigation()
        let rows = (1...4).map { LinkTrace(Sample.row(id: UInt64($0))).id }
        state.anchor = rows[0]
        state.advance(from: rows[0], to: rows[1])
        #expect(state.anchor == rows[1])
        state.pointed(true, top: rows[1])
        state.advance(from: rows[1], to: rows[2])
        state.advance(from: rows[2], to: rows[3])
        #expect(state.anchor == rows[1])
        state.pointed(false, top: rows[3])
        #expect(state.anchor == rows[3])
        // Scrolled away meanwhile: left where it is.
        state.pointed(true, top: rows[3])
        state.advance(from: rows[3], to: rows[0])
        state.anchor = rows[2]
        state.pointed(false, top: rows[0])
        #expect(state.anchor == rows[2])
    }

    @Test func resetOnClientSideAndFailureBeforeFirstByteAreDistinguished() {
        var row = Sample.row(id: 3, state: "closed")
        row.endReason = .error
        row.endPeer = "app"
        row.endIO = "connection reset"
        #expect(FlowFacts.failureWords(row, direct: false) == "应用侧重置")
        #expect(LinkTrace(row).status == .all && FlowFacts.state(row) == .ended)
        row.endPeer = "remote"
        row.timing = FlowTiming(failedStage: .confirm)
        #expect(FlowFacts.failureWords(row, direct: false) == "节点连网站时断开")
    }
}
