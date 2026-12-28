import Foundation
import RivuletUI

extension SampleKernel {
    /// Drive the overview with the archived reports. Use the original intervals,
    /// moved to the current day. The fixture has no resident bytes or per-second
    /// telemetry. Do not silently borrow them from the synthetic kernel.
    func useRecordedOverview(from dir: URL, now: Date = Date()) throws {
        func read<T: Decodable>(_ name: String) throws -> T {
            let data = try Data(contentsOf: dir.appending(path: "\(name).json"))
            return try JSONDecoder().decode(T.self, from: data)
        }

        let state: RuntimeState = try read("state.get")
        let info: DaemonInfo = try read("daemon.info")
        let active: FlowList = try read("flows.list.active")
        let services: InsightServices = try read("insight.services")
        let ways: InsightOutbounds = try read("insight.outbounds")
        let list: [NetworkIdentity] = try read("network.list")
        var timeline: InsightTimeline = try read("insight.timeline")
        guard var sampleInfo = response(Methods.daemonInfo.name, as: DaemonInfo.self),
              var config = response(Methods.configGet.name, as: ConfigView.self),
              var stats = response(Methods.statsGet.name, as: Stats.self)
        else { throw CocoaError(.coderValueNotFound) }

        // This archive deliberately omits node settings. Recover just the roles
        // needed to split connections, without guessing protocols or credentials.
        let builtins = Set(Profile.builtins.map(\.name))
        let own = state.components.filter { $0.kind == "outbound" }.map(\.name)
        let nodes = (own + (state.subscriptions ?? [:]).values.joined().map(\.name)).filter {
            state.groups[$0] == nil && !builtins.contains($0)
        }
        let endpoints = Set(state.components.filter { $0.kind == "endpoint" }.map(\.name))
        let known = config.config["endpoints"]?.arrayValue ?? []
        config.config = .object([
            "nodes": .array(nodes.map { .object(["name": .string($0), "type": .string("unspecified")]) }),
            "groups": .array(state.groups.keys.sorted().map { .object(["name": .string($0)]) }),
            "endpoints": .array(known.filter { endpoints.contains($0["name"]?.stringValue ?? "") }),
        ])
        let nowMs = Int64(now.timeIntervalSince1970 * 1000)
        let delta = nowMs - Int64(ways.atMs)
        func moved(_ value: UInt64) -> UInt64 { UInt64(max(0, Int64(value) + delta)) }
        sampleInfo.network = info.network
        sampleInfo.startedAtMs = moved(info.startedAtMs)
        for i in timeline.entries.indices { timeline.entries[i].atMs = moved(timeline.entries[i].atMs) }
        timeline.sinceMs = moved(timeline.sinceMs)
        timeline.untilMs = moved(timeline.untilMs)
        stats.residentBytes = 0
        stats.activeFlows = active.total
        let groups = Dictionary(grouping: active.flows, by: \.route.outbound)
        stats.outbounds = groups.keys.sorted().compactMap { name in
            guard let flows = groups[name], !name.isEmpty else { return nil }
            return OutboundStats(activeFlows: UInt64(flows.count), downloadedBytes: flows.reduce(0) { $0 + $1.downloadedBytes },
                                 name: name, uploadedBytes: flows.reduce(0) { $0 + $1.uploadedBytes })
        }
        for resolution in ["minute", "quarter_hour"] {
            let key = "traffic.history." + resolution
            var history: TrafficHistory = try read(key)
            let span: Int64 = resolution == "minute" ? 60_000 : 900_000
            let shift = nowMs / span - Int64(ways.atMs) / span
            for i in history.points.indices {
                history.points[i].timeMs = UInt64(max(0, Int64(history.points[i].timeMs) + shift * span))
            }
            respond(key, with: history)
        }
        respond("traffic.history.second", with: TrafficHistory(points: [], resolution: .second))
        respond(Methods.configGet.name, with: config)
        respond(Methods.daemonInfo.name, with: sampleInfo)
        respond(Methods.networkList.name, with: list)
        respond(Methods.stateGet.name, with: state)
        respond(Methods.statsGet.name, with: stats)
        respond(Methods.attentionList.name, with: [AttentionItem]())
        respond(Methods.insightOutbounds.name, with: ways)
        respond(Methods.insightServices.name, with: services)
        respond(Methods.insightTimeline.name, with: timeline)
        respond(Methods.insightFindings.name, with: try read("insight.findings") as InsightFindings)
        respond(Methods.conclusionsList.name, with: [Conclusion]())
    }
}
