import AppKit
import RivuletControl
import SwiftUI
import Testing

@testable import RivuletKit
@testable import RivuletUI

/// What the problems are called and told of.
@Suite struct ProblemWordsTests {
    static let calendar: Calendar = {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = TimeZone(identifier: "Asia/Shanghai")!
        return calendar
    }()
    /// 2026-12-24 10:00 there.
    static let now = Date(timeIntervalSince1970: 1_798_077_600)
    static let ms = UInt64(now.timeIntervalSince1970 * 1000)
    static let minute: UInt64 = 60_000

    static func problem(
        _ kind: InsightProblemKind = .slow, _ object: ConclusionObject = ConclusionObject(kind: .node, name: "tokyo"), id: UInt64 = 1,
        level: ConclusionLevel = .tellsWhy, started: UInt64 = ms - 38 * minute, last: UInt64? = nil, ended: UInt64? = nil, slowIn: InsightLeg? = nil,
        measures: [InsightProblemMeasure]? = nil, sites: [InsightProblemSite]? = nil, site: SiteKey? = nil
    ) -> InsightProblem {
        InsightProblem(downloadedBytes: 0, endedMs: ended, id: id, kind: kind, lastMs: last ?? ended ?? ms, level: level, measures: measures, networkId: "n", object: object,
                       site: site, sites: sites, sitesTotal: UInt64(sites?.count ?? 0), slowIn: slowIn, startedMs: started, uploadedBytes: 0)
    }

    private func words(_ problem: InsightProblem) -> ProblemWords {
        ProblemWords(problem, network: { $0 == "n" ? "家里" : nil }, outbound: { $0 == "direct" ? "直连" : $0 }, calendar: Self.calendar)
    }

    @Test func aTitleSaysWhatHappenedToWhat() {
        let site = ConclusionObject(kind: .site, name: "github.com")
        #expect(words(Self.problem()).title == "tokyo 变慢")
        #expect(words(Self.problem()).state == "变慢")
        #expect(words(Self.problem(.failing, site, site: SiteKey(key: "github.com", name: "GitHub"))).title == "GitHub 打不开")
        #expect(words(Self.problem(.failing)).title == "tokyo 连不上")
        #expect(words(Self.problem(.ipv6Unreachable, ConclusionObject(kind: .network, name: "n"))).title == "家里 IPv6 不通")
    }

    @Test func stateUsesTheNamedVariantOrFallsBackToTheObject() {
        var problem = Self.problem(.failing, ConclusionObject(kind: .site, name: "github.com"))
        problem.text = "problem.failing/failing_more"
        #expect(words(problem).state == "失败变多")
        problem.text = "problem.failing/new"
        #expect(words(problem).state == "打不开")
        problem.text = nil
        #expect(words(problem).state == "打不开")
    }

    /// `蜂窝的 DNS`, `Home 的 DNS`.
    @Test func noSpaceStandsBetweenAChineseNameAndDe() {
        for (name, title) in [("蜂窝", "蜂窝的 DNS 不回应"), ("Home", "Home 的 DNS 不回应")] {
            let problem = Self.problem(.dnsFailing, ConclusionObject(kind: .network, name: "n"))
            #expect(ProblemWords(problem, network: { _ in name }).title == title)
        }
    }

    /// Those that were only in use when a DNS server did not answer are not affected.
    @Test func onlyAffectedSitesAreCounted() {
        var problem = Self.problem(.dnsFailing, ConclusionObject(kind: .network, name: "n"))
        problem.sitesTotal = 30
        #expect(words(problem).facts.isEmpty)
        problem.sitesAffected = 0
        #expect(words(problem).facts.isEmpty)
        problem.sitesAffected = 2
        #expect(words(problem).facts.map(\.value) == ["2 个"])
    }

    @Test func whatTookItsPlaceIsNamedOrNothingIsSaid() {
        var problem = Self.problem(ended: Self.ms)
        problem.end = .superseded
        func end() -> String? { words(problem).facts.first { $0.label == "结束" }?.value }
        #expect(end() == nil)
        problem.supersededBy = InsightProblemPart(kind: .dnsFailing, object: ConclusionObject(kind: .network, name: "n"), startedMs: 1)
        #expect(end() == "被「家里的 DNS 不回应」取代")
        problem.end = .noSamples
        #expect(end() == "之后没有数据")
    }

    /// A kernel newer than the app can tell of a kind, or of a range of legs, that it has no
    /// words for: it claims no more than it knows.
    @Test func whatHasNoWordsIsNotGuessed() {
        let unheard = words(Self.problem(.unknown("sideways")))
        #expect(unheard.title == "tokyo" && unheard.state == nil && unheard.headline == "tokyo")
        #expect(words(Self.problem(slowIn: .unknown("node_or_local"))).headline == "tokyo 变慢")
        #expect(words(Self.problem()).headline == "tokyo 变慢")
        #expect(words(Self.problem(slowIn: .router)).headline == "慢在路由器")
        #expect(words(Self.problem(slowIn: .node)).headline == "慢在 tokyo")
    }

    /// Of a network, the node is named only when one alone was slow.
    @Test func aNodeIsNamedOnlyWhenOneCanBeMeant() {
        func measure(_ name: String, slow: Bool) -> InsightProblemMeasure {
            InsightProblemMeasure(enough: true, leg: .node, nowMs: 300, outbound: name, samples: 9, slow: slow ? true : nil)
        }
        let home = ConclusionObject(kind: .network, name: "n")
        #expect(words(Self.problem(.slow, home, slowIn: .node, measures: [measure("a", slow: true), measure("b", slow: false)])).headline == "慢在 a")
        #expect(words(Self.problem(.slow, home, slowIn: .node, measures: [measure("a", slow: true), measure("b", slow: true)])).headline == "慢在 节点")
    }

    /// The sites stand beside it already, by the names people know.
    @Test func whatHadTheSameCauseIsSaidOnce() {
        let site = InsightProblemSite(condition: .slow, failed: 0, flows: 3, response: InsightMeasure(enough: true, samples: 3), site: SiteKey(key: "github.com", name: "GitHub"))
        var problem = Self.problem(measures: [InsightProblemMeasure(enough: true, leg: .node, nowMs: 310, outbound: "tokyo", samples: 9, slow: true)], sites: [site])
        problem.parts = ["github.com", "openai.com"].map { InsightProblemPart(kind: .slow, object: ConclusionObject(kind: .site, name: $0), startedMs: Self.ms) }
        #expect(words(problem).facts.first { $0.label == "同一个原因" }?.value == "openai.com")
        problem.parts?[1].siteName = "OpenAI"
        #expect(words(problem).facts.first { $0.label == "同一个原因" }?.value == "OpenAI")
        problem.parts?.removeLast()
        #expect(words(problem).facts.allSatisfy { $0.label != "同一个原因" })
    }

    @Test func everyKnownKindAndLegHasWords() {
        for kind in InsightProblemKind.knownCases { #expect(words(Self.problem(kind)).state != nil, "\(kind.rawValue)") }
        for leg in InsightLeg.knownCases {
            #expect(TextTable.leg[leg.rawValue] != nil && TextTable.leg[leg.rawValue + "/slow"] != nil, "\(leg.rawValue)")
        }
    }

    @Test func aConditionIsCalledAsTheProblemBehindIt() {
        #expect(InsightCondition.slow.said(of: .exit) == "变慢")
        #expect(InsightCondition.failing.said(of: .site) == "打不开")
        #expect(InsightCondition.failing.said(of: .exit) == "连不上")
    }

    @Test func whenItWas() {
        let start = Self.ms - 38 * Self.minute
        #expect(words(Self.problem()).when(Self.now) == "09:22 起")
        #expect(words(Self.problem(ended: start + 23 * Self.minute)).when(Self.now) == "09:22 · 23 分钟")
        let yesterday = start - 24 * 60 * Self.minute
        #expect(words(Self.problem(started: yesterday)).when(Self.now) == "昨天 09:22 起")
        #expect(words(Self.problem(started: yesterday, ended: yesterday + 5000)).full(Self.now) == "昨天 09:22 · 不到 1 分钟")
        #expect(words(Self.problem(started: yesterday, ended: yesterday + 5000)).start(Self.now) == "昨天 09:22")
        #expect(words(Self.problem()).full(Self.now) == "09:22 起")
        #expect([59, 60, 61, 600, 1440, 1680].map { ProblemWords.length($0 * Self.minute) }
            == ["59 分钟", "1 小时", "1 小时 1 分", "10 小时", "1 天", "1 天 4 小时"])
    }

    @Test func theListPutsWhatHoldsNowFirstThenByDay() {
        let day = 24 * 60 * Self.minute, start = Self.ms - 38 * Self.minute
        let days = ProblemDay.group([
            Self.problem(id: 1, started: start - 3 * day), Self.problem(id: 2, started: start, ended: start + 1),
            Self.problem(id: 3, started: start - 2 * day, ended: start - day), Self.problem(id: 4, started: start - 1, ended: start),
        ], now: Self.now, calendar: Self.calendar)
        #expect(days.map(\.title) == ["现在", "今天", "12月22日"])
        #expect(days.map { $0.problems.map(\.id) } == [[1], [2, 4], [3]])
    }

    /// Red is for what does not work, orange for what the user can feel, and neither for
    /// what Rivulet already dealt with.
    @Test func theToneFollowsWhatTheUserFeels() {
        #expect(Self.problem(.failing).tone == .failing)
        #expect(Self.problem(.slow, level: .handled).tone == .slow)
        #expect(Self.problem(.captivePortal, level: .needsYou).tone == .slow)
        #expect(Self.problem(.ipv6Unreachable, level: .handled).tone == .note)
        #expect(Self.problem(.unknown("sideways"), level: .recordOnly).tone == .note)
    }
}

@MainActor @Suite struct DiscoveryReportTests {
    typealias P = ProblemWordsTests

    private func until(_ condition: () -> Bool) async -> Bool {
        for _ in 0..<200 {
            if condition() { return true }
            try? await Task.sleep(for: .milliseconds(10))
        }
        return condition()
    }

    private func report(_ problems: [InsightProblem], now: Date) async -> DiscoveryReport {
        let kernel = SampleKernel()
        kernel.respond(Methods.insightProblems.name, with: InsightProblems(atMs: UInt64(now.timeIntervalSince1970 * 1000), problems: problems))
        let store = KernelStore(connection: kernel)
        store.start()
        _ = await until { store.status.isOpen }
        let report = DiscoveryReport(store: store)
        await report.refresh(showing: false, now: now)
        return report
    }

    /// One too brief to be told of is in no list and marks nothing, until it is opened from its site.
    @Test func whatIsOnlyRecordedStaysOutOfTheListAndMarksNothing() async {
        let site = InsightProblemSite(condition: .slow, failed: 0, flows: 3, response: InsightMeasure(enough: true, samples: 3), site: SiteKey(key: "openai.com"))
        let report = await report([
            P.problem(id: 1), P.problem(.slow, ConclusionObject(kind: .site, name: "openai.com"), id: 2, level: .recordOnly, sites: [site]),
            P.problem(.ipv6Unreachable, ConclusionObject(kind: .network, name: "n"), id: 3, level: .handled),
        ], now: P.now)
        #expect(report.listed.map(\.id) == [1, 3])
        #expect(report.pressing == 1)
        #expect(report.conditions[.site("openai.com")] == .slow && report.conditions[.exit("tokyo")] == .slow)
        #expect(report.troubles.conditions == [.exit("tokyo"): .slow])
        report.select(2, now: P.now)
        #expect(report.listed.map(\.id) == [1, 2, 3])
    }

    /// Every place that offers another node for one in trouble goes by the same numbers.
    @Test func theOthersMeasuredWithANodeAreThoseOfItsRunningProblem() async {
        let node = ConclusionObject(kind: .node, name: "a")
        func ways(_ ms: Double) -> [InsightProblemMeasure] {
            [("a", 310, true), ("b", ms, nil), ("c", 900, true)].map { name, ms, slow in
                InsightProblemMeasure(enough: true, leg: .node, nowMs: ms, outbound: name, samples: 9, slow: slow)
            }
        }
        let report = await report([
            P.problem(.slow, node, id: 1, measures: ways(45)), P.problem(.slow, node, id: 2, ended: P.ms - 1, measures: ways(9)),
        ], now: P.now)
        #expect(report.measured(besides: "a") == ["b": 45])
        #expect(report.measured(besides: "b").isEmpty)
    }

    /// The kernel calls each app of a problem an app there, the system's processes too.
    @Test func anAppOfAProblemIsWhoItIsElsewhere() async throws {
        let sample = SampleKernel(), kernel = SampleKernel()
        sample.showReport(.slow, now: P.now)
        kernel.respond(Methods.insightOverview.name, with: try await sample.call(Methods.insightOverview, InsightOverviewQuery()))
        kernel.respond(Methods.insightOrigins.name, with: InsightOrigins(atMs: P.ms, origins: [
            InsightOrigin(downloadedBytes: 9, failed: 0, flows: 1, key: "softwareupdated", kind: .system, uploadedBytes: 0),
        ], sinceMs: 0, supported: true, untilMs: P.ms))
        let store = KernelStore(connection: kernel)
        store.start()
        _ = await until { store.status.isOpen }
        let report = DiscoveryReport(store: store)
        await report.refresh(showing: true, now: P.now)
        let said = ["softwareupdated", "com.apple.Safari"].map { report.origin(InsightAppBytes(downloadedBytes: 0, flows: 0, key: $0, kind: .app, uploadedBytes: 0)) }
        #expect(said.map(\.kind) == [.system, .app])
    }

    @Test func aFailureIsNotHiddenByASlowerOneAndAnEndedOneMarksNothing() async {
        let node = ConclusionObject(kind: .node, name: "a")
        let report = await report([
            P.problem(.failing, node, id: 1), P.problem(.slow, node, id: 2),
            P.problem(.failing, ConclusionObject(kind: .node, name: "b"), id: 3, ended: P.ms - 1),
        ], now: P.now)
        #expect(report.conditions == [.exit("a"): .failing])
    }

    /// An older problem brings the view that has it, and leaving it brings back the user's.
    @Test func aProblemMovesTheSpanOnlyWhileItIsChosen() async {
        let day: UInt64 = 86_400_000
        let report = await report([
            P.problem(id: 1), P.problem(id: 2, started: P.ms - 3 * day, ended: P.ms - 3 * day + 9),
            P.problem(id: 3, started: P.ms - 16 * day, ended: P.ms - 16 * day + 9),
        ], now: P.now)
        report.select(1, now: P.now)
        #expect(report.span == .day && report.question.until == nil)
        report.select(2, now: P.now)
        #expect(report.span == .days && report.question.until == nil)
        report.select(3, now: P.now)
        #expect(report.span == .days && report.question.until == P.ms - 12 * day + 9)
        report.select(nil, now: P.now)
        #expect(report.span == .day && report.question.until == nil)
        report.select(2, now: P.now)
        report.choose(.days)
        report.select(nil, now: P.now)
        #expect(report.span == .days)
    }
}

@Suite struct DayMarksTests {
    private func bars(_ count: Int) -> [InsightBar] {
        (0..<count).map { InsightBar(downloadedBytes: 1, durationMs: 100, startMs: UInt64($0) * 100, uploadedBytes: 1) }
    }

    @Test func aProblemCoversTheBarsItFellInto() {
        typealias P = ProblemWordsTests
        let marks = DayMarks.marks([
            P.problem(id: 1, started: 250, ended: 420), P.problem(id: 2, started: 910), P.problem(id: 3, started: 310, ended: 310),
            P.problem(id: 4, started: 2_000),
            // It may be over, though that is not certain yet: as long as it was seen.
            P.problem(id: 5, started: 250, last: 640),
        ], on: bars(10), until: 1_000)
        #expect(marks.map(\.id) == [1, 2, 3, 5])
        #expect(marks.map(\.bars) == [2...4, 9...9, 3...3, 2...6])
        #expect(marks.map(\.running) == [false, true, false, true])
    }

    @Test func namesHideNeitherBarsNorOneAnother() throws {
        let tops: [CGFloat] = [90, 90, 40, 90, 90, 90, 90, 90, 90, 90]
        let marks = [2, 3, 9].enumerated().map { DayMarks.Mark(id: UInt64($0), bars: $1...$1, running: false, started: UInt64($1)) }
        let placed = DayMarks.place(marks, widths: [0: 60, 1: 60, 2: 60], tops: tops, step: 20, width: 200)
        let frames = try marks.map { try #require(placed[$0.id]) }
        for (i, frame) in frames.enumerated() {
            #expect(frame.minX >= 0 && frame.maxX <= 200 && frame.minY >= 0)
            for (bar, top) in tops.enumerated() where frame.minX < CGFloat(bar + 1) * 20 && frame.maxX > CGFloat(bar) * 20 { #expect(frame.maxY <= top) }
            #expect(frames.enumerated().allSatisfy { $0.offset == i || !$0.element.intersects(frame) })
        }
        // No room above a full bar: left out, not drawn over it.
        #expect(DayMarks.place([marks[0]], widths: [0: 60], tops: tops.map { _ in 10 }, step: 20, width: 200).isEmpty)
    }

    @Test func theTimesStandOnWholeHoursAcrossAShorterDay() throws {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = try #require(TimeZone(identifier: "Europe/Berlin"))
        // The clock skips 02:00 on 2026-03-29.
        let start = UInt64(try #require(calendar.date(from: DateComponents(year: 2026, month: 3, day: 28, hour: 20))).timeIntervalSince1970 * 1000)
        let ticks = DayTicks.ticks(start..<start + 24 * 3_600_000, days: false, every: 6, calendar: calendar)
        #expect(ticks.map(\.label) == ["00:00", "06:00", "12:00", "18:00"])
        #expect(!DayTicks.countsDays(start..<start + 24 * 3_600_000) && DayTicks.countsDays(start..<start + 10 * 86_400_000))
        #expect(DayTicks.ticks(start..<start + 3 * 86_400_000, days: true, every: 1, calendar: calendar).map(\.label) == ["3月29日", "3月30日", "3月31日"])
    }
}

@MainActor @Suite struct SubjectReportTests {
    typealias Sample = InsightConnectionsTests

    private func way(_ name: String, _ ms: Double?, _ condition: InsightCondition = .fine, current: Bool = false, udp: Bool? = nil, enough: Bool = true) -> InsightSiteOutbound {
        InsightSiteOutbound(condition: condition, current: current ? true : nil, downloadedBytes: 0, failed: 0, flows: 9, outbound: name,
                            response: InsightMeasure(enough: enough, nowMs: ms, samples: 9), udp: udp, uploadedBytes: 0)
    }

    private func better(_ condition: InsightCondition, _ ways: [InsightSiteOutbound], udp: Bool = false) -> String? {
        let usage = InsightSiteUsage(condition: condition, downloadedBytes: 0, failed: 0, flows: 9, response: InsightMeasure(enough: true, samples: 9),
                                     site: SiteKey(key: "github.com"), uploadedBytes: 0)
        return SubjectReport(store: KernelStore(connection: SampleKernel())).better(InsightSiteDetail(atMs: 0, domains: [], outbounds: ways, sinceMs: 0, testUrl: "", untilMs: 0, usage: usage), udp: udp)?.outbound
    }

    @Test func anotherOutboundIsOfferedOnlyWhenItWouldHelp() {
        let slow = way("a", 500, .slow, current: true)
        #expect(better(.slow, [slow, way("b", 200), way("c", 150)]) == "c")
        #expect(better(.fine, [slow, way("b", 200)]) == nil)
        // Not clearly quicker, not known well enough, or in trouble itself.
        #expect(better(.slow, [slow, way("b", 450)]) == nil)
        #expect(better(.slow, [slow, way("b", 100, enough: false)]) == nil)
        #expect(better(.slow, [slow, way("b", 100, .slow)]) == nil)
        // What carries no UDP does not help a site that uses it.
        #expect(better(.slow, [slow, way("b", 100, udp: false), way("c", 200, udp: true)], udp: true) == "c")
        // Where nothing gets through, slower is still better.
        #expect(better(.failing, [way("a", nil, .failing, current: true), way("b", 900)]) == "b")
    }

    /// The page shows how the other nodes did meanwhile: the one offered is the best of those.
    @Test func aNodeInTroubleIsLeftForTheBestOfThoseMeasuredWithIt() async {
        let kernel = SampleKernel()
        kernel.showReport(.slow)
        let store = KernelStore(connection: kernel)
        store.start()
        for _ in 0..<200 where store.runtime == nil { try? await Task.sleep(for: .milliseconds(10)) }
        let report = SubjectReport(store: store)
        let conditions: [LinkKey: InsightCondition] = [.exit("tokyo-naive"): .slow, .exit("sg-naive"): .slow]
        #expect(report.better(than: "tokyo-naive", in: "proxy", conditions: conditions, measured: ["hk-naive": 45, "tokyo-snell6": 70, "sg-naive": 9]) == "hk-naive")
        #expect(report.better(than: "tokyo-naive", in: "proxy", conditions: [:], measured: ["hk-naive": 45]) == nil)
    }

    private func opened(_ scenario: ReportScenario = .slow, overlaysCounted: Bool = true) async throws -> (SampleKernel, KernelStore) {
        let kernel = SampleKernel()
        kernel.showReport(scenario)
        if !overlaysCounted, var info = kernel.response(Methods.daemonInfo.name, as: DaemonInfo.self) {
            info.overlays = nil
            kernel.respond(Methods.daemonInfo.name, with: info)
        }
        // A group can also go direct.
        var state = try await kernel.call(Methods.stateGet)
        state.groups["proxy"]?.members.append("direct")
        kernel.respond(Methods.stateGet.name, with: state)
        let store = KernelStore(connection: kernel)
        store.start()
        try #require(await until { store.runtime != nil && store.isDirect("direct") })
        return (kernel, store)
    }

    @Test func aChoiceMadeHereCanBeTakenBack() async throws {
        let (kernel, store) = try await opened()
        let report = SubjectReport(store: store)
        let calls = { kernel.calls.filter { $0 == Methods.selectorSelect.name }.count }
        report.switchGroup("proxy", from: "tokyo-naive", to: "hk-naive")
        #expect(store.selected("proxy") == "hk-naive" && report.standing.map(\.group) == ["proxy"])
        try #require(await until { calls() == 1 })
        report.switchGroup("proxy", from: "hk-naive", to: "tokyo-naive")
        #expect(store.selected("proxy") == "tokyo-naive" && report.standing.isEmpty)
        #expect(await until { calls() == 2 })
    }

    @Test func aSiteSentAnotherWayCanBeSentBack() async throws {
        let (kernel, store) = try await opened(overlaysCounted: false)
        func overlay(_ id: UInt64, _ name: String) -> Overlay {
            Overlay(createdAtMs: 0, id: id, ops: .array([.object(["op": .string("insert_rule"), "section": .string("rules"),
                                                                  "value": .object(["name": .string(name), "to": .string("hk-naive")])])]), requires: [])
        }
        kernel.respond(Methods.overlayList.name, with: [overlay(1, "临时：github.com"), overlay(2, "临时：audio.spotifycdn.com"), overlay(3, "example.com"), overlay(4, "临时：*.example.org")])
        // The store has not counted them yet.
        #expect(store.overlayCount == 0)
        let report = SubjectReport(store: store), none = SubjectLive([], of: .site("github.com"), in: 0..<1, isDirect: { _ in false })
        await report.turned()
        #expect(report.reroute(of: SiteKey(key: "github.com", name: "GitHub"), live: none)?.id == 1)
        #expect(report.reroute(of: SiteKey(key: "example.com"), live: none)?.id == 3)
        #expect(report.reroute(of: SiteKey(key: "example.org"), live: none)?.target == "*.example.org")
        let one = Sample.row(id: 1, state: "closed", extra: #""ended_ms": 9000, "end": {"reason": "completed"}"#)
        var sent = one
        sent.reason = "rule 1 (临时：audio.spotifycdn.com)"
        func live(_ row: FlowRow) -> SubjectLive { SubjectLive([row], of: .site("spotifycdn.com"), in: 0..<100_000, isDirect: { _ in false }) }
        #expect(report.reroute(of: SiteKey(key: "spotifycdn.com"), live: live(one)) == nil)
        #expect(report.reroute(of: SiteKey(key: "spotifycdn.com"), live: live(sent))?.target == "audio.spotifycdn.com")
        report.takeBack(1)
        #expect(report.reroute(of: SiteKey(key: "github.com", name: "GitHub"), live: none) == nil)
        try #require(await until { kernel.sent.contains { $0.method == Methods.overlayRemove.name } })
        #expect(kernel.sent.last { $0.method == Methods.overlayRemove.name }?.params.contains("\"id\":1") == true)
    }

    @Test func whatStandsInForANodeIsNotDirectNorTheNodeItself() async throws {
        let (_, store) = try await opened()
        let report = SubjectReport(store: store)
        let slow: [LinkKey: InsightCondition] = [.exit("tokyo-naive"): .slow]
        let candidates = report.candidates(besides: "tokyo-naive")
        #expect(store.members("proxy").contains("direct"))
        #expect(candidates.first == "tokyo-naive" && candidates.count > 1 && !candidates.contains { store.isDirect(store.node(of: $0)) })
        #expect(!candidates.dropFirst().contains { store.node(of: $0) == "tokyo-naive" })
        // A test from before the trouble says nothing of now.
        let result = try #require(store.latency("hk-naive"))
        #expect(report.better(than: "tokyo-naive", in: "proxy", conditions: slow, since: result.testedAtMs + 1) == nil)
    }

    @Test func aTestFillsInWhatConnectionsAreTooFewToTell() {
        let usage = InsightSiteUsage(condition: .fine, downloadedBytes: 0, failed: 0, flows: 9, outbound: "a",
                                     response: InsightMeasure(enough: true, nowMs: 500, samples: 9), site: SiteKey(key: "github.com"), uploadedBytes: 0)
        var few = way("b", 0)
        few.response = InsightMeasure(enough: false, samples: 1)
        let detail = InsightSiteDetail(atMs: 0, domains: [], outbounds: [way("a", 500, current: true), few], sinceMs: 0, testUrl: "", untilMs: 0, usage: usage)
        let probed = SampleKernel.probed("b", dns: 20, node: 80, site: 240, processing: 10)
        let filled = detail.tested(probed).outbounds
        #expect(filled.map(\.response.nowMs) == [500, 350] && filled[1].slowest == .site)
        // What its connections measured stands, and one it never went through is added.
        #expect(detail.tested(SampleKernel.probed("a", dns: 1, node: 1, site: 1, processing: 1)) == detail && detail.tested(nil) == detail)
        #expect(detail.tested(SampleKernel.probed("c", dns: 1, node: 1, site: 1, processing: 1)).outbounds.map(\.outbound) == ["a", "b", "c"])
    }

    @Test func aSlowConnectionSaysWhereItsTimeWent() throws {
        var flow = InsightConnectionsTests.flow(#"{"id": 9, "destination": "github.com:443", "domain": "github.com", "download_rate": 0, "downloaded_bytes": 0, "uploaded_bytes": 0, "upload_rate": 0, "generation": 1, "inbound": "tun-in", "network": "tcp", "source": "s", "started_ms": 0, "state": "established", "route": {"outbound": "b", "reason": "final", "selectors": []}}"#)
        flow.timing = FlowTiming(connectMs: 1.9, firstDownloadMs: 2492, nodeRttMs: 1.9, routeDnsMs: 2020, routingMs: 2024, siteEstimated: true, siteMs: 225, slowIn: .dns,
                                 wait: FlowWait(dnsMs: 2020, nodeMs: 5.7, routingMs: 4, siteMs: 462.3))
        #expect(LinkTrace(FlowRow(flow: flow)).slow == "慢在解析域名")
        // The parts follow one another and add up to the first byte.
        let trace = LinkTrace(FlowRow(flow: flow))
        let stages = LinkFacts(.init(trace: trace, at: 0), comparison: nil, network: { $0 }).sections.first { $0.kind == .stages }?.fields ?? []
        #expect(stages.map(\.title) == ["匹配规则", "解析域名", "到节点", "到网站"])
        #expect(stages.map(\.value) == [.text("4.0 ms"), .text("2020 ms"), .text("5.7 ms"), .text("≈ 462 ms")])
        for sample in [SampleKernel.timed(node: 170, site: 40), SampleKernel.reused(node: 170, site: 40), SampleKernel.direct(connect: 15, first: 101)] {
            let wait = try #require(sample.wait)
            let sum = [wait.routingMs, wait.dnsMs, wait.nodeMs, wait.siteMs, wait.processingMs, wait.appMs].compactMap { $0 }.reduce(0, +)
            #expect(abs(sum - (sample.firstDownloadMs ?? 0)) < 0.001)
        }
        flow.timing?.slowIn = .node
        #expect(LinkTrace(FlowRow(flow: flow)).slow == "慢在 b")
        flow.timing?.slowIn = .processing
        #expect(LinkTrace(FlowRow(flow: flow)).slow == "慢在 github.com 处理")
    }

    @Test func aSiteGoesWhereItsConnectionsWentSince() {
        let usage = InsightSiteUsage(condition: .slow, downloadedBytes: 0, failed: 0, flows: 9, outbound: "a", problem: 1,
                                     response: InsightMeasure(enough: true, nowMs: 500, samples: 9), site: SiteKey(key: "github.com"), uploadedBytes: 0)
        let detail = InsightSiteDetail(atMs: 400_000, domains: [], outbounds: [way("a", 500, .slow, current: true), way("b", 90)], sinceMs: 0,
                                       slowIn: .node, testUrl: "", untilMs: 0, usage: usage)
        func live(_ rows: [FlowRow]) -> SubjectLive { SubjectLive(rows, of: .site("github.com"), in: 0..<1_000_000, isDirect: { _ in false }) }
        let moved = detail.going(by: live([Sample.row(id: 1, site: "github.com", outbound: "a", started: 401_000), Sample.row(id: 2, site: "github.com", outbound: "b", started: 402_000)]))
        #expect(moved.outbounds.map(\.outbound) == ["b", "a"] && moved.outbounds.map { $0.current == true } == [true, false])
        #expect(moved.usage.response.nowMs == 90 && moved.usage.condition == .fine && moved.usage.problem == nil && moved.slowIn == nil)
        // One not heard of yet, what the record already has, and what is older than it.
        #expect(detail.going(by: live([Sample.row(id: 1, site: "github.com", outbound: "c", started: 402_000)])).outbounds.map(\.outbound) == ["c", "a", "b"])
        #expect(detail.going(by: live([Sample.row(id: 1, site: "github.com", outbound: "a", started: 402_000)])) == detail)
        #expect(detail.going(by: live([Sample.row(id: 1, site: "github.com", outbound: "b", started: 395_000)])) == detail)
        // The odd datagram through another node is not where the site goes.
        var datagram = InsightConnectionsTests.flow(#"{"id": 9, "destination": "github.com:443", "domain": "github.com", "download_rate": 0, "downloaded_bytes": 0, "uploaded_bytes": 0, "upload_rate": 0, "generation": 1, "inbound": "tun-in", "network": "udp", "source": "s", "started_ms": 409000, "state": "established", "route": {"outbound": "b", "reason": "final", "selectors": []}, "target": {"kind": "domain", "key": "github.com", "host": "github.com"}}"#)
        datagram.startedMs = 409_000
        let tcp = (1...2).map { Sample.row(id: $0, site: "github.com", outbound: "a", started: 401_000) }
        #expect(detail.going(by: live(tcp + [FlowRow(flow: datagram)])) == detail)
    }

    /// Whoever sends it another way, and however.
    @Test func whatCanSendASiteAnotherWayHasTheKernelAskedAgain() async throws {
        let (kernel, store) = try await opened()
        let report = SubjectReport(store: store), question = SubjectReport.Question(key: .site("github.com"), network: nil)
        let asked = { kernel.calls.filter { $0 == Methods.insightSite.name }.count }
        await report.read(question)
        await report.turned()
        #expect(asked() == 1)
        let network = store.info?.network
        let turns: [Notice.Payload] = [
            .selectorChanged(Selection(group: "proxy", member: "hk-naive")),
            .groupSwitched(GroupSwitch(group: "auto", member: "hk-naive", network: .tcp, previous: "tokyo-naive", reason: .probe)),
            .modeChanged(ModeChange(mode: "global", previous: "rule")),
            .ruleSetUpdated("ads"),
            .networkChanged(NetworkChanged(change: .started, network: network)),
            .configApplied(ConfigChange(generation: store.info?.generation ?? 0, source: .overlayAdded)),
        ]
        for (i, payload) in turns.enumerated() {
            let before = store.turns
            kernel.push(payload)
            try #require(await until { store.turns == before + 1 })
            await report.turned()
            #expect(asked() == 2 + i)
        }
    }

    @Test func aSiteWithoutAnAnswerIsAskedAboutAgain() async throws {
        let (kernel, store) = try await opened()
        let report = SubjectReport(store: store), question = SubjectReport.Question(key: .site("github.com"), network: nil)
        let answer = kernel.response(Methods.insightSite.name, as: InsightSiteDetail.self)
        kernel.respond(Methods.insightSite.name, with: RpcError(code: ErrorCode.timeout, message: "超时"))
        await report.read(question)
        // Still being read: nobody said that there is nothing of it.
        #expect(report.answer(question) == nil && !report.empty)
        kernel.respond(Methods.insightSite.name, with: answer)
        await report.refresh()
        #expect(report.answer(question) != nil)
        kernel.respond(Methods.insightSite.name, with: RpcError(code: ErrorCode.notFound, message: "unknown"))
        let other = SubjectReport.Question(key: .site("example.org"), network: nil)
        await report.read(other)
        #expect(report.empty)
    }

    @Test func whatTheListSaysOfOneSiteCountsNothingElse() {
        let done = #""ended_ms": 9000, "end": {"reason": "completed"}"#
        let rows = [
            Sample.row(id: 1), Sample.row(id: 2, site: "github.com"), Sample.row(id: 3, state: "closed", extra: Self.failed("connect")),
            Sample.row(id: 4, state: "closed", extra: done),
        ]
        let live = SubjectLive(rows, of: .site("spotifycdn.com"), in: 0..<100_000, isDirect: { _ in false })
        #expect(live.total == 3 && live.active == 1)
        let app = SubjectLive(rows, of: .source("app", "com.spotify.client"), in: 0..<100_000, isDirect: { _ in false })
        #expect(app.total == 4)
    }

    /// The end of a connection that failed in `stage`.
    private static func failed(_ stage: String) -> String {
        #""ended_ms": 9000, "end": {"reason": "error", "code": "flow.relay_failed"}, "timing": {"failed_stage": "\#(stage)"}"#
    }

    private func reach(_ connections: [(host: String, at: UInt64, received: UInt64, stage: String?)], direct: Bool = false) -> HostReach {
        var reach = HostReach()
        for (i, connection) in connections.enumerated() {
            var row = Sample.row(id: UInt64(i), state: "closed", started: connection.at, extra: connection.stage.map(Self.failed) ?? #""ended_ms": 9000, "end": {"reason": "completed"}"#)
            row.domain = connection.host
            row.downloaded = connection.received
            reach.add(row, direct: direct)
        }
        return reach
    }

    /// The page opens; its statistics host is reset thirteen times before a byte came.
    @Test func aSiteThatOpensDoesNotFailForAHostOfItsThatDoesNot() {
        let tries = (1...13).map { (host: "collector.github.com", at: UInt64($0), received: UInt64(0), stage: Optional("confirm")) }
        let github = reach([("github.com", 5, 9000, nil)] + tries)
        #expect(github.troubled == [.init(host: "collector.github.com", attempts: 13, stage: "到网站", broken: false)])
        #expect(!github.fails(.site("github.com")) && !github.fails(.source("app", "browser")))
        #expect(HostReach.words(github.troubled) == "1 个域名没连上")
        // Nothing else opened: then it is all there is to the site.
        #expect(reach(tries).fails(.site("github.com")))
        // What a person opens does not, though another host does.
        let home = reach([("api.github.com", 1, 900, nil), ("www.github.com", 2, 0, "confirm")])
        #expect(home.fails(.site("github.com")) && !home.fails(.source("app", "browser")))
        // Those of no known app are of several.
        let lost = reach([("a.com", 1, 0, "connect"), ("b.com", 2, 0, "connect")])
        #expect(lost.fails(.source("app", "browser")) && !lost.fails(.unknownProcess))
    }

    @Test func aHostIsInTroubleUntilItWorksAgain() {
        // Once is nothing for one that works.
        #expect(reach([("a.com", 1, 9, nil), ("a.com", 2, 0, "connect")]).troubled.isEmpty)
        #expect(reach([("a.com", 1, 9, nil), ("a.com", 2, 0, "connect"), ("a.com", 3, 0, "connect")]).troubled.map(\.attempts) == [2])
        #expect(reach([("a.com", 1, 0, "connect"), ("a.com", 2, 0, "connect"), ("a.com", 3, 9, nil)]).troubled.isEmpty)
        // Whatever order they come in.
        #expect(reach([("a.com", 3, 9, nil), ("a.com", 1, 0, "connect"), ("a.com", 2, 0, "connect")]).troubled.isEmpty)
        // It breaks off after something came each time.
        let broken = reach([("a.com", 1, 9, "transfer")]).troubled
        #expect(broken == [.init(host: "a.com", attempts: 1, stage: "传输", broken: true)] && HostReach.words(broken) == "1 个域名传输中断")
        #expect(reach([("a.com", 1, 0, "connect")], direct: true).troubled.first?.stage == "到网站")
        #expect(reach([("a.com", 1, 0, "connect")]).troubled.first?.stage == "到节点")
    }

    /// One host may be the host's own doing; several with nothing beside them are the node's.
    @Test func anOutboundFailsWhenNothingGetsThroughIt() {
        let exit = LinkKey.exit("tokyo-naive")
        #expect(!reach([("a.com", 1, 0, "confirm")]).fails(exit))
        #expect(reach([("a.com", 1, 0, "confirm"), ("b.com", 2, 0, "confirm")]).fails(exit))
        #expect(!reach([("a.com", 1, 0, "confirm"), ("b.com", 2, 0, "confirm"), ("c.com", 2, 9, nil)]).fails(exit))
    }

    @Test func aNameTheDNSServerBlocksDidNotFail() {
        let row = Sample.row(id: 1, state: "closed", extra: #""ended_ms": 9000, "end": {"reason": "error", "error": "connect: dns", "code": "dns.blocked", "params": {"server": "home"}}"#)
        #expect(!InsightConnections.failed(row) && InsightConnections.Show.rejected.admits(row) && LinkTrace(row).status == .rejected)
        #expect(FlowFacts.state(row) == .rejected && row.ending == "被 DNS 拦截")
        var reach = HostReach()
        reach.add(row, direct: true)
        #expect(reach.blocked == 1 && reach.troubled.isEmpty && !reach.fails(.site("spotifycdn.com")))
    }
}

/// The ways between the two pages.
@MainActor @Suite struct InsightRouteTests {
    private func window() -> WindowModel {
        let window = WindowModel(store: KernelStore(connection: SampleKernel()))
        window.insightMode = .discoveries
        window.page = .insight
        return window
    }

    @Test func aNameIn发现LeadsToItsConnectionsAndBack() {
        let window = window()
        defer { window.insightMode = .links }
        window.links.follow([LinkPoint(.exit("old"), "old")])
        window.insightDetached = true
        window.choose([LinkPoint(.site("github.com"), "GitHub")])
        #expect(window.insightMode == .links && window.links.filters.map(\.id) == [.site("github.com")] && window.links.axis == .site)
        #expect(window.cameFromDiscovery && window.canGoBack)
        window.links.toggle(LinkPoint(.exit("a"), "a"))
        window.goBack()
        #expect(window.insightMode == .links && window.links.filters.map(\.id) == [.site("github.com")])
        // The next step back is the page it came from, not the list before that.
        window.goBack()
        #expect(window.insightMode == .discoveries && !window.canGoBack)
    }

    /// The page on screen, chosen again, shows all of it.
    @Test func choosingThePageOnScreenClearsWhatNarrowsIt() {
        let window = window()
        defer { window.insightMode = .links }
        window.discovery.search = "x"
        window.visit(.discoveries)
        #expect(window.discovery.search.isEmpty)
        window.visit(.links)
        window.links.follow([LinkPoint(.exit("a"), "a")])
        window.links.search = "x"
        window.visit(.links)
        #expect(!window.links.restricted)
    }

    @Test func aNetworkElsewhereOpens发现OfThatNetwork() {
        let window = window()
        defer { window.insightMode = .links }
        window.insightMode = .links
        window.openInsight(.init(.network, "n-home"))
        #expect(window.insightMode == .discoveries && window.discovery.network == "n-home")
    }

    @Test func aSiteOpenedFromTheHomePageKeepsItsName() async throws {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        store.start()
        #expect(await until { store.info?.network != nil && store.runtime != nil })
        var report = try await kernel.call(Methods.insightServices, InsightServicesQuery())
        report.rows[0].key.kind = .domain
        report.rows[0].key.name = "example.org"
        report.rows[0].domain = "example.org"
        report.rows[0].siteName = "Example"
        kernel.respond(Methods.insightServices.name, with: report)
        let window = WindowModel(store: store)
        defer { window.insightMode = .links }
        await window.loadInsight()
        window.openInsight(.init(.service, "example.org"))
        #expect(window.links.filters.map(\.id) == [.site("example.org")] && window.links.filters.map(\.title) == ["Example"])
    }

    @Test func aSearchCanBeSomethingToTest() {
        #expect(LinkInvestigation.host(in: " GitHub.com ") == "github.com")
        #expect(LinkInvestigation.host(in: "https://github.com/a/b?c") == "github.com")
        #expect(LinkInvestigation.host(in: "10.0.0.1") == "10.0.0.1")
        for text in ["", "github", "github.", ".com", "a b.com", "tokyo-naive"] { #expect(LinkInvestigation.host(in: text) == nil, "\(text)") }
    }
}

@MainActor @Suite struct LinkColumnsTests {
    /// The narrower a window the fewer columns stay, the rates the longest.
    @Test(arguments: [[], [LinkPoint(.source("app", "a"), "A")]]) func theRatesStayInTheNarrowestWindow(_ chosen: [LinkPoint]) {
        let state = LinkInvestigation()
        state.follow(chosen)
        let all = LinkColumns(width: 1700, state: state).fields.map(\.id)
        var last = all.count
        for width in stride(from: CGFloat(1700), through: 446, by: -20) {
            let fields = LinkColumns(width: width, state: state).fields
            #expect(fields.count <= last && Set(fields.map(\.id)).isSuperset(of: [.state, .target, .down, .up]))
            #expect(fields.reduce(0) { $0 + $1.width } + 10 * CGFloat(fields.count - 1) <= width - 28)
            #expect(!fields.contains { $0.id == .number } || fields.contains { $0.id == .elapsed })
            last = fields.count
        }
    }
}

/// The sample's answers come from one made-up day: what one view says the others say too.
@Suite struct SampleReportTests {
    @Test(arguments: ReportScenario.allCases) func theAnswersAgree(_ scenario: ReportScenario) {
        let day = SampleDay(scenario, now: ProblemWordsTests.now)
        let sites = day.sites(InsightSitesQuery()).sites, exits = day.outbounds(InsightOutboundUsageQuery()).outbounds
        let origins = day.origins(InsightOriginsQuery()).origins, overview = day.overview(InsightOverviewQuery(bars: 96))
        func near(_ a: UInt64, _ b: UInt64) -> Bool { abs(Double(a) - Double(b)) <= max(Double(a), Double(b)) * 0.01 + 1000 }
        let down = overview.downloadedBytes
        #expect(near(down, overview.bars.reduce(0) { $0 + $1.downloadedBytes }))
        #expect(near(down, exits.reduce(0) { $0 + $1.downloadedBytes }))
        #expect(near(down, origins.reduce(0) { $0 + $1.downloadedBytes }))
        if scenario != .many { #expect(near(down, sites.reduce(0) { $0 + $1.downloadedBytes })) }
        for problem in day.problems(nil) where problem.endedMs == nil && problem.object.kind == .node {
            #expect(exits.first { $0.outbound == problem.object.name }?.condition != .fine)
            for site in problem.sites ?? [] { #expect(sites.first { $0.site == site.site }?.condition != .fine) }
        }
    }
}

/// The report made to be sent.
@Suite struct ReportPreviewTests {
    private typealias P = ProblemWordsTests

    @Test func aReportNeverExportsCursorDataAndCannotMixPrivacyChoicesAcrossPages() async throws {
        let q = InsightReportQuery(keep: [], sinceMs: 100, untilMs: 200)
        let page = try #require(SampleKernel.kept(q, at: P.now) as? InsightReport)
        let cursor = InsightReportCursor(atMs: P.ms, flowsSkipped: 0, keep: [], key: "SECRET",
                                         part: 0, sent: 0, sinceMs: 100, untilMs: 200)
        let first = InsightReport(lines: [page.lines[0]], next: cursor)
        let second = InsightReport(lines: [page.lines[1]])
        let preview = try await InsightReportPreview.read(q) { request in
            if request == q { return first }
            #expect(request == InsightReportQuery(after: cursor))
            return second
        }
        #expect(preview.lines == 2)
        var top = try #require(JSONSerialization.jsonObject(with: Data(page.lines[0].utf8)) as? [String: Any])
        var fields = try #require(top["report"] as? [String: Any])
        fields["removed"] = ["flows_beyond_limit": 10, "logs_beyond_limit": 3]
        top["report"] = fields
        let limited = String(decoding: try JSONSerialization.data(withJSONObject: top), as: UTF8.self)
        let partial = try await InsightReportPreview.read(q) { _ in InsightReport(lines: [limited]) }
        #expect(partial.omitted == 13)
        #expect(String(decoding: preview.data, as: UTF8.self) == page.lines.joined(separator: "\n") + "\n")
        #expect(!preview.excerpt.contains("tokyo-naive"))
        #expect(!preview.excerpt.contains("SECRET"))
        var changed = cursor
        changed.key = "SECOND"
        let invalid = InsightReport(lines: second.lines, next: changed)
        await #expect(throws: ReportError.invalidReport) {
            try await InsightReportPreview.read(q) { $0.after == nil ? first : invalid }
        }
        await #expect(throws: ReportError.invalidReport) {
            try await InsightReportPreview.read(q) { _ in first }
        }
        let clear = InsightReportQuery(keep: [.addresses], sinceMs: 100, untilMs: 200)
        await #expect(throws: ReportError.invalidReport) {
            try await InsightReportPreview.read(clear) { _ in page }
        }
        await #expect(throws: ReportError.tooLarge) {
            try await InsightReportPreview.read(q, limit: 12) { _ in page }
        }
    }
}
