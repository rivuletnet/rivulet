import Foundation
import RivuletControl
import Testing

@testable import RivuletKit
@testable import RivuletUI

@Suite struct TrafficMinuteTests {
    @Test func peaksFollowVisibleSlotsEvenWithMissingMinutes() {
        let now = Date(timeIntervalSince1970: 3600)
        var points = (0...60).map { point(UInt64($0) * Traffic.minuteMs, down: 600, interval: Traffic.minuteMs) }
        points[0].peakDownloadRate = 999
        points[1].peakDownloadRate = 400
        points[60].peakUploadRate = 100
        #expect(Traffic.hourPeak(points, now: now).down == 400)
        #expect(Traffic.hourPeak(points, now: now).up == 100)
        #expect(Traffic.hourPeak([points[0], points[60]], now: now).down == 10)
        #expect(Traffic.hourPeak(points, now: now.addingTimeInterval(3600)).up == 0)
    }

    @Test(arguments: [Traffic.minuteMs, Traffic.quarterMs])
    func lastSampledMillisecondSelectsBucket(step: UInt64) {
        let before = Traffic.accumulate([], point(step - 1000, down: 42), step: step, keep: step)
        let after = Traffic.accumulate(before, point(step - 109, down: 64), step: step, keep: step)
        #expect(after.map(\.timeMs) == [0, step])
        #expect(after.map(\.downloadedBytes) == [42, 64])
        #expect(after.map(\.partial) == [false, true])
    }

    @Test func rankingsReconcileBothDirectionsAndPreserveConnections() throws {
        var sample = point(60_000, down: 100, up: 65, interval: 60_000)
        sample.outbounds = ["direct": TrafficBytes(downloadedBytes: 97, uploadedBytes: 64)]
        let items = [
            TrafficContribution(app: "A", downloadedBytes: 31, generation: 1, id: 42, service: "X", startedMs: 20, uploadedBytes: 1),
            TrafficContribution(app: "A", downloadedBytes: 32, generation: 1, id: 43, startedMs: 61_000, uploadedBytes: 2),
            TrafficContribution(downloadedBytes: 35, generation: 1, id: 44, service: "X", startedMs: 61_005, uploadedBytes: 59),
        ]
        let minute = TrafficMinute(flows: items, other: TrafficBytes(downloadedBytes: 2, uploadedBytes: 3), point: sample)
        let snapshot = try #require(TrafficBreakdown(minute, at: sample.timeMs))
        for dimension in TrafficBreakdown.Dimension.allCases {
            let rows = snapshot.rows(dimension, byUpload: false)
            #expect(rows.reduce(0) { $0 + $1.bytes.downloadedBytes } == 100)
            #expect(rows.reduce(0) { $0 + $1.bytes.uploadedBytes } == 65)
            #expect(rows.contains { $0.id == .other && $0.flows.isEmpty })
        }
        #expect(snapshot.rows(.app, byUpload: false).first?.flows == Array(items.prefix(2)))
        #expect(snapshot.rows(.app, byUpload: true).first?.id == .unknown)
        #expect(snapshot.rows(.service, byUpload: true).first?.flows == [items[0], items[2]])
        #expect(TrafficBreakdown(minute, at: sample.timeMs + 60_000) == nil)
    }

    @Test func sitesOfAMinuteGoByTheirNames() throws {
        let zero = TrafficBytes(downloadedBytes: 0, uploadedBytes: 0)
        let items = ["example.org", "example.net"].enumerated().map { i, site in
            TrafficContribution(app: "A", downloadedBytes: 5, generation: 1, id: UInt64(i), service: site, startedMs: 1, uploadedBytes: 0)
        }
        let minute = TrafficMinute(flows: items, other: zero, point: point(60_000, down: 10, up: 0, interval: 60_000), siteNames: ["example.org": "Example"])
        let all = try #require(TrafficBreakdown(minute, at: 60_000))
        let app = try #require(all.rows(.app, byUpload: false).first.flatMap(all.restricted))
        for data in [all, app] {
            #expect(["example.org", "example.net", "old"].map(data.site) == ["Example", "example.net", "old（旧分类）"])
        }
    }

    @Test func aPeakAndAnExpiredLiveReadingNeverBecomeMinuteTotals() throws {
        let p = point(60_000, down: 9000, up: 4000, interval: 60_000)
        let row = TrafficContribution(app: "A", downloadedBytes: 400, generation: 2, id: 21, networkId: "home",
            outbound: "tokyo", service: "video", startedMs: 5, uploadedBytes: 100)
        let slice = TrafficSlice(flows: [row], intervalMs: 500, timeMs: 60_000, total: TrafficBytes(downloadedBytes: 500, uploadedBytes: 100))
        let reply = TrafficMinute(downloadPeak: slice, flows: [], latest: slice, other: TrafficBytes(downloadedBytes: 9000, uploadedBytes: 4000), point: p)
        #expect(TrafficBreakdown(reply, at: 60_000, period: .live, now: 64_000) == nil)
        #expect(TrafficBreakdown(reply, at: 60_000, period: .upload) == nil)
        let peak = try #require(TrafficBreakdown(reply, at: 60_000, period: .download))
        #expect(peak.amount(500) == Format.rate(1000))
        for dimension in TrafficBreakdown.Dimension.allCases {
            let rows = peak.rows(dimension, byUpload: false)
            #expect(rows.first?.flows == [row])
            #expect(rows.reduce(0) { $0 + $1.bytes.downloadedBytes } == 500)
        }
        #expect(peak.rows(.network, byUpload: false).first?.id == .name("home"))
        #expect(peak.rows(.outbound, byUpload: false).first?.id == .name("tokyo"))
    }

    @Test func missingLegacyAndIdleMinutesAreDistinct() async throws {
        let sample = SampleKernel()
        let idle = point(60_000, down: 0, interval: 60_000)
        let expired = try await TrafficBreakdown.read(idle, from: sample)
        #expect(expired == nil)
        let zero = TrafficBytes(downloadedBytes: 0, uploadedBytes: 0)
        sample.respond(Methods.trafficMinute.name, with: TrafficMinute(flows: [], other: zero, point: idle))
        let empty = try await TrafficBreakdown.read(idle, from: sample)
        #expect(empty?.rows(.app, byUpload: false).isEmpty == true)
        sample.respond(Methods.trafficMinute.name, with: "unsupported")
        var old = point(0, down: 100, interval: 60_000)
        old.outbounds = ["direct": TrafficBytes(downloadedBytes: 100, uploadedBytes: 0)]
        let fallback = try await TrafficBreakdown.read(old, from: sample)
        #expect(fallback?.legacy == true)
        #expect(fallback?.rows(.outbound, byUpload: false).first?.id == .name("direct"))
        #expect(fallback?.flows.isEmpty == true)
    }

    @Test func connectionMayHaveEndedButMustMatchOriginalIdentity() async throws {
        let sample = SampleKernel()
        let flow = try #require(sample.response("flows.list.closed", as: FlowList.self)?.flows.first)
        let time = try #require(flow.endedMs) / Traffic.minuteMs * Traffic.minuteMs
        let data = TrafficBreakdown(legacy: point(time, down: 10, interval: Traffic.minuteMs))
        var item = TrafficContribution(downloadedBytes: 10, generation: flow.generation, id: flow.id, startedMs: flow.startedMs, uploadedBytes: 0)
        let found = try await data.flow(item, from: sample)
        #expect(found?.id == flow.id)
        item.generation += 1
        let reused = try await data.flow(item, from: sample)
        #expect(reused == nil)
        item.generation = flow.generation
        item.startedMs += 1
        let shifted = try await data.flow(item, from: sample)
        #expect(shifted == nil)
    }
}
