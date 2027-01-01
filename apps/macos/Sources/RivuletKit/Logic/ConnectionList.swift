import Foundation
import RivuletControl

/// The connections in one list: what is moving data now at the top, then what ended or was
/// refused in the last 15 minutes.
public enum ConnectionList {
    /// How long ended and refused connections stay in the table.
    public static let windowMs: UInt64 = 15 * 60_000
    /// The most ended and refused ones kept.
    public static let keepFinished = 2000

    /// Active ones first, the busiest at the top by `score` (idle ones newest first), then
    /// the ended and refused ones, the latest end first.
    public static func order(_ rows: [FlowRow], score: (FlowRow) -> Double) -> [FlowRow] {
        let active = rows.filter { $0.kind == .active }
        let finished = rows.filter { $0.kind != .active }
        return orderActive(active, score: score) + orderFinished(finished)
    }

    static func orderActive(_ rows: [FlowRow], score: (FlowRow) -> Double) -> [FlowRow] {
        let scored = rows.map { ($0, score($0)) }
        return scored.sorted { a, b in
            if a.1 != b.1 { return a.1 > b.1 }
            if a.0.startedMs != b.0.startedMs { return a.0.startedMs > b.0.startedMs }
            return a.0.id > b.0.id
        }
        .map(\.0)
    }

    static func orderFinished(_ rows: [FlowRow]) -> [FlowRow] {
        rows.sorted { a, b in
            let x = a.endedMs ?? a.startedMs
            let y = b.endedMs ?? b.startedMs
            return x != y ? x > y : a.id > b.id
        }
    }

    /// What the filter menu narrows to besides the way out (`RouteFilter`).
    public struct Filter: Equatable, Sendable {
        public var onlyActive = false
        public var onlyFailed = false

        public init(onlyActive: Bool = false, onlyFailed: Bool = false) {
            self.onlyActive = onlyActive
            self.onlyFailed = onlyFailed
        }

        public var isEmpty: Bool { self == Filter() }

        public func admits(_ r: FlowRow) -> Bool {
            if onlyActive && r.kind != .active { return false }
            if onlyFailed && r.failure == nil { return false }
            return true
        }
    }

    /// The stage a connection failed in, named: `等节点连网站`.
    public static func stageName(_ s: TimingStage) -> String {
        switch s {
        case .resolve: TextTable.text(.stage, "resolve")
        case .connect: TextTable.text(.stage, "connect")
        case .tls: L("TLS 握手")
        case .confirm: L("等节点连网站")
        case .transfer: L("传数据")
        case .unknown(let v): v
        }
    }

}

extension FlowRecord {
    init(_ row: FlowRow) {
        self.init(id: row.id, generation: row.generation, started: row.startedMs, network: row.networkId,
                  inbound: row.inbound, destination: row.destination, source: row.source,
                  transport: row.network, refusal: row.kind == .rejected ? row.reason : nil,
                  // Another try of the same leaves it the one it was.
                  domain: row.domain, ended: row.repeated != nil ? nil : row.endedMs)
    }

    func matches(_ row: FlowRow) -> Bool {
        self == FlowRecord(row) || (row.kind == .ended && self == row.record)
    }
}
