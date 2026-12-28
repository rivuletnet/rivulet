import Foundation
import RivuletControl
import Testing

@testable import RivuletKit
@testable import RivuletUI

@Suite struct MacOverviewTests {
    let samples = HomeLayersTests()

    @MainActor @Test func aNetworkChangeDoesNotTurnUnreadReportsIntoEmptyOnes() async throws {
        let kernel = SampleKernel()
        let store = KernelStore(connection: kernel)
        let window = WindowModel(store: store)
        await store.loadInfo()
        await store.loadState()
        await window.loadInsight()
        let first = OverviewReadings(window.homeInput(), count: 4)
        try #require(first.nodesRead && first.servicesRead)
        try InsightNetworkTests().switchToMobile(kernel)
        await store.reconcileNetwork()
        let pending = OverviewReadings(window.homeInput(), count: 4)
        #expect(!pending.nodesRead && !pending.servicesRead)
        await window.loadInsight()
        let updated = OverviewReadings(window.homeInput(), count: 4)
        #expect(updated.nodesRead && updated.servicesRead && !updated.services.isEmpty)
        kernel.respond(Methods.insightServices.name, with: RpcError(code: -1, message: "unavailable"))
        await window.loadInsight()
        let partial = OverviewReadings(window.homeInput(), count: 4)
        #expect(partial.nodesRead && !partial.servicesRead && partial.services.isEmpty)
    }

    private func routes(_ groups: [(String, String, Network)]) -> HomeLayers.Input {
        var input = samples.input(.rule)
        input.runtime?.groups = [:]
        input.runtime?.selectors = [:]
        input.latency = [:]
        input.timeline = []
        input.conclusions = []
        let none = InsightCarried(downBytes: 0, flows: 0, open: 0, upBytes: 0)
        input.outbounds?.outbounds = groups.enumerated().map { index, route in
            let (group, node, network) = route
            let traffic = InsightCarried(downBytes: UInt64(groups.count - index), flows: 1, open: 0, upBytes: 0)
            let tcp = network == .tcp ? traffic : none
            let udp = network == .udp ? traffic : none
            return InsightOutbound(
                outbound: node, routes: [InsightOutboundRoute(group: group, tcp: tcp, udp: udp)], tcp: tcp, udp: udp)
        }
        return input
    }

    @Test func nestedGroupsShareOneRowAndLeaveRoomForTheNextNode() throws {
        var input = routes([("节点选择", "香港 00", .tcp), ("自动选择", "香港 01", .tcp), ("影音", "东京 02", .udp)])
        input.runtime?.groups = [
            "节点选择": GroupStatus(inUse: true, kind: .selector, manual: true, members: ["自动选择"], tcp: "自动选择"),
            "自动选择": GroupStatus(inUse: true, kind: .urltest, manual: false, members: ["香港 01"], tcp: "香港 01"),
        ]
        let data = OverviewReadings(input, count: 2)
        #expect(data.nodes.prefix(2).map(\.key) == ["香港 01", "东京 02"])
        let row = try #require(data.nodes.first)
        #expect(row.group?.group == "节点选择")
        #expect(row.subtitle == "节点选择、自动选择 · TCP")
        #expect(data.nodes.last?.subtitle == "影音 · UDP")
    }

    @MainActor @Test func aNodeKeepsItsPlaceAcrossGroupsAndTransports() throws {
        let long = String(repeating: "很长的组名", count: 30)
        let input = routes([("影音", "香港 01", .tcp), ("游戏", "东京 02", .udp), (long, "香港 01", .udp)])
        let before = OverviewReadings(input, count: 2)
        let row = try #require(before.nodes.first)
        #expect(before.nodes.count == 2)
        #expect(row.subtitle == "影音、" + long)
        #expect(row.hint.contains(row.subtitle))
        let changed = routes([("游戏", "东京 02", .udp), (long, "香港 01", .udp)])
        let after = OverviewReadings(changed, count: 2, held: before.nodes.map(\.id))
        #expect(after.nodes.map(\.id) == before.nodes.map(\.id))
        #expect(after.nodes.first?.subtitle == long + " · UDP")
    }

    @Test func theMostSampledRoundTripWinsAsAWholeOverAProbe() throws {
        var input = routes([("影音", "香港 01", .tcp), ("工作", "香港 01", .tcp), ("游戏", "香港 01", .udp)])
        input.latency["香港 01"] = LatencyResult(outbound: "香港 01", testedAtMs: input.nowMs, unifiedMs: 21, url: "")
        input.outbounds?.outbounds[1].nodeRtt = InsightOutboundStage(medianMs: 60, p90Ms: 70, samples: 8)
        input.outbounds?.outbounds[1].rttSource = .connect
        let usual = InsightReference(medianMs: 50, p90Ms: 65, samples: 100)
        let best = InsightOutboundStage(medianMs: 45, p90Ms: 58, reference: usual, samples: 30)
        input.outbounds?.outbounds[2].nodeRtt = best
        input.outbounds?.outbounds[2].rttSource = .session
        let data = OverviewReadings(input, count: 3)
        let row = try #require(data.nodes.first)
        #expect(data.nodes.count == 1)
        #expect(row.measure == HomeLayers.Measure(best) && row.bar == row.measure)
        #expect(row.source == .session && row.group?.group == "影音")
        #expect(row.subtitle == "影音、工作、游戏")
    }

    @Test func idleGroupsFillDistinctSlotsAndUseTheNewestTestForTheLeaf() throws {
        var input = routes([])
        for (group, member) in [("A", "香港 01"), ("B", "香港 01"), ("C", "香港 02"), ("D", "香港 03"), ("E", "香港 04")] {
            input.runtime?.groups[group] = GroupStatus(inUse: false, kind: .urltest, manual: false, members: [member], tcp: member)
            input.latency[member] = LatencyResult(outbound: member, testedAtMs: input.nowMs - 60_000, unifiedMs: 60, url: "")
        }
        input.latency["A"] = LatencyResult(outbound: "香港 01", testedAtMs: input.nowMs, unifiedMs: 42, url: "")
        let data = OverviewReadings(input, count: 5)
        #expect(data.nodes.map(\.key) == ["香港 01", "香港 02", "香港 03"])
        let first = try #require(data.nodes.first)
        #expect(first.probe == input.nowMs && first.measure?.median == 42 && first.bar == nil)
        #expect(first.subtitle == "A、B · 刚刚")
    }

    @Test func aDiagnosisOfAnotherMomentStillMarksTheReading() throws {
        var input = routes([("影音", "香港 01", .tcp), ("游戏", "香港 01", .tcp)])
        input.outbounds?.outbounds[0].nodeRtt = InsightOutboundStage(medianMs: 45, p90Ms: 58, samples: 30)
        input.outbounds?.outbounds[0].rttSource = .connect
        var note = try #require(samples.input(.rule).conclusions.first)
        note.object = ConclusionObject(kind: .group, name: "游戏")
        note.args?["group"] = "游戏"
        note.args?["outbound"] = "香港 01"
        input.conclusions = [note, note]
        for group in ["影音", "游戏"] {
            let change = GroupSwitch(group: group, member: "香港 01", network: .tcp, previous: "香港 02", reason: .probe)
            input.timeline.append(TimelineEntry(atMs: input.nowMs, event: Event(payload: .groupSwitched(change)), level: .handled))
        }
        let row = try #require(OverviewReadings(input, count: 2).nodes.first)
        #expect(row.highlightReading && !row.flagObject)
        #expect(row.extraNotes.map(\.id) == [note.key])
        #expect(row.switched?.split(separator: "\n").count == 2)
    }

    @Test func aSplitRouteKeepsBothMembersAndOnlyMarksTheAffectedMember() throws {
        let data = OverviewReadings(samples.input(.rule), count: 6)
        #expect(data.nodes.map(\.key) == ["tokyo-naive", "tokyo-snell6", "sg-hysteria2", "hk-naive", "hk-ss", "us-naive"])
        #expect(Set(data.nodes.map(\.id)).count == data.nodes.count)
        let tcp = try #require(data.nodes.first { $0.key == "tokyo-naive" })
        let udp = try #require(data.nodes.first { $0.key == "tokyo-snell6" })
        #expect(tcp.subtitle == "proxy · TCP" && udp.subtitle == "proxy · UDP")
        #expect(tcp.highlightReading && !udp.highlightReading)
        #expect(!tcp.flagObject && tcp.extraNotes.isEmpty)
        #expect(tcp.measure?.median == 118 && tcp.measure?.reference == 74)
        #expect(udp.measure?.median == 71 && udp.measure?.reference == 70)
        #expect(tcp.source == .session && udp.source == .connect)
        #expect(tcp.group?.share == udp.group?.share)
        #expect(data.nodes.first { $0.key == "hk-naive" }?.switched != nil)
    }

    @Test func whatThePointerIsOverKeepsItsPlace() throws {
        var input = samples.input(.rule)
        let before = OverviewReadings(input, count: 4), held = (before.nodes + before.services).map(\.id)
        // Another site and another node come first meanwhile.
        let last = try #require(OverviewReadings(input, count: 6).services.last?.key)
        for i in input.services?.rows.indices ?? 0..<0 where input.services?.rows[i].key.name == last { input.services?.rows[i].counts.flows = 9_000 }
        #expect(OverviewReadings(input, count: 4).services.first?.key == last)
        let after = OverviewReadings(input, count: 4, held: held)
        #expect(after.services.map(\.key) == before.services.map(\.key) && after.nodes.map(\.id) == before.nodes.map(\.id))
        #expect(after.serviceCount == before.serviceCount)
        #expect(OverviewReadings(input, count: 6, held: held.reversed()).nodes.map(\.id) == before.nodes.map(\.id).reversed())
    }

    @Test func onlyVisibleTimesSetTheScaleAndMissingFirstBytesStayUnknown() throws {
        var input = samples.input(.rule)
        let index = try #require(input.services?.rows.firstIndex { $0.key.name == "google.com" })
        let stage = try #require(input.services?.rows[index].stages.firstIndex { $0.stage == .firstDownload })
        input.services?.rows[index].stages[stage].medianMs = 1920
        let small = OverviewReadings(input, count: 4)
        #expect(small.serviceCount == 5 && small.services.count == 4)
        #expect(small.services.first?.measure?.median == 260)
        #expect(small.limit == 400 && OverviewReadings(input, count: 6).limit == 2000)
        input.services?.rows[index].stages.removeAll { $0.stage == .firstDownload }
        let missing = try #require(OverviewReadings(input, count: 6).services.first { $0.key == "google.com" })
        #expect(missing.measure == nil && missing.reading == "—")
        #expect(missing.service?.segments.first?.stage == .connect)
    }

    @Test func directGlobalAndIdleRoutesUseTheirOwnSources() throws {
        let direct = OverviewReadings(samples.input(.direct), count: 4)
        #expect(direct.direct && direct.nodes.isEmpty && direct.network.share == 1)
        let global = OverviewReadings(samples.input(.global), count: 4)
        #expect(global.global && global.nodes.map(\.key) == ["tokyo-naive", "tokyo-snell6"])
        #expect(Set(global.nodes.compactMap { $0.group?.group }) == ["proxy"])
        let edge = OverviewReadings(samples.input(.edge), count: 4)
        #expect(edge.network.ipv6 == .handled)
        let failing = try #require(edge.nodes.first { $0.key == "sg-naive" })
        #expect(failing.flagObject && !failing.highlightReading)
        #expect(failing.extraNotes.first?.conclusion.args?["failure_rate"] == "0.22")
        let wg = try #require(edge.nodes.first { $0.key == "wg" })
        #expect(wg.reading == "—" && wg.probe == nil)
        let auto = try #require(edge.nodes.first { $0.key == "hk-naive" })
        #expect(auto.probe != nil && auto.measure?.median == 284)
        let local = OverviewReadings(samples.input(.local), count: 4)
        #expect(local.networkNotes.contains { $0.tone == .problem })
        #expect(local.nodes.allSatisfy { !$0.highlightReading && !$0.flagObject })
    }
}
