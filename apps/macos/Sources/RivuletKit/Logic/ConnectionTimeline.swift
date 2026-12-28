import Foundation
import RivuletControl

/// Connections over a stretch of time.
package enum ConnectionTimeline {
    /// The rows of one moment, which a paused list keeps.
    package struct Frame: Sendable {
        package let end: UInt64
        package let network: String?
        package let rows: [FlowRow]
        package let incomplete: Bool

        package init(end: UInt64, network: String?, rows: [FlowRow], incomplete: Bool) {
            self.end = end
            self.network = network
            self.rows = FlowRow.joined(rows)
            self.incomplete = incomplete
        }
    }

    /// A refusal is a point event. A connection that crossed the selection is
    /// visible even if it started earlier. Count its failure only at the end.
    package static func overlaps(_ row: FlowRow, _ span: Range<UInt64>) -> Bool {
        guard !span.isEmpty else { return false }
        if row.kind == .rejected { return span.contains(row.endedMs ?? row.startedMs) }
        return row.startedMs < span.upperBound && (row.endedMs.map { $0 >= span.lowerBound } ?? (row.kind == .active))
    }
}
