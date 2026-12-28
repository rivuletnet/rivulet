import Foundation
import RivuletControl

/// An app whose QUIC was refused for it to go on over TCP tries again, for the same name and
/// for others, and none of the tries is a connection to anyone but the kernel. One that cannot
/// get through tries again as well. The tries of one app for one name are one connection to
/// the reader, listed where the first one was. The cases every client keeps to are in
/// `apps/cases/fallbacks.json`.
extension FlowRow {
    /// One of the tries of a row that stands for several.
    package struct Try: Equatable, Sendable {
        package let id: UInt64
        package let atMs: UInt64
        /// The app's own; the same again is the same packet sent again.
        package let port: String
    }

    /// `改走 TCP`, and how many times it was made to.
    package var fallback: String {
        count > 1 ? "\(InsightConnections.fallback) \(times)" : InsightConnections.fallback
    }

    /// `×7`.
    package var times: String { "×\(count)" }

    /// What tells the tries of one kind from those of another; nil for one that is no such try.
    var repeated: String? {
        if fellBack { return "" }
        return InsightConnections.failed(self) ? "\(endCode?.rawValue ?? "")/\(timing?.failedStage?.rawValue ?? "")" : nil
    }

    /// The rows with the tries of one app for one name that came to the same in one row.
    package static func joined(_ rows: [FlowRow]) -> [FlowRow] {
        let tries = rows.filter { $0.repeated != nil }
        guard tries.count > 1 else { return rows }
        var runs: [Run] = [], byName: [String: [Int]] = [:]
        for row in tries.sorted(by: { ($0.startedMs, $0.id) < ($1.startedMs, $1.id) }) {
            let name = row.host.lowercased() + "\0" + (row.port ?? "") + "\0" + (row.repeated ?? "")
            // The latest one it can be of.
            if let i = byName[name]?.last(where: { runs[$0].takes(row) }) {
                runs[i].add(row)
            } else {
                byName[name, default: []].append(runs.count)
                runs.append(Run(row))
            }
        }
        var joined = Dictionary(runs.map { ($0.rows[0].record, $0.row) }, uniquingKeysWith: { first, _ in first })
        return rows.compactMap { $0.repeated != nil ? joined.removeValue(forKey: $0.record) : $0 }
    }

    private struct Run {
        var rows: [FlowRow]
        private var app: String?, exit: String?, network: String?

        init(_ row: FlowRow) {
            rows = [row]
            (app, exit, network) = Self.marks(row)
        }

        /// What the kernel does not say of one, or not yet, does not tell it from the others.
        func takes(_ row: FlowRow) -> Bool {
            let other = Self.marks(row)
            func same(_ a: String?, _ b: String?) -> Bool { a == nil || b == nil || a == b }
            return same(app, other.app) && same(exit, other.exit) && same(network, other.network)
        }

        mutating func add(_ row: FlowRow) {
            let other = Self.marks(row)
            rows.append(row)
            app = app ?? other.app
            exit = exit ?? other.exit
            network = network ?? other.network
        }

        private static func marks(_ row: FlowRow) -> (app: String?, exit: String?, network: String?) {
            let from = row.poolOrigin
            return (from.kind == .system && from.key == "unknown" ? nil : "\(from.kind.rawValue)/\(from.key)",
                    row.outbound.isEmpty ? nil : row.outbound, row.networkId)
        }

        /// The first that says the most, from the first try to the last.
        var row: FlowRow {
            guard rows.count > 1 else { return rows[0] }
            func said(_ row: FlowRow) -> Int {
                let marks = Self.marks(row)
                return [marks.app, marks.exit, marks.network].count { $0 != nil }
            }
            let most = rows.map(said).max()
            var out = rows.first { said($0) == most } ?? rows[0]
            out.startedMs = rows[0].startedMs
            out.endedMs = rows.map { $0.endedMs ?? $0.startedMs }.max()
            out.count = rows.count
            out.tries = rows.map { Try(id: $0.id, atMs: $0.startedMs, port: HostPort.split($0.source).port ?? "") }
            return out
        }
    }
}
