import Foundation
import RivuletControl
import Testing

@testable import RivuletKit
@testable import RivuletViews

/// An app that goes on trying QUIC does not fill the list with its tries.
@MainActor @Suite struct FallbacksTests {
    /// The cases that every client keeps to.
    @Test func triesOfOneAppForOneNameAreOneConnection() throws {
        let file = ConclusionsFixtureTests.root.appendingPathComponent("apps/cases/fallbacks.json")
        let whole = try #require(try JSONSerialization.jsonObject(with: Data(contentsOf: file)) as? [String: Any])
        let flow = try #require(whole["flow"] as? [String: Any]), cases = try #require(whole["cases"] as? [[String: Any]])
        #expect(!cases.isEmpty)
        for item in cases {
            let name = try #require(item["name"] as? String)
            let rows = try #require(item["rows"] as? [[String: Any]]).map { over in
                let json = flow.merging(over) { _, new in new }.filter { !($0.value is NSNull) }
                return FlowRow(flow: try JSONDecoder().decode(Flow.self, from: JSONSerialization.data(withJSONObject: json)))
            }
            let shown = try #require(item["shown"] as? [[String: Any]])
            let joined = FlowRow.joined(rows)
            #expect(joined.map { $0.tries.isEmpty ? [$0.id] : $0.tries.map(\.id) } == shown.map { $0["rows"] as? [UInt64] }, "\(name)")
            #expect(joined.map(\.poolOrigin.key) == shown.map { $0["app"] as? String }, "\(name)")
        }
    }

    /// One in the list and in the numbers around it, with all of its tries in its details.
    @Test func theListCountsThemOnce() throws {
        func refused(_ id: UInt64, at ms: UInt64) -> FlowRow {
            InsightConnectionsTests.row(id: id, app: "browser", host: "a.test", outbound: "node", state: "rejected", started: ms, extra: """
                "ended_ms": \(ms), "rejection": {"reason": "", "cause": "observation", "code": "route.quic_unreachable", "method": "default"}
                """)
        }
        let rows = [refused(1, at: 1_000), InsightConnectionsTests.row(id: 2, app: "browser", host: "a.test", started: 1_100),
                    refused(3, at: 1_300), refused(4, at: 90_000)]
        let store = KernelStore(connection: SampleKernel())
        let model = FlowGroupsModel(store: store, flows: ConnectionsModel(store: store))
        let state = LinkInvestigation()
        // Of the last minute only the last try.
        state.period = .minute
        let frame = ConnectionTimeline.Frame(end: 100_000, network: nil, rows: rows, incomplete: false)
        let pool = LinkPool(frame: frame, model: model, state: state)
        #expect(pool.visible.map(\.row.id) == [2, 1])
        #expect(pool.totals[.all] == 2 && pool.groups.map(\.count) == [2])
        let run = try #require(pool.visible.last?.row)
        #expect(run.fallback == "改走 TCP ×3" && (run.startedMs, run.endedMs) == (1_000, 90_000))
        #expect(run.tries.map(\.atMs) == [1_000, 1_300, 90_000])
        #expect(SubjectLive(frame.rows, of: .source("app", "browser"), in: 0..<100_000, isDirect: { _ in false }).total == 2)
        // Another try leaves the row the one it was.
        let later = FlowRow.joined(rows + [refused(5, at: 95_000)])
        #expect(later.first?.count == 4 && later.first?.record == run.record)
    }

    /// A counter that never gets through is one failure, however often its app tries.
    @Test func failuresAlikeAreCountedOnce() throws {
        let rows = (1...101).map { id in
            InsightConnectionsTests.row(id: id, app: "browser", host: "a.test", outbound: "node", state: "closed", started: id * 1_000, extra: """
                "ended_ms": \(id * 1_000 + 100), "timing": {"failed_stage": "confirm"},
                "end": {"reason": "error", "code": "flow.relay_failed", "params": {"side": "download", "peer": "remote", "io_kind": "connection reset"}}
                """)
        }
        let store = KernelStore(connection: SampleKernel())
        let model = FlowGroupsModel(store: store, flows: ConnectionsModel(store: store))
        let pool = LinkPool(frame: ConnectionTimeline.Frame(end: 102_000, network: nil, rows: rows, incomplete: false), model: model, state: LinkInvestigation())
        #expect(pool.totals[.failed] == 1 && pool.totals[.all] == 1)
        let one = try #require(pool.visible.first?.row)
        #expect(one.times == "×101" && one.record == FlowRow.joined(Array(rows.prefix(2))).first?.record)
        let fields = LinkFacts(.init(trace: LinkTrace(one), at: 0), comparison: nil, network: { $0 }).sections.flatMap(\.fields)
        guard case .text(let tries) = fields.first(where: { $0.title == "失败" })?.value else { Issue.record("no tries"); return }
        #expect(tries.hasSuffix("×101") && !fields.contains { $0.title == "耗时" || $0.title == "改走 TCP" })
    }
}
