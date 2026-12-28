import Foundation
import RivuletControl
import Testing

@testable import RivuletKit
@testable import RivuletUI

func point(_ t: UInt64, down: UInt64, up: UInt64 = 0, interval: UInt64 = 1000, partial: Bool? = nil) -> TrafficPoint {
    TrafficPoint(downloadedBytes: down, intervalMs: interval, partial: partial, timeMs: t, uploadedBytes: up)
}

@Suite struct TrafficTests {
    let minute = Traffic.minuteMs

    @Test func ratesOfFinishedAndRunningIntervals() {
        #expect(Traffic.rate(point(0, down: 60_000, interval: 60_000), now: 120_000).down == 1000)
        // A running minute 10 s in is divided by 10 s, not 60 s.
        #expect(Traffic.rate(point(0, down: 10_000, interval: 60_000, partial: true), now: 10_000).down == 1000)
        // Never by less than a second.
        #expect(Traffic.rate(point(0, down: 500, interval: 60_000, partial: true), now: 200).down == 500)
    }

    @Test func accumulatesSecondsIntoTheRunningMinute() {
        let start = [point(0, down: 10, interval: minute, partial: true)]
        let next = Traffic.accumulate(start, point(5_000, down: 5), step: minute, keep: 60 * minute)
        #expect(next.count == 1)
        #expect(next[0].downloadedBytes == 15)
        #expect(next[0].partial == true)
    }

    @Test func thePeakIsTheFastestSecondOfTheRange() {
        // Seconds without the kernel's figure are their own speed.
        #expect(Traffic.peak([point(0, down: 3_000), point(1_000, down: 9_000, up: 400), point(2_000, down: 1_000)]) == (9_000, 400))
        // A minute keeps the fastest second it was built from, not its average.
        var minutes = [point(0, down: 0, interval: minute, partial: true)]
        for (t, down) in [(1_000, 100), (2_000, 6_000), (3_000, 200)] as [(UInt64, UInt64)] {
            minutes = Traffic.accumulate(minutes, point(t, down: down), step: minute, keep: 60 * minute)
        }
        #expect(minutes[0].peakDownloadRate == 6_000)
        // The kernel's figure where it gives one; a point saved before it counted one is at
        // least its average.
        var quarter = point(0, down: 900_000, interval: Traffic.quarterMs)
        #expect(Traffic.peak([quarter]).down == 1_000)
        quarter.peakDownloadRate = 50_000
        #expect(Traffic.peak([quarter]).down == 50_000)
    }

    @Test func startsANewMinuteAndClosesThePreviousOne() {
        let start = [point(0, down: 10, interval: minute, partial: true)]
        let next = Traffic.accumulate(start, point(61_000, down: 7), step: minute, keep: 60 * minute)
        #expect(next.map(\.timeMs) == [0, minute])
        #expect(next[0].partial == false)
        #expect(next[1].downloadedBytes == 7)
        #expect(next[1].intervalMs == minute)
    }

    @Test func keepsEachOutboundsBytesInTheRunningInterval() {
        func second(_ t: UInt64, _ bytes: [String: UInt64]) -> TrafficPoint {
            var p = point(t, down: bytes.values.reduce(0, +))
            p.outbounds = bytes.mapValues { TrafficBytes(downloadedBytes: $0, uploadedBytes: 1) }
            return p
        }
        var points = Traffic.accumulate([], second(1_000, ["a": 10]), step: minute, keep: 60 * minute)
        points = Traffic.accumulate(points, second(2_000, ["a": 5, "direct": 3]), step: minute, keep: 60 * minute)
        #expect(points.count == 1)
        #expect(points[0].outbounds?["a"] == TrafficBytes(downloadedBytes: 15, uploadedBytes: 2))
        #expect(points[0].outbounds?["direct"] == TrafficBytes(downloadedBytes: 3, uploadedBytes: 1))
    }

    @Test func ignoresLateSecondsAndDropsOldPoints() {
        let start = [point(2 * minute, down: 0, interval: minute, partial: true)]
        #expect(Traffic.accumulate(start, point(10_000, down: 1), step: minute, keep: 60 * minute) == start)
        let old = [point(0, down: 1, interval: minute)]
        #expect(Traffic.accumulate(old, point(3 * minute, down: 1), step: minute, keep: 2 * minute).map(\.timeMs) == [3 * minute])
    }

    @Test func keepsTheLastMinuteOfSeconds() {
        var s: [TrafficPoint] = []
        for i in 0..<70 { s = Traffic.appendSecond(s, point(UInt64(i) * 1000, down: 1)) }
        #expect(s.count == 60)
        #expect(s.first?.timeMs == 10_000)
        // Repeated or older seconds are ignored.
        #expect(Traffic.appendSecond(s, point(5_000, down: 1)) == s)
    }

    @Test func addsUpTodayInLocalTime() throws {
        var cal = Calendar(identifier: .gregorian)
        cal.timeZone = try #require(TimeZone(identifier: "Asia/Shanghai"))
        // 2026-11-28 10:20 in Shanghai.
        let now = try #require(cal.date(from: DateComponents(year: 2026, month: 11, day: 28, hour: 10, minute: 20)))
        let midnight = Traffic.localMidnight(now, calendar: cal)
        let q = Traffic.quarterMs
        let quarters = [
            point(midnight - q, down: 999, interval: q),  // yesterday
            point(midnight, down: 100, up: 1, interval: q),
            point(midnight + 4 * q, down: 200, up: 2, interval: q),  // 01:00
            point(midnight + 41 * q, down: 300, up: 3, interval: q, partial: true),  // 10:15, running
        ]
        let total = Traffic.todayTotals(quarters, now: now, calendar: cal)
        #expect(total.down == 600)
        #expect(total.up == 6)
        // Per outbound, from the points that have it.
        var split = quarters
        split[0].outbounds = ["a": TrafficBytes(downloadedBytes: 999, uploadedBytes: 0)]
        split[1].outbounds = ["a": TrafficBytes(downloadedBytes: 90, uploadedBytes: 1), "direct": TrafficBytes(downloadedBytes: 10, uploadedBytes: 0)]
        split[3].outbounds = ["a": TrafficBytes(downloadedBytes: 300, uploadedBytes: 3)]
        let per = Traffic.todayOutbounds(split, now: now, calendar: cal)
        #expect(per["a"] == TrafficBytes(downloadedBytes: 390, uploadedBytes: 4))
        #expect(per["direct"] == TrafficBytes(downloadedBytes: 10, uploadedBytes: 0))
        let hours = Traffic.hourlyToday(quarters, now: now, calendar: cal)
        #expect(hours.count == 3)
        #expect(hours[0].t == midnight)
        #expect(hours[0].down == 100.0 / 3600)
        // The current hour is divided by the 20 minutes it has run.
        #expect(hours[2].down == 300.0 / 1200)
        let slots = Traffic.slots(hours, range: .day, now: now, calendar: cal)
        #expect(slots.count == 24)
        #expect(slots[0] != nil && slots[1] != nil && slots[10] != nil && slots[2] == nil)
    }

    @Test func placesBarsInFixedSlots() {
        let now = Date(timeIntervalSince1970: 1000)  // the last finished second
        let points = [RatePoint(t: 999_000, down: 1, up: 0), RatePoint(t: 990_000, down: 2, up: 0), RatePoint(t: 900_000, down: 3, up: 0)]
        let slots = Traffic.slots(points, range: .minute, now: now)
        #expect(slots.count == 60)
        #expect(slots[59]?.down == 1)
        #expect(slots[50]?.down == 2)
        #expect(slots.compactMap { $0 }.count == 2)  // 99 s before the newest is out of range
        // No second for a while: the bars move along.
        let later = Traffic.slots(points, range: .minute, now: Date(timeIntervalSince1970: 1003))
        #expect(later[59] == nil && later[56]?.down == 1)
        // Minutes stand where their minute is.
        let minutes = [RatePoint(t: 60_000 * 9, down: 1, up: 0), RatePoint(t: 60_000 * 7, down: 2, up: 0)]
        let hour = Traffic.slots(minutes, range: .hour, now: Date(timeIntervalSince1970: 9 * 60 + 40))
        #expect(hour[59]?.down == 1 && hour[57]?.down == 2 && hour[58] == nil)
    }

    @Test func theMinuteChartMovesOnlyWhenThePreviousBarAdvancesOneSlot() {
        let a = RatePoint(t: 1_000, down: 2, up: 0)
        let b = RatePoint(t: 1_997, down: 3, up: 1)
        let c = RatePoint(t: 3_003, down: 5, up: 0)
        #expect(TrafficSlide.between([nil, a, b], [a, b, c]) == .advance)
        #expect(TrafficSlide.between([nil, a, b], [nil, a, b]) == .keep)
        #expect(TrafficSlide.between([a, b, nil], [a, b, c]) == .reset)
        #expect(TrafficSlide.between([nil, a, b], [b, nil, c]) == .reset)
        #expect(TrafficSlide.between([nil, a, b], [nil, nil, a]) == .reset)
    }

    @Test func secondsStampedOffTheSecondFillEverySlot() {
        // The kernel stamps each second when it samples it, here just before the second
        // turns and a few milliseconds late: some stamps fall into the next second.
        let late: [UInt64] = [0, 7, 2, 9, 4, 12, 1, 6]
        let points = (0..<60).map { i in
            RatePoint(t: 1_000_995 + UInt64(i) * 1000 + late[i % late.count], down: Double(i + 1), up: 0)
        }
        let slots = Traffic.slots(points, range: .minute, now: Date(timeIntervalSince1970: 1060))
        #expect(slots.map { $0?.down } == (1...60).map { Double($0) })
    }

    @Test func aRunningMinuteReadFromTheKernelKeepsItsRateAsSecondsComeIn() {
        // Read 5 s into the minute: 5 s at 1000 B/s, the kernel's interval the time run.
        let read = point(0, down: 5000, interval: 5000, partial: true)
        var minutes = [read]
        for s in 5..<30 {
            minutes = Traffic.accumulate(minutes, point(UInt64(s) * 1000, down: 1000), step: minute, keep: 3_600_000)
        }
        // At 30 s: 30 000 bytes over the 30 s run, not over the 5 s it had run when read.
        #expect(Traffic.rate(minutes[0], now: 30_000).down == 1000)
        // Once over, over the whole minute.
        for s in 30..<61 {
            minutes = Traffic.accumulate(minutes, point(UInt64(s) * 1000, down: 1000), step: minute, keep: 3_600_000)
        }
        #expect(minutes[0].partial == false)
        #expect(Traffic.rate(minutes[0], now: 61_000).down == 1000)
    }

}

@Suite struct FormatTests {
    @Test func totalsInDecimalBytes() {
        #expect(Format.bytes(0) == "0 B")
        #expect(Format.bytes(512) == "512 B")
        #expect(Format.bytes(18_400_000_000) == "18.4 GB")
        #expect(Format.bytes(1_270_000_000) == "1.27 GB")
        #expect(Format.bytes(1_000_000) == "1.00 MB")
        // 999.5 KB would round to four digits: the next unit.
        #expect(Format.bytes(999_600) == "1.00 MB")
        #expect(Format.splitBytes(1500) == ("1.50", "KB"))
    }

    @Test func ratesInDecimalBytes() {
        #expect(Format.rate(4_210_000) == "4.21 MB/s")
        #expect(Format.rate(96_000) == "96.0 KB/s")
        #expect(Format.rate(100) == "100 B/s")
        #expect(Format.rate(0) == "0 B/s")
        #expect(Format.rate(1_200_000_000) == "1.20 GB/s")
        #expect(Format.splitRate(4_210_000) == ("4.21", "MB/s"))
    }

    @Test func ratesBelowAMegabyteAreInKilobytes() {
        // Each number in its own unit: never `0.10 MB/s`.
        #expect(Format.rate(100_000) == "100 KB/s")
        #expect(Format.splitRate(999_000) == ("999", "KB/s"))
        #expect(Format.splitRate(999_600) == ("1.00", "MB/s"))
    }

    @Test func latencyHasADecimalBelowTen() {
        #expect(Format.ms(8.44) == "8.4 ms")
        #expect(Format.ms(9.96) == "10 ms")
        #expect(Format.ms(42.4) == "42 ms")
        #expect(Format.ms(0.01) == "<0.1 ms")
        // Whole milliseconds from the kernel get no made-up decimal.
        #expect(Format.ms(UInt64(0)) == "<1 ms")
        #expect(Format.ms(UInt64(8)) == "8 ms")
        // Microseconds when the kernel reports them, whole milliseconds when it does not.
        #expect(Format.ms(us: 8_437, ms: 8) == "8.4 ms")
        #expect(Format.ms(us: 42_612, ms: 42) == "43 ms")
        #expect(Format.ms(us: 9_960, ms: 9) == "10 ms")
        #expect(Format.ms(us: 30, ms: 0) == "<0.1 ms")
        #expect(Format.ms(us: nil, ms: 8) == "8 ms")
        #expect(Format.ms(us: nil, ms: 0) == "<1 ms")
    }

    @Test func modesKeepTheDefault() {
        // Rules rarely name the default mode; it must stay selectable after leaving it.
        let s = ConfigSummary(ruleModes: ["global"])
        #expect(s.modes(current: "global") == ["rule", "global"])
        #expect(ConfigSummary(ruleModes: ["zzz", "direct", "global", "aaa"]).modes(current: "x") == ["rule", "global", "direct", "aaa", "x", "zzz"])
        #expect(ConfigSummary().modes(current: nil) == ["rule"])
    }

    @Test func readsTheConfigurationSummary() {
        let config: JSONValue = .object([
            "nodes": .array([.object(["name": .string("a"), "type": .string("naive")])]),
            "groups": .array([
                .object(["name": .string("g2"), "type": .string("selector")]),
                .object(["name": .string("g1")]),
            ]),
            "rules": .array([
                .object(["mode": .string("global")]),
                .object(["all": .array([.object(["mode": .array([.string("direct")])])])]),
                .object(["not": .object(["mode": .string("work")])]),
            ]),
        ])
        let device: JSONValue = .object([
            "proxy": .object(["port": .number(7488)]),
            "inbounds": .array([.object(["name": .string("lan"), "type": .string("http")]), .object(["name": .string("d"), "type": .string("dns")])]),
        ])
        let s = ConfigSummary(config: config, device: device, catalog: Catalog(schema: SampleKernel.schema))
        #expect(s.groups == ["g2", "g1"])
        #expect(s.proxyInbounds == ["proxy", "lan"])
        #expect(s.types["a"] == "naive" && s.roles["a"] == .node && s.roles["g1"] == .group)
        #expect(s.ruleModes == ["global", "direct", "work"])
    }
}

@Suite struct LatencyTests {
    func result(
        _ ms: UInt64?, _ error: LatencyErrorKind? = nil, status: UInt16? = nil, unified: UInt64? = nil,
        segments: LatencySegments? = nil
    ) -> LatencyResult {
        LatencyResult(
            coldMs: ms, error: error.map { LatencyError(kind: $0, message: "m") }, outbound: "x", segments: segments,
            status: status, testedAtMs: 0, unifiedMs: unified, url: "u")
    }

    @Test func latencyThresholds() {
        #expect(LatencyTone(nil) == .none)
        #expect(LatencyTone(result(0)) == .fast)
        #expect(LatencyTone(result(149)) == .fast)
        #expect(LatencyTone(result(299)) == .fast)
        #expect(LatencyTone(result(300)) == .usable)
        #expect(LatencyTone(result(799)) == .usable)
        #expect(LatencyTone(result(800)) == .slow)
        #expect(LatencyTone(result(nil, .timeout)) == .slow)
        // The unified figure decides when there is one.
        #expect(LatencyTone(result(400, unified: 120)) == .fast)
    }

    @Test func groupFiltersAsTheKernel() {
        let names = ["香港 01", "HK 02", "日本 01", "剩余流量 10G"]
        #expect(GroupFilter.passing(names, include: "香港|HK", exclude: "") == ["香港 01", "HK 02"])
        #expect(GroupFilter.passing(names, include: "", exclude: "剩余") == ["香港 01", "HK 02", "日本 01"])
        #expect(GroupFilter.passing(names, include: "(", exclude: "") == nil)
    }

    @Test func namePatternsKeepPickedNames() {
        let p = NamePattern(custom: "香港|HK", names: ["a.b (1)", "c|d"])
        #expect(NamePattern(p.pattern) == p)
        #expect(NamePattern("香港") == NamePattern(custom: "香港"))
        #expect(NamePattern("^(?:x)$") == NamePattern(names: ["x"]))
        #expect(GroupFilter.passing(["a.b (1)", "axb (1)", "c|d", "香港 1"], include: p.pattern, exclude: "") == ["a.b (1)", "c|d", "香港 1"])
    }

    @Test func pickingSourceNodesOneAtATime() {
        let all: [String: [String]] = ["a": ["香港 1", "香港 2", "日本 1"], "b": ["美国 1", "美国 2"]]
        var g = GroupPick(sources: [], include: "", exclude: "") { all[$0] ?? [] }
        g.toggle("a", "日本 1")
        #expect(g.sources == ["a"] && g.passing("a") == ["日本 1"] && g.state("a") == .some)
        g.toggle("a", "香港 1")
        #expect(g.passing("a") == ["香港 1", "日本 1"])
        // A second source taken whole: the first keeps its picks.
        g.toggle("b")
        #expect(g.passing("a") == ["香港 1", "日本 1"] && g.state("b") == .all && g.include.isEmpty)
        g.toggle("b", "美国 2")
        #expect(g.passing("b") == ["美国 1"])
        g.toggle("a")
        #expect(g.state("a") == .all && g.passing("b") == ["美国 1"])
        g.toggle("a")
        #expect(g.sources == ["b"] && g.exclude.names == ["美国 2"])
        g.toggle("b", "美国 1")
        #expect(g.sources.isEmpty && g.include.isEmpty && g.exclude.isEmpty)
        // A written pattern stays; picks go beside it.
        var h = GroupPick(sources: ["a"], include: "香港", exclude: "") { all[$0] ?? [] }
        h.toggle("a", "日本 1")
        #expect(h.include.custom == "香港" && h.state("a") == .all)
        h.toggle("a", "香港 2")
        #expect(h.passing("a") == ["香港 1", "日本 1"])
    }

    @Test func nodeMarksAndOrders() {
        let lat: [String: LatencyResult] = ["a": result(300), "b": result(90), "c": result(nil, .timeout)]
        let tags = ["c", "a", "d", "b"]
        #expect(NodeMarks.arrange(tags, search: "", order: .latency) { lat[$0] } == ["b", "a", "c", "d"])
        #expect(NodeMarks.arrange(tags, search: "", order: .name) { lat[$0] } == ["a", "b", "c", "d"])
        #expect(NodeMarks.arrange(["HK 01", "JP 01", "hk 02"], search: "hk", order: .config) { _ in nil } == ["HK 01", "hk 02"])
    }

    @Test func texts() {
        #expect(LatencyText.short(nil) == "—")
        #expect(LatencyText.short(result(0)) == "<1 ms")
        #expect(LatencyText.short(result(86)) == "86 ms")
        #expect(LatencyText.short(result(213, unified: 71)) == "71 ms")
        #expect(LatencyText.short(result(nil, .connect)) == "连不上")
        #expect(LatencyText.short(result(nil, .status, status: 503)) == "状态码 503")
    }

    @Test func microsecondsGiveADecimalBelowTen() {
        var r = result(26, unified: 8)
        r.unifiedUs = 8_437
        r.coldUs = 26_380
        r.segments = LatencySegments(connectMs: 17, connectUs: 17_204, handshakeMs: 0, handshakeUs: 0, requestMs: 8, requestUs: 8_437, resolveMs: 0, resolveUs: 412)
        #expect(LatencyText.short(r) == "8.4 ms")
        #expect(LatencyText.figure(r) == "8.4" && LatencyText.value(r) == 8.437)
        #expect(LatencyText.figures(r) == "统一延迟 8.4 ms · 新建连接 26 ms")
        #expect(LatencyText.stages(r) == "解析 0.4 · 连接 17 · 握手 0 · 请求 8.4 ms")
        // The colour still goes by whole milliseconds.
        #expect(LatencyTone(r) == .fast)
        // A result recorded before: whole milliseconds as they are.
        #expect(LatencyText.short(result(26, unified: 8)) == "8 ms")
        #expect(LatencyText.figure(result(0)) == "<1")
    }

    @Test func detailsHaveBothFiguresAndTheStages() {
        let r = result(
            213, status: 204, unified: 71,
            segments: LatencySegments(connectMs: 140, handshakeMs: 0, requestMs: 69, resolveMs: 4))
        #expect(LatencyText.figures(r) == "统一延迟 71 ms · 新建连接 213 ms")
        #expect(LatencyText.stages(r) == "解析 4 · 连接 140 · 握手 0 · 请求 69 ms")
        #expect(LatencyText.figures(result(213)) == "新建连接 213 ms（第二个请求没有成功，没有统一延迟）")
        #expect(LatencyText.stages(result(213)) == nil)
        let lines = LatencyText.detail(r, now: Date(timeIntervalSince1970: 60)).split(separator: "\n")
        #expect(lines.count == 4)
        #expect(lines[1] == "统一延迟 71 ms · 新建连接 213 ms")
        #expect(lines[2] == "新建连接各段：解析 4 · 连接 140 · 握手 0 · 请求 69 ms")
        #expect(lines[3] == "u，状态码 204")
    }
}

@Suite struct TailscaleMergeTests {
    func peer(_ id: String, _ name: String, online: Bool = true) -> TailscalePeer {
        TailscalePeer(addresses: [], exitNode: false, hostname: name, id: id, name: name, online: online, path: .direct, subnetsAccepted: false)
    }

    @Test func mergesPeerChangesByID() {
        let base = TailscaleMerge.apply(
            TailscaleStatusUpdate(complete: true, name: "ts", peers: [peer("1", "a"), peer("2", "b"), peer("3", "c")], state: .running),
            to: nil)
        #expect(base.peers.map(\.name) == ["a", "b", "c"])
        // A renamed peer keeps its id; a removed one leaves; a new one joins in name order.
        let next = TailscaleMerge.apply(
            TailscaleStatusUpdate(name: "ts", peers: [peer("2", "bb", online: false), peer("4", "aa")], removed: ["3"], state: .running),
            to: base)
        #expect(next.peers.map(\.id) == ["1", "4", "2"])
        #expect(next.peers.first { $0.id == "2" }?.online == false)
        #expect(next.onlinePeers == 2)
        // Top-level fields are taken as they come.
        let login = TailscaleMerge.apply(TailscaleStatusUpdate(loginUrl: "https://x", name: "ts", state: .needsLogin), to: next)
        #expect(login.state == .needsLogin && login.loginUrl == "https://x" && login.peers.count == 3)
        let mapped = TailscaleMerge.apply(
            TailscaleStatusUpdate(
                configuredExitNode: "office", name: "ts",
                portMapping: TailscalePortMapping(natPmp: true, pcp: false, protocol: "nat-pmp", upnp: false), state: .running),
            to: next)
        #expect(mapped.configuredExitNode == "office" && mapped.portMapping?.protocol == "nat-pmp")
        // A complete event replaces the list.
        let restarted = TailscaleMerge.apply(TailscaleStatusUpdate(complete: true, name: "ts", peers: [], state: .starting), to: login)
        #expect(restarted.peers.isEmpty)
    }
}
