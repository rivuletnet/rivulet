import Foundation
import RivuletControl
import Testing

@testable import RivuletKit

@Suite struct ConnectionTimelineTests {
    private typealias Timeline = ConnectionTimeline
    private typealias Row = InsightConnectionsTests

    @Test func aConnectionShowsInEveryPeriodItWasOpenIn() {
        let ended = Row.row(id: 1, state: "closed", started: 500, extra: #""ended_ms": 3000"#)
        #expect(Timeline.overlaps(ended, 1_000..<3_000) && Timeline.overlaps(ended, 3_000..<3_500) && !Timeline.overlaps(ended, 3_001..<3_500))
    }

    @Test func aRefusalIsOneMoment() {
        var refused = Row.row(id: 1, started: 1_000)
        refused.kind = .rejected
        refused.endedMs = 2_000
        #expect(!Timeline.overlaps(refused, 1_000..<2_000))
        #expect(Timeline.overlaps(refused, 2_000..<3_000))
    }
}

@Suite struct TrackImpactTests {
    private typealias Fixture = InsightConnectionsTests

    @Test func previewMatchesRecordedGroupChainAndOnlyCountsNewAdmissions() {
        let a = Fixture.row(id: 1, host: "stream.test", outbound: "tokyo")
        var b = Fixture.row(id: 2, app: "Safari", host: "stream.test", outbound: "hk")
        b.selectors = []
        var c = Fixture.row(id: 3, app: "Mail", host: "other.test", outbound: "tokyo")
        c.selectors.insert(SelectorChoice(group: "outer", member: "proxy"), at: 0)
        var d = Fixture.row(id: 4, host: "other.test", outbound: "tokyo")
        d.selectors = []
        let rows = [a, b, c, d, Fixture.row(id: 5, host: "stream.test", started: 99),
                    Fixture.row(id: 6, host: "stream.test", state: "rejected")]
        let host = TrackImpact(rows: rows, bounds: 100..<2000, anchor: a, group: nil, destination: "hk")
        #expect(host.matches == 2 && host.different == 1 && host.sources == 1)
        let group = TrackImpact(rows: rows, bounds: 100..<2000, anchor: a, group: "proxy", destination: "hk")
        #expect(group.matches == 2 && group.different == 2 && group.sources == 2)
        #expect(Set(group.entries.map(\.row.id)) == [a.id, c.id])
    }
}
