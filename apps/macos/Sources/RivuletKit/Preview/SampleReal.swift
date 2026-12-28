import Foundation
import RivuletControl

extension SampleKernel {
    /// The VM sample (`apps/fixtures/insight-vm`): the flows as the kernel
    /// listed them, scrubbed. Their times move so the newest is 20 seconds before `now`, so
    /// the list's 15-minute window holds what it held then. False when a file is missing or
    /// does not decode.
    @discardableResult
    public func useRealFlows(from dir: URL, now: Date = Date()) -> Bool {
        func read(_ scope: String) -> FlowList? {
            guard let data = try? Data(contentsOf: dir.appending(path: "flows.list.\(scope).json")) else { return nil }
            return try? JSONDecoder().decode(FlowList.self, from: data)
        }
        guard let active = read("active"), let closed = read("closed"), let rejected = read("rejected") else { return false }
        let latest = (active.flows + closed.flows + rejected.flows).map { max($0.startedMs, $0.endedMs ?? 0) }.max() ?? 0
        let delta = Int64(now.timeIntervalSince1970 * 1000) - 20_000 - Int64(latest)
        func shift(_ ms: UInt64) -> UInt64 { UInt64(max(0, Int64(ms) + delta)) }
        func moved(_ list: FlowList) -> FlowList {
            var list = list
            for i in list.flows.indices {
                // Older archives lack origin/target. Derive them
                // from the recorded process and host.
                list.flows[i] = SamplePlace.placed(list.flows[i])
                if list.flows[i].startedMs > 0 { list.flows[i].startedMs = shift(list.flows[i].startedMs) }
                list.flows[i].endedMs = list.flows[i].endedMs.map(shift)
                if let start = list.flows[i].detail?.rate?.startMs {
                    list.flows[i].detail?.rate?.startMs = shift(start)
                }
            }
            return list
        }
        respond(Methods.flowsList.name, with: moved(active))
        respond("flows.list.closed", with: moved(closed))
        respond("flows.list.rejected", with: moved(rejected))
        // The hour's traffic and the ways out's usual figures, when the sample has them;
        // the minutes moved by whole minutes so they stay on the minute.
        if let data = try? Data(contentsOf: dir.appending(path: "traffic.history.minute.json")),
           var history = try? JSONDecoder().decode(TrafficHistory.self, from: data) {
            let minutes = delta / Int64(Traffic.minuteMs) * Int64(Traffic.minuteMs)
            for i in history.points.indices {
                history.points[i].timeMs = UInt64(max(0, Int64(history.points[i].timeMs) + minutes))
            }
            respond("traffic.history.minute", with: history)
        }
        if let data = try? Data(contentsOf: dir.appending(path: "insight.outbounds.json")),
           var outbounds = try? JSONDecoder().decode(InsightOutbounds.self, from: data) {
            outbounds.atMs = shift(outbounds.atMs)
            // Read as the stand-in's current network, whose figures the page shows.
            if let current = (responses[Methods.insightOutbounds.name] as? InsightOutbounds)?.network {
                outbounds.network = current
            }
            respond(Methods.insightOutbounds.name, with: outbounds)
        }
        return true
    }

}
