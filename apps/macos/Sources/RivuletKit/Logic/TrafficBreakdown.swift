import Foundation
import RivuletControl

/// A single minute, frozen when opened. Rankings and connection rows must use the
/// minute's deltas, even if a flow started earlier or is still running.
package struct TrafficBreakdown: Sendable {
    package enum Period: Hashable, CaseIterable, Sendable {
        case live, minute, download, upload

        package var title: String {
            switch self {
            case .live: L("实时")
            case .minute: L("分钟累计")
            case .download: L("下载峰值")
            case .upload: L("上传峰值")
            }
        }
    }
    package enum Dimension: String, CaseIterable, Sendable {
        case service, app, outbound, network

        package var title: String {
            switch self {
            case .service: L("域名")
            case .app: TextTable.text(.objectKind, "app")
            case .outbound: L("出口")
            case .network: TextTable.text(.objectKind, "network")
            }
        }
    }

    package struct Row: Identifiable, Sendable {
        package enum Key: Hashable, Sendable { case name(String), unknown, other }
        package let id: Key
        package let bytes: TrafficBytes
        package let flows: [TrafficContribution]

        /// The domain of a row that may show a site's name instead.
        package func domain(_ dimension: Dimension) -> String? {
            if case .name(let name) = id, dimension == .service { name } else { nil }
        }
    }

    package let point: TrafficPoint
    package let flows: [TrafficContribution]
    let other: TrafficBytes
    package let legacy: Bool
    package let period: Period
    /// What the sites of the flows call themselves, by their `service`.
    private let siteNames: [String: String]

    package init?(_ minute: TrafficMinute, at time: UInt64, period: Period = .minute, now: UInt64 = 0) {
        guard let point = minute.point, point.timeMs == time else { return nil }
        legacy = false
        self.period = period
        siteNames = minute.siteNames ?? [:]
        let slice: TrafficSlice?
        switch period {
        case .live: slice = minute.latest
        case .download: slice = minute.downloadPeak
        case .upload: slice = minute.uploadPeak
        case .minute:
            self.point = point
            flows = minute.flows
            other = minute.other
            return
        }
        guard let slice, slice.intervalMs > 0 else { return nil }
        let end = slice.timeMs &+ slice.intervalMs
        guard end > time, end - time <= 60_000 else { return nil }
        if period == .live && (end > now + 1000 || now > end + 3000) { return nil }
        self.point = TrafficPoint(downloadedBytes: slice.total.downloadedBytes, intervalMs: slice.intervalMs,
            timeMs: slice.timeMs, uploadedBytes: slice.total.uploadedBytes)
        flows = slice.flows
        other = flows.reduce(slice.total) {
            TrafficBytes(downloadedBytes: $0.downloadedBytes - min($0.downloadedBytes, $1.downloadedBytes),
                uploadedBytes: $0.uploadedBytes - min($0.uploadedBytes, $1.uploadedBytes))
        }
    }

    package init(legacy point: TrafficPoint) {
        period = .minute
        siteNames = [:]
        self.point = point
        flows = []
        other = TrafficBytes(downloadedBytes: point.downloadedBytes, uploadedBytes: point.uploadedBytes)
        legacy = true
    }

    package static func read(_ point: TrafficPoint, from connection: any KernelConnection) async throws -> Self? {
        do {
            let minute = try await connection.call(Methods.trafficMinute, TrafficMinuteQuery(timeMs: point.timeMs))
            return Self(minute, at: point.timeMs)
        } catch let e as RpcError where e.code == -32601 || e.code == ErrorCode.unsupported {
            return Self(legacy: point)
        }
    }

    /// Only retained contributions can be regrouped. In particular, the
    /// device-wide per-outbound counters cannot be attributed to one app.
    package func restricted(to row: Row) -> Self? {
        guard !row.flows.isEmpty else { return nil }
        return Self(contributions: row.flows, at: point, period: period, siteNames: siteNames)
    }

    /// What a flow's `service` is shown as.
    package func site(_ service: String) -> String { siteNames[service] ?? ServiceLabel.label(service) }

    private init(contributions: [TrafficContribution], at original: TrafficPoint, period: Period, siteNames: [String: String]) {
        self.period = period
        self.siteNames = siteNames
        self.legacy = false
        self.flows = contributions
        self.other = TrafficBytes(downloadedBytes: 0, uploadedBytes: 0)
        self.point = TrafficPoint(downloadedBytes: contributions.reduce(0) { $0 + $1.downloadedBytes },
                                  intervalMs: original.intervalMs, timeMs: original.timeMs,
                                  uploadedBytes: contributions.reduce(0) { $0 + $1.uploadedBytes })
        restricted = true
    }

    private var restricted = false

    package func amount(_ bytes: UInt64) -> String {
        period == .minute ? Format.bytes(Double(bytes)) : Format.rate(Double(bytes) * 1000 / Double(point.intervalMs))
    }

    package func rows(_ dimension: Dimension, byUpload: Bool) -> [Row] {
        var rows: [Row]
        let rest: TrafficBytes
        if dimension == .outbound && period == .minute && !restricted {
            let outbounds = point.outbounds ?? [:]
            let groups = Dictionary(grouping: flows, by: \.outbound)
            rows = outbounds.map { Row(id: .name($0.key), bytes: $0.value, flows: groups[$0.key] ?? []) }
            // Kernel traffic may have no metered outbound.
            rest = outbounds.values.reduce(TrafficBytes(downloadedBytes: point.downloadedBytes, uploadedBytes: point.uploadedBytes)) {
                TrafficBytes(
                    downloadedBytes: $0.downloadedBytes - min($0.downloadedBytes, $1.downloadedBytes),
                    uploadedBytes: $0.uploadedBytes - min($0.uploadedBytes, $1.uploadedBytes))
            }
        } else {
            let groups = Dictionary(grouping: flows) { item in
                switch dimension {
                case .app: item.app
                case .service: item.service
                case .network: item.networkId
                case .outbound: item.outbound
                }
            }
            rows = groups.map { name, items in
                let bytes = TrafficBytes(
                    downloadedBytes: items.reduce(0) { $0 + $1.downloadedBytes },
                    uploadedBytes: items.reduce(0) { $0 + $1.uploadedBytes })
                return Row(id: name.map(Row.Key.name) ?? .unknown, bytes: bytes, flows: items)
            }
            rest = other
        }
        if rest.downloadedBytes > 0 || rest.uploadedBytes > 0 {
            rows.append(Row(id: .other, bytes: rest, flows: []))
        }
        return rows.sorted {
            let a = byUpload ? $0.bytes.uploadedBytes : $0.bytes.downloadedBytes
            let b = byUpload ? $1.bytes.uploadedBytes : $1.bytes.downloadedBytes
            if a != b { return a > b }
            if $0.bytes.downloadedBytes != $1.bytes.downloadedBytes { return $0.bytes.downloadedBytes > $1.bytes.downloadedBytes }
            if $0.bytes.uploadedBytes != $1.bytes.uploadedBytes { return $0.bytes.uploadedBytes > $1.bytes.uploadedBytes }
            return String(describing: $0.id) < String(describing: $1.id)
        }
    }

    /// Consult the one-hour timeline only for a connection the user expands. IDs
    /// can recur across handovers; the generation and start time must match too.
    package func flow(_ item: TrafficContribution, from connection: any KernelConnection) async throws -> Flow? {
        for scope in [FlowScope.active, .closed] {
            let page = FlowPage(
                filter: FlowFilter(id: item.id), limit: 10, scope: scope,
                sinceMs: scope == .closed ? item.startedMs : nil)
            let matches = try await connection.call(Methods.flowsList, page)
            if let found = matches.flows.first(where: {
                $0.id == item.id && $0.generation == item.generation && $0.startedMs == item.startedMs
                    && (item.networkId == nil || $0.networkId == item.networkId)
            }) { return found }
        }
        return nil
    }
}
