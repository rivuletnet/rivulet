import Foundation
import RivuletControl

/// Counterfactual for observed admissions only. A selector is matched by
/// membership in the recorded chain, never by sharing a downstream node.
package struct TrackImpact {
    package struct Key: Hashable {
        let source, host, exit: String
    }
    package struct Entry: Identifiable {
        package let id: Key
        package let row: FlowRow
        package var count: Int = 0
        package var different: Int = 0
    }
    package let entries: [Entry]
    package let matches: Int
    package let different: Int
    package let sources: Int

    package init(rows: [FlowRow], bounds: Range<UInt64>, anchor: FlowRow, group: String?, destination: String?) {
        var map: [Key: Entry] = [:]
        for row in rows where row.kind != .rejected && bounds.contains(row.startedMs) && !row.outbound.isEmpty {
            if let group {
                guard row.selectors.contains(where: { $0.group == group }) else { continue }
            } else {
                guard !anchor.host.isEmpty, row.host.caseInsensitiveCompare(anchor.host) == .orderedSame else { continue }
            }
            let origin = row.poolOrigin
            let key = Key(source: origin.kind.rawValue + ":" + origin.key, host: row.host.lowercased(), exit: row.outbound)
            var entry = map[key] ?? Entry(id: key, row: row)
            entry.count += 1
            if let destination, row.outbound != destination { entry.different += 1 }
            map[key] = entry
        }
        entries = map.values.sorted {
            if $0.different != $1.different { return $0.different > $1.different }
            if $0.count != $1.count { return $0.count > $1.count }
            return ($0.id.source, $0.id.host, $0.id.exit) < ($1.id.source, $1.id.host, $1.id.exit)
        }
        matches = entries.reduce(0) { $0 + $1.count }
        different = entries.reduce(0) { $0 + $1.different }
        sources = Set(entries.filter { destination == nil || $0.different > 0 }.map(\.id.source)).count
    }
}
