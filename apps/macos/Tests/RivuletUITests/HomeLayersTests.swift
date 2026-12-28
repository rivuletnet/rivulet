import Foundation
import RivuletControl
import Testing

@testable import RivuletKit

@Suite struct HomeLayersTests {
    let now = Date(timeIntervalSince1970: 1_800_000_000)

    /// What the home page reads in a sample case.
    func input(_ scenario: HomeScenario, sample: ConclusionSample? = nil) -> HomeLayers.Input {
        let base = SampleKernel.responses(now: now)
        let r = SampleKernel.home(
            scenario, state: base[Methods.stateGet.name] as? RuntimeState, info: base[Methods.daemonInfo.name] as? DaemonInfo, now: now,
            sample: sample)
        let state = r[Methods.stateGet.name] as? RuntimeState
        var roles: [String: Catalog.Role] = ["wg": .endpoint, "ts": .endpoint]
        for (name, role) in Profile.builtins { roles[name] = role }
        return HomeLayers.Input(
            info: r[Methods.daemonInfo.name] as? DaemonInfo, runtime: state, latency: state?.latency ?? [:], roles: roles,
            conclusions: r[Methods.conclusionsList.name] as? [Conclusion] ?? [],
            outbounds: r[Methods.insightOutbounds.name] as? InsightOutbounds, services: r[Methods.insightServices.name] as? InsightServices,
            findings: r[Methods.insightFindings.name] as? InsightFindings,
            timeline: (r[Methods.insightTimeline.name] as? InsightTimeline)?.entries ?? [], now: now)
    }

    func rows(_ nodes: HomeLayers.Nodes) -> ([HomeLayers.NodeRow], Int) {
        if case .rows(let rows, let more) = nodes { return (rows, more) }
        return ([], -1)
    }

    @Test func ruleModeShowsTheBusiestGroupsThenHowManyMore() {
        let (rows, more) = rows(HomeLayers.nodes(input(.rule)))
        // proxy, streaming, auto shown; games and us-naive on its own folded; direct is the
        // network layer's.
        #expect(rows.map(\.id) == ["proxy›tokyo-naive", "streaming›sg-hysteria2", "auto›hk-naive"])
        #expect(more == 2)
        let proxy = rows[0]
        #expect(proxy.udpNode == "tokyo-snell6")
        #expect(proxy.tcpFlows == 412 && proxy.udpFlows == 96)
        #expect(proxy.states == [.slower] && proxy.source == .session)
        #expect(proxy.rtt?.median == 118 && proxy.rtt?.reference == 74)
        #expect(proxy.switchTo == nil)
        #expect(rows[2].switched?.from == "sg-naive")
        #expect(rows[0].switched == nil)
        // Shares are of all bytes, the network's direct share included.
        let network = HomeLayers.network(input(.rule)).share ?? 0
        #expect(network > 0.3 && network < 0.35)
        #expect(network + rows.map(\.share).reduce(0, +) <= 1)
    }

    @Test func ipv6TheKernelHandlesIsGrayNotUnreachable() {
        #expect(HomeLayers.network(input(.edge)).ipv6 == .handled)
        #expect(HomeLayers.network(input(.rule)).ipv6 != .handled)
    }

    @Test func directModeCarriesEverythingOnTheNetwork() {
        let network = HomeLayers.network(input(.direct))
        #expect(network.share == 1 && network.tcpFlows > 0)
        #expect(HomeLayers.network(input(.global)).share == 0)
    }

    @Test func aSiteGoesByItsNameAndKeepsItsDomain() throws {
        var i = input(.rule)
        var rows = try #require(i.services?.rows)
        for r in rows.indices where rows[r].key.name != nil {
            rows[r].key.kind = .domain
            rows[r].domain = rows[r].key.name
        }
        i.services?.rows = rows
        let plain = try #require(HomeLayers.services(i).first)
        #expect(plain.label == plain.name && plain.siteName == nil)
        for r in rows.indices where rows[r].key.name == plain.name { rows[r].siteName = "Named" }
        i.services?.rows = rows
        let named = try #require(HomeLayers.services(i).first)
        #expect(named.label == "Named" && named.name == plain.name && named.siteDomain == plain.name)
        // An old service of the same spelling is not the site.
        for r in rows.indices { rows[r].key.kind = .service }
        i.services?.rows = rows
        #expect(HomeLayers.services(i).allSatisfy { $0.siteName == nil })
    }

    @Test func failingMoreShowsTheFailureRateInsteadOfTheTime() throws {
        // Netflix through sg-naive: 46 of 210 failed, usually 1 %; sg-naive likewise.
        let edge = input(.edge)
        let netflix = try #require(HomeLayers.services(edge).first { $0.name == "netflix.com" }?.failing)
        #expect(netflix.figure == "22%" && netflix.help == "失败 46/210，参考 1%")
        let node = try #require(rows(HomeLayers.nodes(edge)).0.first { $0.node == "sg-naive" }?.failing)
        #expect((node.failed, node.flows) == (46, 217) && node.figure == "21%")
        // The others, and a way that is slower too, keep their time.
        #expect(HomeLayers.services(edge).filter { $0.name != "netflix.com" }.allSatisfy { $0.failing == nil })
        #expect(HomeLayers.failing([.slower, .failingMore], failed: 3, flows: 8, usual: 0.06) == nil)
        let apple = try #require(HomeLayers.failing([.failingMore], failed: 3, flows: 8, usual: 0.06))
        #expect(apple.figure == "38%" && apple.help == "失败 3/8，参考 6%")
        #expect(HomeLayers.failing([.failingMore], failed: 8, flows: 8, usual: nil)?.help == "失败 8/8")
    }

    @Test func aFailingManualChoiceOffersTheFastestOtherMember() {
        let (rows, more) = rows(HomeLayers.nodes(input(.edge)))
        #expect(more == 0)
        let streaming = rows.first { $0.group == "streaming" }
        #expect(streaming?.states == [.failingMore])
        #expect(streaming?.switchTo == "tokyo-naive")
        var changed = input(.edge)
        changed.runtime?.groups["streaming"]?.tcp = "tokyo-naive"
        #expect(self.rows(HomeLayers.nodes(changed)).0.first { $0.group == "streaming" }?.switchTo == nil)
        // WireGuard through a group: carried, its round trip unseen.
        let office = rows.first { $0.group == "office" }
        #expect(office?.node == "wg" && office?.source == .unseen && office?.rtt == nil)
        // An automatic group without traffic, from its last test.
        let auto = rows.first { $0.group == "auto" }
        #expect(auto?.node == "hk-naive" && auto?.tcpFlows == 0 && auto?.rtt?.median == 284)
        if case .probe = auto?.source {} else { Issue.record("auto is not from its test: \(String(describing: auto?.source))") }
        #expect(HomeLayers.network(input(.edge)).ipv6 == .handled)
        // One whose connections tell a round trip has that figure in every row.
        var seen = input(.edge)
        seen.runtime?.groups["auto"]?.tcp = "sg-naive"
        seen.latency["sg-naive"] = LatencyResult(outbound: "sg-naive", testedAtMs: seen.nowMs, unifiedMs: 157, url: "")
        let same = self.rows(HomeLayers.nodes(seen)).0.filter { $0.node == "sg-naive" }
        #expect(same.map(\.group) == ["streaming", "auto"] && same.allSatisfy { $0.rtt?.median == 320 && $0.source == .connect })
    }

    /// The traffic before a choice went through another node, which the group no longer uses.
    @Test func aGroupShowsTheNodeJustChosen() throws {
        var i = input(.rule)
        #expect(rows(HomeLayers.nodes(i)).0.first?.node == "tokyo-naive")
        i.runtime?.selectors["proxy"] = "hk-naive"
        i.runtime?.groups["proxy"]?.tcp = "hk-naive"
        let proxy = try #require(rows(HomeLayers.nodes(i)).0.first { $0.group == "proxy" })
        #expect(proxy.node == "hk-naive" && proxy.tcpFlows == 412)
        #expect(proxy.udpNode == "tokyo-snell6")
        // Before the group knows of it.
        i.runtime?.groups["proxy"]?.tcp = "tokyo-naive"
        let early = try #require(rows(HomeLayers.nodes(i)).0.first { $0.group == "proxy" })
        #expect(early.node == "hk-naive" && early.udpNode == nil)
        // Through another group, to the node in the end.
        i.runtime?.selectors["proxy"] = "auto"
        i.runtime?.groups["proxy"]?.tcp = "auto"
        i.runtime?.groups["proxy"]?.udp = nil
        let nested = try #require(rows(HomeLayers.nodes(i)).0.first { $0.group == "proxy" })
        #expect(nested.node == i.runtime?.groups["auto"]?.tcp)
        #expect(nested.udpNode == nil)
    }

    @Test func anEndpointReachedOnItsOwnIsNotANode() {
        var i = input(.edge)
        let wg = InsightOutbound(
            outbound: "ts", routes: [InsightOutboundRoute(tcp: InsightCarried(downBytes: 1 << 30, flows: 50, open: 2, upBytes: 0), udp: InsightCarried(downBytes: 0, flows: 0, open: 0, upBytes: 0))],
            tcp: InsightCarried(downBytes: 1 << 30, flows: 50, open: 2, upBytes: 0), udp: InsightCarried(downBytes: 0, flows: 0, open: 0, upBytes: 0))
        i.outbounds?.outbounds.append(wg)
        #expect(!rows(HomeLayers.nodes(i)).0.contains { $0.node == "ts" })
    }

    @Test func theLocalNetworkIsMarkedOnTheNetworkNotTheNodes() {
        let i = input(.local)
        let network = HomeLayers.network(i)
        #expect(network.states == [.slower])
        #expect(network.slowerStages == [.connect, .nodeRtt])
        #expect(network.direct?.median == 64 && network.direct?.reference == 18)
        #expect(network.name == "家里" && network.kind == .wifi)
        #expect(rows(HomeLayers.nodes(i)).0.allSatisfy { $0.states.isEmpty })
    }

    @Test func globalModeHasOneRowAndDirectModeNone() {
        guard case .global(let row?) = HomeLayers.nodes(input(.global)) else {
            Issue.record("not one row")
            return
        }
        #expect(row.group == "proxy" && row.node == "tokyo-naive" && row.udpNode == "tokyo-snell6")
        #expect(HomeLayers.nodes(input(.direct)) == .direct)
    }

    @Test func justStartedThereIsNothingToCompareWith() {
        let (rows, _) = rows(HomeLayers.nodes(input(.fresh)))
        #expect(rows.first?.rtt?.median == 75 && rows.first?.rtt?.reference == nil)
        #expect(HomeLayers.services(input(.fresh)).allSatisfy { $0.segments.allSatisfy { $0.measure.reference == nil } })
    }

    @Test func servicesAreTheBusiestWithTheirStagesInOrder() {
        let s = HomeLayers.services(input(.rule))
        // Each service carries the site whose icon stands for it.
        #expect(s.map(\.domain) == s.map(\.name) && s.map(\.label) == s.map(\.name))
        // Rows from before a restart have none.
        #expect(HomeLayers.services(input(.fresh)).last?.domain == nil)
        #expect(s.map(\.name) == ["youtube.com", "apple.com", "github.com", "bilibili.com", "google.com"])
        #expect(s[0].segments.map(\.stage) == [.connect, .nodeRtt, .site, .firstDownload])
        #expect(s[0].segments.filter(\.slower).map(\.stage) == [.connect, .nodeRtt])
        #expect(s[0].states == [.slower])
        // A direct service has no node stages.
        #expect(s[1].segments.map(\.stage) == [.connect, .firstDownload])
    }

    @Test func recentIsNewestFirstInTheKernelsLevels() {
        let r = HomeLayers.recent(input(.rule))
        #expect(r.map(\.text) == ["auto 从 sg-naive 换成 hk-naive · 测速", "tokyo-naive 变慢", "配置已应用 · App", "网络换成 家里"])
        #expect(r.map(\.tone) == [.quiet, .problem, .plain, .plain])
        #expect(r[1].ongoing && r[1].when.hasSuffix("–"))
    }

    static func row(_ name: String, via outbound: String, network: String, flows: UInt64, slower: Bool = false) -> InsightRow {
        InsightRow(
            counts: InsightCounts(downloadedBytes: flows << 20, failed: 0, flows: flows, uploadedBytes: flows << 10),
            failureRate: 0, key: InsightKey(kind: .domain, name: name, network: network, outbound: outbound, transport: .tcp),
            referenceFailureRate: 0.01, slowerStages: slower ? [.site] : nil,
            stages: [
                InsightStageSummary(
                    medianMs: slower ? 400 : 20, p90Ms: slower ? 600 : 30, reference: InsightReference(medianMs: 20, p90Ms: 30, samples: 400),
                    samples: flows, stage: .site)
            ],
            states: slower ? [.slower] : nil)
    }

    /// The site goes mostly through `a`, which is fine; only `b` is slower. The row must not
    /// show `a`'s figures next to `b`'s problem.
    @Test func aSiteShowsThePathItsProblemIsOn() throws {
        var i = input(.rule)
        let network = try #require(i.info?.network?.id)
        i.services?.rows = [
            Self.row("example.com", via: "a", network: network, flows: 120),
            Self.row("example.com", via: "b", network: network, flows: 9, slower: true),
        ]
        let site = try #require(HomeLayers.services(i).first)
        #expect(site.states == [.slower] && site.outbound == "b" && site.label == "example.com" && site.flows == 129)
        #expect(site.segments.first?.measure.median == 400)
        // Nothing wrong anywhere: the busiest path stands for it.
        i.services?.rows = [
            Self.row("example.com", via: "a", network: network, flows: 120),
            Self.row("example.com", via: "b", network: network, flows: 9),
        ]
        #expect(HomeLayers.services(i).first?.outbound == "a")
    }

    /// What the engine answered in its own fault scenario (`ruler insight --apple`).
    @Test(.enabled(if: ProcessInfo.processInfo.environment["RIVULET_INSIGHT_REPLAY"] != nil))
    func replayEngineIncident() async throws {
        struct Replay: Decodable {
            let query: InsightReportQuery
            let lines: [String]
            var services: InsightServices
            var findings: InsightFindings
            var timeline: InsightTimeline
        }
        let path = try #require(ProcessInfo.processInfo.environment["RIVULET_INSIGHT_REPLAY"])
        let replay = try JSONDecoder().decode(Replay.self, from: Data(contentsOf: URL(fileURLWithPath: path)))
        var i = input(.rule)
        i.services = replay.services
        i.findings = replay.findings
        i.timeline = replay.timeline.entries
        i.info?.network?.id = try #require(replay.services.network)
        let site = try #require(HomeLayers.services(i).first { $0.name == "youtube.com" })
        #expect(site.outbound == "b" && site.states == [.slower])
        #expect(site.siteDomain == "youtube.com" && site.label == "youtube.com")
        let event = try #require(i.timeline.first { if case .insightFindingStarted = $0.event.payload { true } else { false } })
        #expect(InsightPage.destination(event, input: i) == InsightPage.Subject(.node, "b"))
        let preview = try await InsightReportPreview.read(replay.query) { request in
            #expect(request == replay.query)
            return InsightReport(lines: replay.lines)
        }
        #expect(preview.categories.allSatisfy { !$0.kept })
        #expect(preview.omitted == 0)
        #expect(String(decoding: preview.data, as: UTF8.self) == replay.lines.joined(separator: "\n") + "\n")
        if let ack = ProcessInfo.processInfo.environment["RIVULET_INSIGHT_ACK"] {
            try Data("replayed".utf8).write(to: URL(fileURLWithPath: ack))
        }
    }
}
